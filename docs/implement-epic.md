# /implement-epic

`/implement-epic <epic> [<continuation file>] [--limit <n>]` drives one epic's plan of steps to done across a chain of fresh sessions. The epic is an `[EPIC]` GitHub issue (a legacy `[UMBRELLA]` one is also accepted) or a GitLab group epic; its children may sit in several repositories. The full behavior is specified in issue #9096; this page is the skill's interface: its configuration, the blocks it writes, and the commands behind it. Sections 3 to 21 of #9096, which version 58's briefs cite by number, are kept in [Version 58 contract (protocol 1)](#version-58-contract-protocol-1).

`<epic>` is a full reference (`owner/repo#N`, `group&IID`, or a GitHub or GitLab URL) or a bare `N`, `#N`, or `&IID`. A bare argument resolves through the checkout's `[larch-epics]` table in `tools-config.toml` when it is set, and otherwise in the checkout's own GitHub repository; `&IID` needs `epic_group_url`. See [Where epics live](configuration-and-permissions.md#where-epics-live).

The skill's prompts hold only the judgment calls. Every deterministic operation is a `larch implement-epic <verb>` command behind `scripts/larch.sh`, and every forge operation goes through larch's forge layer (`larch_core::implement_epic::forge::RunForge`, bound to GitHub or GitLab by the epic's reference), never through `gh` or `glab`.

## Agents

| Level | Role | Model | Description |
|---|---|---|---|
| 1 | loop driver (`SKILL.md`; protocol 2: `references/v2/driver.md`) | the operator's session (protocol 2: Sonnet) | - |
| 2 | session agent (`references/session.md`) | Opus | `session <n>` |
| 3 | step owner (`references/owner.md`; protocol 2: `references/v2/owner.md`, the step's implementor) | Opus | `<step> own[ n]` |
| 3 | skill-step agent (`references/skill-step.md`; protocol 2: `references/v2/skill-step.md`) | Opus | `<step> skill[ 2]` |
| 4 | implementer, reviewer, fixer, checker | Opus | `<step> implement[ n]`, `<step> review`, `<step> fix <n>`, `<step> check <n>` |
| 4 | protocol 2: the fixer past the limit (`references/v2/fix.md`) | Opus | `<step> fix[ <n>]` |
| - | protocol 2: a reviewer CLI's review, vote or check (`references/v2/review.md`, `discuss.md`, `check.md`), not an agent | the reviewer's pinned model | `<step> review <reviewer>`, `<step> discuss <reviewer>`, `<step> check <reviewer>` |

An agent is never resumed. Briefs are filled into files by `brief`, and an Agent call's prompt is one line pointing at the file. Level-4 briefs never ask for an agent and say `You have no Agent tool`; a unit test in `crates/larch-core/src/implement_epic/brief.rs` lints the shipped briefs for that and for the required sentences, and protocol 2's reviewer CLIs' briefs for their answer forms ([The reviewers' and fixer's briefs](#the-reviewers-and-fixers-briefs)).

`brief` never drops a given file. `--context-file` (and protocol 2's `--size`) needs a template with `{{context}}`, `{{note_line}}`, or `{{context_line}}`: of the shipped ones, the step owner's, the skill-step agent's, the implementer's, and protocol 2's reviewers' and fixer's. `--findings-file` needs `{{findings}}`: protocol 1's fixer's. A template without the slot is refused (exit 1) with a message naming the flag, the role, and the missing slot, and no brief is written (#9321).

## Forge reads

Besides issues, epics, comments, PRs, CI, and merges, `RunForge` reads five facts for protocol 2. No protocol-1 command uses them.

- `current_user`: the run's account (`GET /user`), read once per process. A failed read is an error.
- `access_level`: an account's tier on a project, ordered `None < Read < Write < Maintain < Admin`. A read that fails for any reason other than "not a member" is an error, never `None`.
  - GitHub: `collaborators/{login}/permission`, from `role_name` and the user's permission flags, whichever is higher: `admin` is `Admin`, `maintain` is `Maintain`, `push` or `write` is `Write`, `triage`, `pull`, or `read` is `Read`. The top-level `permission` field is not read, because it reports `maintain` as `write`.
  - GitLab: `members/all/:user_id`, inherited membership included: Owner (50) is `Admin`, Maintainer (40) `Maintain`, Developer (30) `Write`, 10 to 29 `Read`, below 10 `None`; a 404 is `None`.
- `issue_editors`: every distinct account that edited an issue's body, oldest edit first, every page read. GitHub reads `userContentEdits`; GitLab reads the issue's system notes that say `changed the description`. An edit whose editor the forge does not name, or a GitLab notes page that is no JSON array, is an error. An issue also carries its `author`.
- `source_project` on a PR: the path of the project its branch lives in (`head.repo.full_name` on GitHub, `source_project_id` read as a path on GitLab); `None` for a deleted fork.
- `change_size`: lines added and deleted (the PR's `additions` and `deletions` on GitHub, GraphQL `diffStatsSummary` on GitLab); `None`, shown as `-`, when the forge gives no figure.

## Configuration

Each setting is read from `LARCH_IMPLEMENT_EPIC_<NAME>`; unset keeps the default, and a malformed value is refused.

| Setting | Default | Meaning |
|---|---|---|
| `AGENTS` | 12 | steps with an agent at once |
| `TRIPWIRE` | 20 | USD per step: under protocol 1 for any average, under protocol 2 for each child issue's and each work's own cost |
| `TRIPWIRE_STEPS` | 3 | minimum count for each average |
| `DRIVER_CONTEXT` | 200000 | tokens before the session drains |
| `CONTEXT` | 150000 | tokens before an agent hands back `more`; under protocol 2, every agent but a step owner |
| `FIXER_CONTEXT` | 150000 | protocol 2: a step owner's tokens from which a fresh fixer makes each later round's fixes; a whole number below `HANDBACK_CONTEXT`. `CONTEXT` never moves it |
| `HANDBACK_CONTEXT` | 250000 | protocol 2: a step owner's tokens from which it finishes what is in hand and hands back `more` |
| `AWAIT_SECONDS` / `AWAIT_POLL` | 150 / 5 | one watcher wait, an owner's `wait`, or `reports --wait` / its poll |
| `WATCH_SECONDS` | 60 | pricing interval inside a wait |
| `WAKE_SECONDS` | 600 | minimum gap between late-owner wakes |
| `MERGE_METHOD` | `squash,merge,rebase` | order of methods tried (GitHub; GitLab uses the project's method) |
| `LAND_LOCKS` | `$TMPDIR/implement-epic-locks.<uid>` | machine-wide landing locks and, under protocol 2, each epic's write and loop locks (`/tmp` when `TMPDIR` is unset) |
| `SKILL_BUGS_REPO` | unset (log only) | where the skill's own bugs are filed |
| `PROTOCOL` | 1 | the protocol a new loop takes: `1` or `2`; read only when a loop is created |
| `LOOP_PID` | unset (larch finds it) | the loop's process, a process id; read by `loop-start` and `loop-end` under protocol 2 |
| `PRICES` | unset (the shipped file) | protocol 2: a prices file read in place of `skills/implement-epic/prices.tsv`; a file that can't be read is named |
| `ROUND_LOCK_SECONDS` | 60 | protocol 2: how long a round command waits for a step's round lock; `0` tries once, fractions allowed |
| `REVIEWERS` | unset (the shipped file) | a pins file read in place of `skills/implement-epic/reviewers.tsv`; a file that doesn't exist is refused |
| `PROBE_SECONDS` | 30 | each reviewer probe command's limit, in seconds; a fraction such as `0.5` is allowed |
| `CLI_SECONDS` | 900 | each reviewer call's limit, in seconds; a fraction such as `0.5` is allowed |
| `GRACE_SECONDS` | 2 | seconds between a timed-out probe's or reviewer call's TERM and its KILL; a fraction is allowed |
| `APPROVALS_STATE` | `${XDG_STATE_HOME:-$HOME/.local/state}/larch-implement-epic-approvals` | protocol 2: where lifts keep the approvals lock and each PR's lift count; an absolute path. It is outside every run directory and `TMPDIR`, so it outlives a run and a reboot |
| `APPROVALS_LIFTS` | 3 | protocol 2: lifts allowed per PR, counted across runs; a whole number above 0 |
| `APPROVALS_LIFT_SECONDS` | 30 | protocol 2, GitLab: the lift window's cap, in seconds; every wait in the window is cut to what is left of it; a whole number above 0 |

Fixed limits: owner deadline at least 10 minutes, 30 with a CI wait; local command timeout 170 s through the Bash `timeout` parameter; CI wait 30 s poll, 7200 s limit, 2 infrastructure retries per job, 60 s no-CI probe; a slow job is more than 2 times and 120 s over the base branch's same-named job; landing 5 tries, lock poll 10 s, lock note every 300 s; an epic's write lock (protocol 2) waited for at most 300 s at a 1 s poll, and a changed body read at most 5 times; post-merge wait 3600 s; under protocol 2, 3 review rounds a step and 2 check rounds a finding ([Caps and the end path](#caps-and-the-end-path)); continuation at most 60 lines; a comment continues past 65,000 characters.

Foreground waits use larch's `bgjob start` and `bgjob wait --max-wait-s 150` with the step directory as the job's tmpdir, so the job's files count as the owner's progress. The step directory is also the job's `--clone-path`. Without it, the job's registry row would name the operator checkout, where every agent's Bash call starts, and the `run_in_background` hook would deny every agent in the run while the job is live (#9348).

Run and step paths are real paths, under either protocol. `start-run` and `loop-start` resolve `--scratch`, every verb resolves `--run`, and a step directory that is a symlink (an earlier run's step linked into this one) is used and printed as the directory it names. So no path a run prints or fills into a brief has a symlinked ancestor (on macOS, `/var/folders/...` becomes `/private/var/folders/...`), and `bgjob start --tmpdir <step directory>` and `scripts/larch.sh` with `CLAUDE_PLUGIN_ROOT` set to a clone in a step directory pass larch's symlinked-ancestor guards as given.

## Clones

As soon as a step merges, every clone and every build artifact made while implementing, reviewing, fixing, or checking it is deleted. The step's records stay: `log.md`, hand-backs, briefs, round files (`findings-*.md`, `answers-*.md`), and `bgjob` status files.

- `brief` makes each worker a new empty directory, `steps/<step>/clones/<role>-<n>` under the run directory, and fills its path into the brief as `{{clone}}`. `clone` makes its clones in the same `steps/<step>/clones/` directory. Workers clone there and nowhere else.
- An Agent-tool agent's Bash calls each start in the session's directory, the operator's own checkout, so a call without `cd <clone> &&` builds, tests, lints, or opens a PR from that checkout. Each worker brief says that every call that builds, tests, lints, runs git or gh, or runs the repo's scripts starts with `cd {{clone}} &&` and that build output stays in the clone (`CARGO_TARGET_DIR` unset or `{{clone}}/target`). `clean` never touches the operator's checkout.
- `clean --run <run> --step <step> [--prs <PRs>]` deletes each entry of `steps/<step>/clones/` in this session's run directory and in every earlier session's run directory of the same epic beside it (the run's scratch roots). It prints `removed <path> <bytes>` for each entry and `freed <step> <bytes>` last. It follows no symlink: a symlink entry is removed as a link, and a `steps`, step, or `clones` directory that is a symlink or no directory is reported as `kept <path> not a directory of the run` and left alone. It refuses a step that is not `merged` or `done` unless every PR of the step reads merged on the forge, which covers an owner that lands its own step before its hand-back is recorded. The step's PRs are the state's, or `--prs`'s while the state lists none, as for a new step's owner.
- A clone that a running process works in (its working directory is inside the clone, read from `/proc` or `lsof`) is kept and reported as `busy <path> process`; when the processes cannot be read, every clone is `busy <path> unknown`. Each `checkpoint` retries the cleanup for every `merged` or `done` step and prints its lines when it found something.
- The driver runs `clean` right after a `record` or `land-record` that leaves a step `merged` or `done` (a `merged` or `already-done` hand-back, a `merged` landing). An owner that lands its own step runs it after the landing merges, before it hands back.

## Protocols

A run has a protocol number. Protocol 1 is version 58's behavior; protocol 2 is the fuller behavior epic #9138 builds. Until that epic makes protocol 2 the default, `LARCH_IMPLEMENT_EPIC_PROTOCOL=2` is the only way to choose it.

- **The loop's pin.** `loop-start` decides the loop's protocol before it writes anything else into the loop directory. A `protocol` file (`1` or `2`, one line) pins it, and any other content is refused. A loop directory with a `sessions` file and no `protocol` file was made by version 58: it is protocol 1, and no `protocol` file is written into it. A new loop is pinned to 2 when the epic's state block records protocol 2, whatever the setting, since a protocol-1 session can't read protocol 2's records; else it takes the setting. A new protocol-1 loop writes `1` to `protocol` once its session brief is found, before taking a session number, so a `loop-start` refused for want of that brief leaves no pin. The pin never changes afterwards, whatever the setting or the installed larch says. Which loop directory a start takes is in [The loop's ledger](#the-loops-ledger).
- **What `loop-start` prints.** Under protocol 1, the same eight lines as version 58. Under protocol 2, the tab-separated lines of [The loop's ledger](#the-loops-ledger).
- **The session brief.** Protocol 1 fills `references/session.md`. Protocol 2 fills `references/v2/session.md`, with the values `{{protocol}}`, `{{transcript}}`, `{{id}}`, `{{loop_id}}`, `{{limit}}`, `{{tripwire}}` and `{{panel}}` besides version 58's. That file is the session agent's own brief ([The session agent under protocol 2](#the-session-agent-under-protocol-2)), and its `start-run` passes `--protocol`, `--session-id`, `--loop` and `--transcript`. When the installed skill has no such file, `loop-start` refuses with `protocol 2 has no session brief in this larch` before taking a session number.
- **The plugin root.** The agents' Bash has no `CLAUDE_PLUGIN_ROOT`. So under protocol 2, `brief` and `loop-start` replace every `${CLAUDE_PLUGIN_ROOT}` of the template they fill, and of the land line, with the absolute plugin root `scripts/larch.sh` exports to them. The values filled in, such as findings, context and `--set` values, are data and keep the variable as written. A root holding anything but ASCII letters, digits, and `/._-+@~:` is refused, with a message naming it, so each command stays one shell word, quoted or not. Protocol 1 writes the variable as version 58 did. A unit test in `crates/larch-core/src/implement_epic/brief.rs` lints that each shipped template, filled under protocol 2, holds no `${CLAUDE_PLUGIN_ROOT}`.
- **The owner's land line.** Under protocol 1, `land` refuses a step that is not `agreed`, and only the session agent, recording an owner's `agreed` hand-back, makes a step `agreed`. So `brief --role owner` gives a protocol-1 step in any other state the driver's land line, ``The driver lands this step (it is not agreed yet): hand back `agreed`.``, and keeps "You land this step" for an `agreed` step, whose owner is a successor after a red or a conflict (#9316). Protocol 2's owner lands in any state: its land line is ``You land this step: `<root>/scripts/larch.sh implement-epic land --run <run> --step <step> --prs <PRs> --heads <heads>`, the step's PRs in order and each one's agreed head, 40 hex digits.``, or, for a step that merges after others or has a check around its merge, ``The session agent lands this step (<why>): at agreement, hand back `agreed`.`` (#9207). Under both protocols the owner brief forbids the owner any command that writes the state tables.
- **The owner's notes.** Under protocol 1 the owner's hand-back has no key for notes. The owner brief says its key list is closed and that notes, and what a successor does next, go in the step log with `log --phase note`, and that every owner reads the step log's `note` lines before it starts. `record` still refuses a hand-back with a `note:` or `next:` line whole, and its message names `log --phase note` (#9328).
- **The run's protocol.** `start-run --protocol <1|2>` (default `1`) writes `<run>/protocol`. A run directory without that file is protocol 1. Version 58's brief never passes the flag, so a version-58 session is protocol 1 whatever larch is installed.

### One writer machine per epic

Neither forge offers a conditional write of an issue body or a group epic's description. Under protocol 2, three guards keep an epic's records from being overwritten (#9144). Under protocol 1, `checkpoint`, `loop-start` and `loop-end` behave as version 58's: no lock, one compare-before-write with no retry, no guard.

The boundary: one machine writes an epic's records at a time. The locks are local files on that machine. Across machines, the compare-before-write and the later-session guard narrow the window but cannot close it, since neither forge can refuse a stale write.

- **Where the locks live.** In the `LAND_LOCKS` directory, beside the landing locks. An epic's name there is `epic-<hex>`, the SHA-256 of `<forge> <host> <epic reference>` (`github` or `gitlab`, the host larch's forge binding talks to, the full reference), so `acme/x&1` and `acme-x&1` never share a lock. The write lock is `epic-<hex>.write`; the loop lock is `epic-<hex>.loop`.
- **The write lock.** `checkpoint`, with any flag, holds it from its read of the epic to the end of its body write. Its line is `<pid> <verb> of <epic> <session key>`, written aside and linked into place. A lock whose process is gone is taken over. A waiter polls every second for up to 300 seconds, then is refused with `the epic's lock <path> is held by <line>: the epic is left as it is`. So a command that can wait for it needs a Bash `timeout` above 300 s: the skill gives `loop-start` and `loop-end` 310000, and the protocol-2 session brief must give its `checkpoint` the same when it is written.
- **Read again, make again.** Inside the lock, each try reads the epic, runs the later-session guard, composes the body from that read, and writes it with the compare-before-write. A body that changed since the read (a person's edit, a writer on another machine) is made again on a new read. After 5 reads that each found it changed, the checkpoint is refused with `the epic's description changed between the read and the write, 5 times: the epic is left as it is; run it again`, writing nothing.
- **A write whose answer was lost.** When the write fails with a timeout or another failure that is neither a refusal nor a change since the read, the checkpoint reads the epic again. Its own body there means the write went through. Anything else is made again on that read, and the try counts. When all 5 tries end this way and no read found the body changed, the forge is failing, not another writer: the checkpoint is refused with `the epic's description could not be written: 5 tries failed (<last error>); the epic is left as it is; run it again`, writing nothing. A run of tries in which any read found the body changed keeps the refusal above.
- **The later-session guard.** The state block's first line is a hidden writer line, `<!-- implement-epic:writer <session key> <started> -->`, `<started>` being when the session's run started, `YYYY-MM-DDTHH:MM:SSZ`. Every protocol-2 checkpoint writes it. On every read, the checkpoint is refused, writing nothing, when the writer line or a trusted per-session comment whose key begins with a start time (`YYYYMMDDTHHMMSSZ`) names another session that started strictly later: `refused later session <key> started <time>: this session's state is behind it, so the epic is left as it is; end this session`. A session that sees it starts nothing and ends at once. Comment keys of another form are ignored, and a tie is not later.
- **One loop per epic.** `loop-start` takes the loop lock under the write lock before it writes anything into the loop directory or takes a session number. The loop's process is `LOOP_PID`, else the nearest ancestor of the larch process whose command name is none of `sh bash zsh dash ash ksh mksh busybox env nice nohup`. The lock's line is `<pid>`, `<start time or ->` as `ps` gives it, `<loop directory>`, and a mark of this start's own pid and a random token, tab-separated. A lock naming another loop's live process with that start time refuses the start: `a live loop of <epic> runs: process <pid>, loop <dir>, holds <path>. Go on in that session, or end it first: a loop whose process is gone is taken over`. No lock, the loop's own process, a gone process, or a pid now held by a process started later is taken. A start that fails, or is stopped by `TERM`, `INT` or `HUP`, before printing its prompt puts the lock back as it found it, under the write lock, and only while the lock still holds its own line. `loop-end` lets go of it, when it holds this loop's process, at every end but `start`.

### Transcripts

Pricing, the watcher, and context measurement read the Claude Code transcripts of the loop driver (the operator's own session) and of its subagents. An agent's transcript is `<transcript without .jsonl>/subagents/agent-<id>.jsonl`, with its description in `agent-<id>.meta.json` beside it. Under protocol 1, `price`, `watch`, `context`, and `checkpoint` take the newest directory under `~/.claude/projects/<current directory as a key>` that holds an agent described `session <n>`, as version 58 does. Under protocol 2 (#9150) nothing is guessed:

- **The loop driver's transcript.** `loop-start` and `start-run` take `--transcript <path to a .jsonl>`. Without it, when `CLAUDE_CODE_SESSION_ID` is set, they read `<config>/projects/*/<id>.jsonl`, `<config>` being `CLAUDE_CONFIG_DIR` when set and non-empty, else `$HOME/.claude`. No match fails naming the pattern; two matches fail naming both. With neither, the command fails with `no transcript named, and no CLAUDE_CODE_SESSION_ID to find it by: pass --transcript`. The current directory is never used.
- **Passed to the session.** `loop-start` fills `{{transcript}}` in the session brief and writes the path into the session's binding. `start-run` writes the path to `<run>/transcript`, and `price`, `watch`, `context`, and `checkpoint` read it from there. With no such file they use the session's binding, else they report the transcript unknown. Their `--transcripts <session directory>` flag stays an explicit local override for tests and repairs.
- **Path rules.** A transcript path from a run directory, a binding, or `--transcript` is accepted only when it is a regular file, not a symbolic link, named `<id>.jsonl`, and lies beneath `<config>/projects` once `..` and links in its directories are resolved. Anything else fails with the path and the rule it broke. Epic text and comments are never read for a path.
- **Session numbers.** A new session's number is one more than the greatest of the loop's ledger (`sessions.tsv`) and every `n` of a subagent of the loop driver's transcript described exactly `session <n>`, so `session <n>` names one agent even when two loops share a conversation.
- **Bindings.** A per-machine file records which transcript belongs to which session: `$XDG_STATE_HOME/larch/implement-epic/bindings/<session key>` when `XDG_STATE_HOME` is set and absolute, else under `$HOME/.local/state/`. `loop-start` writes it at each session's start, before it prints `prompt`, named by the session's id. It is written atomically, kept after the run, and holds tab-separated lines `epic`, `loop`, `session`, `number`, `transcript`, and `transcript_id` once each, then `loop_id` and `launched` (#9157), then one `agent <id>` line per agent of the session. It is the only way a later reader finds a session's transcripts; a session with no binding has unknown transcript figures. Each protocol-2 checkpoint adds the agents it priced that the binding doesn't list yet, in the order first seen, and writes nothing when the session has no binding. A binding naming another epic, or a session key other than its file name, reads as absent.
- **The record.** Each protocol-2 checkpoint writes `transcript <id>` (the loop driver's transcript's name without `.jsonl`, Claude Code's session id) into the session's costs comment, and `/audit-implement-epic` reads it. The id names no path.

## The loop's ledger

Under protocol 2 (#9157), `loop-start` and `loop-end` keep a ledger of the loop. Under protocol 1 they behave as version 58's: the old directory name, the `sessions` file of numbers, eight space-separated lines, no panel probe; the only addition is the loop's `protocol` file holding `1`.

- **Which loop this is.** `loop-start --scratch <dir> --epic <ref> [--continuation <file>]` first reads the epic. Version 58's directory, `<scratch>/implement-epic/loop-<ref with / # & ! as ->`, is taken only when its `epic` file names this epic exactly, it holds no `protocol` file or one holding `1`, and its loop still runs. Then the loop is protocol 1 and keeps that directory, ledger and eight lines, even when larch was updated between two of its sessions. A version-58 loop runs when its newest session in `sessions` has no hand-back file; or its hand-back parses by version 58's rules with verdict `next`, or `blocked` with a non-empty `answers.md`; or it is malformed while the `broken` marker is there. Any other loop has ended: its directory is left on disk unchanged, and this start begins a new loop, pinned as [Protocols](#protocols) says. An old-named directory whose `protocol` holds `2` was a trial loop of protocol 2 started before this ledger: it counts as ended. A protocol-1 start beside it (the setting unset or `1`, and no protocol 2 in the state block) is refused, `<dir> holds an ended protocol-2 trial loop of <ref>: start protocol 2 with LARCH_IMPLEMENT_EPIC_PROTOCOL=2, or use another scratch directory`, and nothing is written.
- **The directory name.** `<scratch>/implement-epic/loop-<key>`, where `<key>` is `<forge host>/<normalized ref>` (`github.com/acme/widgets#12`) with every byte outside `[A-Za-z0-9.-]` written as `_` and two lowercase hex digits (`_2f` for `/`, `_5f` for `_`), so the name is one-to-one with the epic. An escaped key longer than 200 bytes is cut to its first 150 bytes, `-`, and the first 16 hex digits of the key's SHA-256. A directory whose `epic` file names another epic is refused, `<dir> is the loop directory of <other epic>: end that loop, or use another scratch directory`, and nothing in it changes.
- **Refusals before anything is written.** A closed epic, `<ref> is closed: there is no run to start`; an unreadable one, with the forge's error. At a new loop's first start, the panel probe of [Reviewers](#reviewers) runs; when neither Codex nor Cursor is usable it refuses, `neither Codex nor Cursor can review: codex <why>; cursor <why>`. With one down the run goes on, a `panel` line names it, and the brief's `{{panel}}` value says so. At a later session's start the probe runs again and only reports. This is a stated exception to larch's degraded-tools gate: the loop asks the operator nothing but a blocked run's questions.
- **One loop per epic.** `loop-start` takes the loop lock (see [One writer machine per epic](#one-writer-machine-per-epic)) before it issues a session, and puts it back as it found it when it fails before printing `prompt`. It reads everything it can refuse (the ledger, the continuation, the state block, the transcript's name, the `skill` line) before it moves `answers.md`. A start that fails or is stopped after that puts `answers.md` back and removes the session's binding and brief. Its `sessions.tsv` line is written last, so a failed start leaves no line. `loop-end` lets go of it at every end that starts no next session.
- **The loop's files.** `epic` (written whole), `protocol` (`2`), and `loop`, the loop id: the session id of the loop's first session. A loop directory whose ledger records its end is reused by the next new loop of that epic, which writes a new loop id.
- **Session ids.** A session's number is as [Transcripts](#transcripts) says. Its id is `<YYYYMMDDTHHMMSSZ>-<4 lowercase hex>`, such as `20260102T030405Z-9f3a`: a start second and four hex digits from the system's random source. Under the epic's write lock, `loop-start` issues a start second later than any it issued for that epic: the current second, or one past the last one issued when that is not earlier. The last one is kept in `$XDG_STATE_HOME/larch/implement-epic/<epic key>/last-start` (`$HOME/.local/state` when `XDG_STATE_HOME` is unset or not absolute), `<epic key>` being the first 32 hex digits of the SHA-256 of the directory name's key. So two starts in one second under two scratch roots get two ids, in order. The session id keys the session's comments and binding; `record-session` and `/audit-implement-epic` read both key forms.
- **`sessions.tsv`.** Header `session id loop launched continuation verdict why`, tab-separated. `loop-start` appends the session's line with `launched` to the millisecond (`2026-01-02T03:04:05.678Z`), its continuation, and `-` for verdict and why. `loop-end` rewrites the file with that line's verdict (`next done blocked tripwire denied limit broken`), its why with tabs as spaces, and the hand-back's continuation when it names one. A loop runs while its last line's verdict is `-`, `next`, `broken` once (the line before it not a `broken` line of the same loop id), or `blocked` with a non-empty `answers.md`.
- **The continuation**, in order: the file given (it must pass protocol 2's continuation check: in a run directory beside the loop as `continuation` checks it in that run, by that run's protocol; elsewhere by protocol 2's form and step paths against the epic's state table); else the last session's file when its verdict was `next`, or `blocked` with a non-empty `answers.md`; else, for a last verdict of `blocked`, `tripwire`, `denied` or `limit`, that session's file when its last checkpoint didn't write it: the file sits in that session's own run (its `run.tsv` names this epic, session and session id), that run's `epic.md` holds no continuation block with the file's text, and the epic's continuation block now is the one `epic.md` holds. Else `epic`.
- **What `loop-start` prints**, each line tab-separated, in this order: `protocol 2`; `loop <dir>`; `session <n>`; `id <session id>`; `continuation <file|epic>`; `answers <file|none>`; `steps <count> <done> <merged> <agreed> <review> <doing> <todo> <dropped>` (or `steps none`); `spend <dollars> <average finished> <average started>` (or `spend none`); `limit <n>/<since>` for a limited run (see [A limited run](#a-limited-run)), else `limit none`; `tripwire <dollars>` for the limit the loop keeps (see [the tripwire](#16-cost-accounting-and-the-tripwire)), else `tripwire none`; the `skill` line; one `panel <cli> unavailable <why>` line per Codex or Cursor that is down; `description session <n>`; `prompt <text>`. `spend` is read from the epic: the sum, to two places, of the `total` cell of each session's own `table session` row (keyed `<key>.<n>`; the loop driver's row is left out) in the trusted costs comments, then the newest such row's `average_finished` and `average_started`.
- **The session's run.** `start-run --session-id <id> --loop <dir>` (protocol 2) names the run directory `<scratch>/implement-epic/<slug>-<session id>`, claimed with an exclusive create, else the first free of `-2`, `-3`, and so on. It writes `epic.md`, the description as read with any overflow parts put back, and last `run.tsv`, key-tab-value: `epic`, `session`, `id`, `loop`, `loop_id`, `protocol`, `agent` (`session <n>`), `started`, and for a limited run `limit` (`<n>/<since>`). A directory with no `run.tsv` is no run. Each checkpoint whose body write is confirmed replaces `epic.md` with that body as composed, before any parts are folded out; a failed write leaves it.
- **A broken hand-back.** Version 58's key check (the six keys as lines 1 to 6, at most 30 lines), where a hand-back for another session reads `<file> says session <m>, not <n>`. Besides that: a `next`, `blocked`, `tripwire`, `denied` or `limit` whose continuation file is missing or fails the continuation check, `session 8 handed back no <file>`; a `done` whose summary is `none`, missing or empty, `done, with no summary file: summary: <path|none>`, or whose run has no `run.tsv`.
- **What `loop-end` prints**, tab-separated: `start <file>`; `start broken <why>`; on the loop's second break in a row (a break after another loop's last one is the new loop's first), `stop broken <why>` and the resume line; `ask blocked <why>`, a `question <ref> <holds> <question>` line per question row (under protocol 2, per person row too), then the resume line; `stop <verdict> <why>` and the resume line (after `stop tripwire`, the `tripped` and `raise` lines come first; see [the tripwire](#16-cost-accounting-and-the-tripwire)); `limit <n> <why>`, the resume line and the limited run's cost table (see [A limited run](#a-limited-run)); `done`, the summary's lines, a blank line, and the epic's cost table (see [The per-step cost table](#the-per-step-cost-table)). `ask`'s rows come from the hand-back's run when its `run.tsv` names this epic, session and session id, else from the newest run directory beside the loop's that does, never another session's.
- **The resume line** is `resume /implement-epic <ref>`, followed by a space and the file when the session's own run's last checkpoint didn't write its continuation file, so the operator goes on from the newer file. A stop before a run's limit then adds a space and `--limit <left>` (see [A limited run](#a-limited-run)).
- **Both forges.** Reading the epic, its state and its costs comments goes through the run's forge interface, the same on GitHub and GitLab; the only difference is the host in the directory name's key.

### Questions and answers

Under protocol 2 (#9159), the loop directory keeps the questions its sessions asked and the operator's answers to them. Under protocol 1, `loop-end`, `loop-answer` and `waiting-settle` behave as version 58's: questions kept only on `ask`, `## <ref>` entries in `answers.md`, and `--answer` logged as given.

- **The session's run** is the hand-back's run when its `run.tsv` names this epic, session and session id, else the newest run directory beside the loop's that does; never another session's run.
- **`asked.tsv`.** Each `loop-end` first reads the loop's `grants.tsv` (see [the operator's standing grant](#the-operators-standing-grant)), then removes the last end's `asked.tsv`, answered or not. At every end but `done` (`next`, `blocked`, `tripwire`, `denied`, `broken`), it writes the session's run's question rows and person rows there, written whole, header `ref holds question run`: the ref, the held steps (`-` for none), the question as the row asks it (a person row's `why`), and the run directory. Only `ask` prints them, as `question <ref> <holds> <question>` lines, tab-separated, the question whole and unchanged with any choices it names. The other ends keep them unprinted, so an answer the operator gives before the next start is recorded all the same. `loop-start` removes `asked.tsv` once it issues the next session.
- **`loop-answer --loop <dir> --reference <ref> --answer <text>`** records the operator's answer verbatim and prints `answered <ref>`, tab-separated. Between sessions it finds the question in `asked.tsv`, else refuses, `the last end asked no <ref>`. While a session runs (the last line of `sessions.tsv` has verdict `-`, and there is no `asked.tsv`), it finds it among the question rows and person rows of that session's run, else refuses, `session <n>'s run asks no <ref>: <run>/waiting.tsv has no such question or person row`; with no run of that session yet, `<dir> asked no question, and session <n> has no run under way to answer one in`.
- **A person row** (#9408) is answered like a question: a person step is done on the operator's word or once its issue is closed, so `loop-answer --reference <step>` records the operator's word on it, between sessions and while a session runs. Its ref is the step, its question the row's `why`, and a `blocked` end that keeps one asks it with the questions, on a `question` line. The next session reads the word in its answers file and settles the row with `waiting-settle`, which marks the answer used, then closes the step with `step close` when the word says the person's work is done. With its row settled and the step not closed, nothing holds it, so the scheduler prints `person <step>` again and the next `blocked` end asks again. The loop driver offers "done" and "not yet" for a person row.
- **The ledger lock** is the file `ledger.lock` in the loop directory, waited for up to 30 seconds. `loop-answer`, `loop-end`, `waiting-settle`, `loop-grant` and `loop-hold` take it, and so does every later writer of the loop directory's ledgers. It is not the loop lock of `loop-start`. When it can't be taken, `loop-answer` refuses, `the ledger lock <path> <why>: nothing recorded`.
- **`answered.tsv`.** Under the ledger lock, the answer is appended to the loop directory's `answered.tsv`, written whole, header `run ref grant pr head used answer question`: the run that asked it, the ref, `-` for `grant`, `pr` and `head` (the lift columns), `-` for `used`, the answer and the question, each with tabs and line breaks turned to spaces. A second answer to a ref whose earlier answer from the same run is still open (`used` `-`) is refused, `<ref> is answered already`; between sessions, so is a ref already under `#### <ref>` in `answers.md`. An `answered.tsv`, `answers.md` or `bound.tsv` that is there but can't be read refuses the answer, named, and so does a `grants.tsv` for a hold answer; under protocol 1, an unreadable `answers.md` refuses it the same way. A refusal writes nothing.
- **`answers.md`.** Between sessions, the answer is also appended to `answers.md`: a `#### <ref>` heading, a blank line, `Question: <question>`, a blank line, `Answer: <answer>` verbatim, and a blank line. The next `loop-start` moves it to `answers-<n>.md` and names it in the prompt, and for a `blocked` end takes the blocked session's continuation, as for `next`. Mid-session nothing goes to `answers.md`: the loop driver forwards the operator's message to the running session agent verbatim, after recording it. When the session then ends with that answer still open, `loop-end` appends its entry to `answers.md` for each question it keeps that has no `#### <ref>` entry yet, so the next start names the operator's words. An `answers.md` that is there but can't be read, or a malformed `answered.tsv`, refuses the end, named, before it writes `asked.tsv`, and so does an epic description that can't be read when the resume line needs it.
- **`loop-answer --grant lift|hold`** (#9202) answers a question bound to a PR at its agreed head: a row of the loop directory's `bound.tsv`, header `run ref pr head why used`, whose ref is the question's, whose `why` is the question's text and whose `used` is `-`, whatever run asked it. A bound question needs `--grant`, else `<ref> is bound to <PR> at <head>: answer it with --grant lift or --grant hold`; any other question refuses it, `<ref> is bound to no PR: --grant answers only a lift question`. The answer records `lift` only when `--grant lift` is given and the words are exactly `lift`: any case, surrounding spaces trimmed, one closing `.` or `!` allowed. Any other words record `hold`, even with `--grant lift` (`Lift only after I confirm`, `lift it`). The row's `grant`, `pr` and `head` are that grant and the binding's PR and head, and a second line prints `<lift|hold> <PR> <head>`, tab-separated. Under protocol 1, `--grant` is refused.
- **`waiting-settle --run <run> --reference <q>`** for a question row takes the answer from the loop's `answered.tsv` (the loop directory named by the run's `run.tsv`): the newest open answer whose ref is `<q>` and whose question equals the row's question, whatever run asked it. So a question restored into a later session's run gets the answer recorded under the run that asked it, and a reused ref asking another question gets none. Under the ledger lock, it removes the row, logs the answer where the question's `ask` was logged (its first held step, or the run's own log for `-`), then writes the settle's time into that answer's `used`. The line is `- <time> answer: <q> holds <steps or ->: <answer>`; with no recorded answer it ends at the holds. `--answer` is refused for every row: for a question or person row, `--answer: a question's answer is the operator's recorded words`; for any other row, `--answer: <kind> rows take no answer under protocol 2`. A run's `waiting.tsv`, `parked` or `questions`, or the loop's `answered.tsv`, that is there but can't be read refuses the settle, named, before any write. It prints `settled <q>`, tab-separated. For a person row it marks the newest open answer whose ref is the step and whose question is the row's `why` used the same way, and logs nothing.
- **Both forges.** These files are local to the loop driver's machine, and the questions come from the run's waiting table, which is the same on GitHub and GitLab. No forge call is added.

## Prices

Protocol 1 prices from the four-row table compiled into larch, and only a 1-hour cache write passes the long-context threshold at a higher rate. Protocol 2 prices from `skills/implement-epic/prices.tsv`, a dated data file (larch carries the shipped copy), or from the file `LARCH_IMPLEMENT_EPIC_PRICES` names. Each command reads the file once, so a file changed between two checkpoints is taken at the next one.

- **The file.** Lines starting with `#` are comments, and blank lines are skipped. The first other line is the header, exactly these nine tab-separated column names: `model`, `mode`, `input`, `output`, `cache_read`, `cache_write_5m`, `cache_write_1h`, `over`, `factor`. Prices are dollars per million tokens, with at most 6 decimal places. `mode` is `metered` or `subscription`. `over` is a context size in tokens (a whole number of at least 1), and `factor` is the multiplier (a decimal above 0) for a request sent with more than `over` tokens of context. Both are `-` for a model with one price.
- **The read date.** The first comment line holding `read YYYY-MM-DD` dates the prices. A file with none is refused. `larch implement-epic price --date` prints that date alone and reads no transcript. Under protocol 2, each checkpoint writes `prices read <YYYY-MM-DD>` into the session's costs comment after its `context` line.
- **What is refused.** A missing or wrong header, a row without exactly 9 fields, another mode, a price that is not a non-negative decimal, `over` and `factor` not both `-` or both numbers, the same model and mode twice, and a `subscription` row with a price other than 0. Each fault is named with its line number, and the file prices nothing. A subscription's tokens are paid for apart from the run, so its row is 0 and its tokens stay visible in the tables.
- **The shipped rows.** The Claude models are `metered`. The Codex and Cursor models that `reviewers.tsv` pins each have a `subscription` row at 0 and no `metered` row, because larch doesn't publish a price it hasn't read. An operator who runs Codex on an API key adds its `metered` row in their own file. A test fails when a pinned Codex or Cursor model has no `subscription` row.
- **Which row prices a request.** A Claude Code transcript request (any agent, the loop driver, the session agent) is priced at its model's `metered` row, so figures are list prices whatever plan the operator's account is on. A reviewer's command-line call is priced at its model's row for the billing mode recorded for that call. A model's `[...]` suffix (`claude-opus-5-5[1m]`) is dropped before the lookup.
- **The long-context factor.** A request whose context (input + cache read + both cache writes) is more than `over` is priced at `factor` times its whole cost: every token kind at `factor` times its rate. At exactly `over` the base price applies.
- **Exact arithmetic.** Prices become integers (micro-dollars per million tokens) and a factor an exact fraction, so the same transcripts give the same figures on every machine.
- **Unpriced.** No row for the model and mode fails the pricing with `unpriced model <model> (<mode>): add its row to prices.tsv`. A request whose `service_tier` or `speed` is present and not `standard` fails it with the tier named, and a prices file that can't be read or parsed with its path and faults named. `checkpoint` and `watch` exit 4 and `price` exits 1 with the `unpriced` line, as for any unpriced model. The checkpoint still writes the state, with no costs comment.

## Reviewers

Protocol 2's review panel is pinned in `skills/implement-epic/reviewers.tsv`, a data file the skill ships (#9176), or in the file `LARCH_IMPLEMENT_EPIC_REVIEWERS` names. A run that spans many sessions and releases then reviews its first step and its last with the same models, and a model change is one visible line. `reviewers` is a new command and the file a new one, so a protocol-1 run is unchanged.

- **The file.** Lines starting with `#` are comments, and blank lines are skipped; the leading comment says when the pins were read and why each was chosen. The first other line is the header, exactly `role`, `cli`, `model`, `effort`, tab-separated. Each row pins one role (`review`, `discuss`, `check`) of one CLI (`codex`, `cursor`, `opus`, `fable`) to a model and the reasoning effort passed to the CLI, or `-` for a model that takes none. The Claude reviewers' effort is given explicitly so that no caller's environment, such as `CLAUDE_EFFORT`, changes it.
- **What is refused** (exit 1, every fault named with its line number, the faults separated by semicolons, nothing probed): a first non-comment line that is not the header, a row without exactly four non-empty fields, another role or CLI, a model ending in `-fast` (a dearer service mode of the same model, such as `composer-2.5-fast`), and a role and CLI given twice. Every reader of the pins uses the one parser in `crates/larch-core/src/implement_epic/panel_pins.rs`.
- **The command.** `larch implement-epic reviewers [--run <run dir>]` probes Codex, Cursor, Opus, and Fable in that order and prints one line per CLI: `reviewer <cli> ok <model>[,<model>...]`, the distinct models the table pins for it in table order, or `reviewer <cli> unavailable <why>`. Right after Codex's `ok` line come zero or more `newer codex <model>` lines. Then one `billing <cli> <subscription|metered>` line per CLI. It exits 0 whatever the CLIs say, and 1 only for a broken or missing pins file, a `--run` that is no run directory, or a malformed `PROBE_SECONDS` or `GRACE_SECONDS`.
- **Why a CLI is unavailable**, the first that applies: `reviewers.tsv pins no model for it`; `not installed: no <binary> on PATH`; `not logged in (<command>): <first non-blank line of its output, at most 160 characters>`; `<command> timed out after <n>s`; `<command> failed: <first line of its error output>`, when the model list can't be read; `the pinned <model> is not listed by <command>`.
- **Quoted output.** A reason quotes one line of a CLI's output with its terminal codes removed and any secret larch's redaction recognizes replaced, so neither the printed lines nor `reviewers.log` carry a credential a CLI echoes.
- **Logged in.** The status commands are `codex login status`, `cursor agent status`, and `claude auth status`, retried under `agent check-reviewers`' budgets for auth, transient, and timeout failures (`LARCH_EXTERNAL_AUTH_RETRIES`, `LARCH_PROBE_RETRIES`, `LARCH_PROBE_TIMEOUT_RETRIES`). Codex runs in the same isolated Codex home as that probe; with a live `OPENAI_API_KEY`, larch's Codex auth rule makes the key the login, and no status command runs. Cursor runs in the same credential session (`CURSOR_API_KEY`, else the macOS keychain). A status whose output says it is logged out counts as not logged in even when it exits 0. Claude is logged in when `claude auth status` says so; it lists no models, so its pins are checked when it is called, and an `ok` line for `opus` or `fable` means installed and logged in.
- **Pinned models listed.** Cursor's models come from `cursor agent models` (the `Available models` list, terminal color codes removed). Codex's come from `codex debug models`, the `.models[].slug` values of its JSON. `/status` reports Codex pins as unverifiable because it reads no list; this probe does, so a Codex without `debug models` is `unavailable` with `codex debug models failed: ...`.
- **Limits.** Each status and list command runs through larch's process runner. Past `PROBE_SECONDS` the runner sends TERM to the command and every process under it, then KILL `GRACE_SECONDS` later. A timed-out command makes its CLI unavailable, and the next CLI is probed all the same.
- **Newer Codex models.** Each listed model `gpt-<version>-<family>` whose family is a pinned Codex model's and whose dotted version is numerically later than the latest pinned one (`6.10` is later than `6.3`) prints a `newer codex` line, oldest first, once. Other families are never listed. It is a notice for a person to change the pin; nothing changes the pin by itself.
- **Billing.** Codex is `metered` when the Codex auth rule passes a live `OPENAI_API_KEY` to the call, else `subscription` (a `codex login`). Cursor is `subscription`. Opus and Fable are `metered`, priced at list prices like every other Claude request the run records. A call is priced by its model and this mode (see [Prices](#prices)).
- **The run's log.** With `--run`, each printed line is also appended to `<run>/reviewers.log` as `- <UTC time> <line>`.
- **The typed result.** The probe is `larch_adapters::probe_panel`, which returns a `ReviewerProbe` per CLI: available or why not, the pinned models, the billing mode, and the newer models. Protocol 2's run admission and per-session report call it rather than parse the printed lines.

## Risk and the panel

Under protocol 2 each issue step has a risk (#9171), which picks the reviewers of its review. Under protocol 1, `log` refuses the `risk` phase as version 58 did, and nothing here applies.

- **The levels.** `easy`, `moderate`, `hard` and `risky`, in that order: `risky` is above `hard`, which is above `moderate`, which is above `easy`. When in doubt, a step is `hard`: a missed defect in a risky change costs more than one more reviewer.
- **The risk line.** The owner sets the risk once the PR is ready and before the first review: `log --run <run> --step <step> --phase risk --text '<level> <reason>'`. The level is lower case, then one space, then a reason that is not blank and is one line. Anything else is refused (exit 1) with `want <easy|moderate|hard|risky> <reason>`, and nothing is written. The line is written as every log line, `- <UTC time> risk: <level> <reason>`.
- **A note forces it.** When the step's note says `risk: hard` or `risk: risky`, in any case, a lower level is refused (exit 1), naming the note; the same or a higher level is accepted. The operator or the epic's plan marked the step as dangerous, and an owner's estimate does not undo that.
- **Later risk lines.** A later risk line is accepted and logged, and the step's risk is the last risk line of its log. The panel of a later round does not follow it: each check is made by the reviewers that ran the first review.
- **The panel.** `larch implement-epic panel --run <run> --step <step> [--add <reviewer>]...` prints one line, `panel <reviewer> <reviewer>...`, from the step's risk:

  | Risk | Panel |
  |---|---|
  | `easy`, `moderate` | `codex cursor` |
  | `hard`, `risky` | `codex cursor opus` |

  then each `--add` reviewer, once, whatever the risk. A step with no risk line fails (exit 1) with `no risk logged for <step>: log its risk before the first review`, so no first review is staged without one.
- **Added reviewers.** `--add` names a reviewer a run's rule adds to every review of the step, such as `fable` when the step's note or the owner's context names it. Fable is never a default, because it costs too much. Which words name a reviewer is the owner's reading; larch does not scan for them. A name the pins file ([Reviewers](#reviewers)) lists no row for is refused (exit 1), naming the ones it lists.
- **Who can review.** `panel` prints who should review, not who can: whether each CLI is installed and logged in is the reviewer probe's answer, and who stands in for a failed one is the outage rules'.

## Agent cost rows

Under protocol 1 the costs comment, its row header, and its counts are exactly version 58's, except that a `<synthetic>` line is no request under both protocols (#9335). Under protocol 2 (#9151) each agent's row says more, and the comment is read by name.

- **The comment's shape.** Its text is parts separated by one blank line. A table part is a line `table <name>`, then a tab-separated header, then its rows. Every other part is one tagged line whose first word says what it is: `driver`, `driver-interval`, `context`, `prices read`, `transcript`, and the price lines. A reader finds a table by its name and a column by its header name, and skips a table or column it doesn't know. A comment whose first line is version 58's row header is read as version 58's.
- **`table agents`.** One row per agent, with columns `key`, `agent`, `item`, `role`, `model`, `requests`, `over_200k`, `peak`, `input`, `output`, `cache_read`, `write_5m`, `write_1h`, `rewrites`, `rewritten`, `starts`, `notices`, `first`, `last`, `cost`, `description`, `to_150k`, `to_200k`, `to_250k`, `past_250k`, `opening`, `written_at`, `first_id`, `last_id`.
  - `agent` is the `<id>` of the agent's `agent-<id>.jsonl`, or `loop` for the loop driver, whose row has item `-`, role `loop`, and description `loop driver` (see [The loop driver's row](#the-loop-drivers-row)). `model` lists the distinct models of its requests, sorted and comma-separated.
  - `first` and `last` are UTC to the second (`2026-01-02T03:04:05Z`). `cost` is dollars with exactly 4 decimals, the exact cost rounded half up at the fourth place.
  - `to_150k`, `to_200k`, `to_250k`, and `past_250k` count its requests by context: under 150,000 (the fixer limit), to under 200,000, to under 250,000 (the hand-back limit), and 250,000 or more. `opening` is its first request's context.
  - `rewritten` sums what its rewrites wrote, and `written_at` lists each as `<time>/<tokens>` (`-/<tokens>` with no time).
  - `first_id` and `last_id` are its first and last request's ids, percent-encoded: every byte but ASCII letters, digits, and `- . _ ~` as `%XX`, and an id of `-` alone as `%2D`.
  - A column with nothing to say is `-`.
- **A request.** An assistant line with a `message.usage` object, unless its model is `<synthetic>`. Its id is `message.id`, else `requestId`, else `uuid`, and a repeated id counts once. A line that is not JSON is skipped.
- **Tokens.** With `w` the `cache_creation_input_tokens`: when `usage.cache_creation` is an object, `write_5m` is its `ephemeral_5m_input_tokens` and `write_1h` is what is left of `w`; otherwise all of `w` is `write_5m`. A request's context is its input, cache reads, and `w`.
- **A rewrite.** A request after the first that wrote at least 20,000 tokens while reading under half the previous request's context from the cache.
- **Starts.** A user line whose content is a string counts when it is `isMeta` with origin kind `coordinator` (the starter resuming the agent), or when it is not `isMeta`, not a compact summary, and has no origin kind or `human`. Reminders, task notifications, and a compacted context's summary count nothing.
- **Notices.** A line whose origin kind marks a background task notice and whose `<summary>` ends `is waiting on its own background work`. Claude Code writes it as a user line or as a queued attachment, and both count.
- **Sums.** The tripwire's averages, the session's spend, and the price lines use the exact costs, so rounding a row never moves a trip.
- **The audit.** `/audit-implement-epic` reads both forms by column name. A version-58 row's new columns read `-`, its cost the cents as written. An agents table lacking a column the audit reads is malformed.

### The panel's CLI calls

Under protocol 2 (#9183) every reviewer call that ran a CLI has a costs row of its own, since none of the panel is a Claude Code agent and none of it is in any transcript. Under protocol 1 the costs comment and `price` are version 58's, whatever usage files a step holds.

- **The usage file.** `<run>/steps/<step>/cli-usage.tsv`, tab-separated, read by column name, its header `step role round reviewer attempt model input cache_read cache_write output reasoning seconds start end status cache_write_1h billing`, written whole beside its place and linked in, so two calls ending together never truncate each other's row. `role` is `review`, `discuss` or `check`; `round` is as `review-cli` was given it (`3`, `2-1`); `reviewer` is the CLI; `start` and `end` are UTC; `status` is `ok` (wrote), `kept` (another call wrote the file meanwhile), `late`, `failed` or `stopped`. `cache_write` holds every cache write and `cache_write_1h` the part that lives an hour. `billing` is `subscription` or `metered`, from the transport: Codex is `metered` through the `OPENAI_API_KEY` override and `subscription` otherwise, Cursor is `subscription`, and Opus and Fable are `metered`. A row with no `billing` column, written before it existed, takes those defaults with Codex on its subscription.
- **Codex totals.** Codex reports a resumed thread's running total, not the call's own tokens. Each Codex call that took a turn keeps the total in its own file, `usage-<role>-<round>-codex-<attempt>[-for-<reviewer>]-<digest>.md`, one line: the thread id and its input, cache read, cache write, output and reasoning totals, tab-separated. `<digest>` is the first 12 hex digits of the line's SHA-256, so two calls of one round and attempt keep two files and two comments. The file is posted on the `--post` PR after the row is written, so a stop never leaves a posted total that no row counted. A resumed call's baseline is, field by field, the highest total kept for its thread in the step directory, its files from this run and those `round-fetch` fetched from the PR. Its own tokens are its total less that baseline. A call that reported no thread id, or a malformed one, counts against the thread it resumed. A call that reported another thread counts against that thread.
- **The rows.** `price` and the checkpoint read every step's usage file in the run each time they price, so a row never counts twice. A step directory that is a link is another run's, whose session counts its calls. Each usage row adds one row to `table agents`:
  - `key` is `cli:<step>:<role>:<round>:<reviewer>:<attempt>:<status>`; `item` is the step; `role` is `<role>-<reviewer>` (`review-codex`, `discuss-cursor`, `check-opus`).
  - `model` is its model; `requests` 1; `over_200k` 0; `peak` its input, cache read and cache write together; `input`, `output` and `cache_read` as written; `write_5m` its cache write less its `cache_write_1h`; `write_1h` its `cache_write_1h`.
  - `rewrites` and `rewritten` are 0, `starts` 1, `notices` 0, `written_at` `-`, and `first` and `last` its start and end.
  - `cost` is its price in dollars to 4 places.
  - `description` is `<step> <role> [<k>] <reviewer>`: `<k>` is a vote's discussion round, or a check's or a later review's round (`7 check 3 codex`, and `7 review codex` for the first review).
  - `agent`, the four context bands, `opening`, `first_id` and `last_id` are `-`: a CLI call has no Claude Code transcript, is no Claude request, and has no context to band.
- **Prices.** A row is priced at the prices table's row for its model and billing mode, as [Prices](#prices) says: a `subscription` row at 0, and a `metered` row at its list prices, 1-hour writes at their own rate and the long-context factor applied. A row whose model and mode have no row in the table is unpriced: `unpriced model <model> (<mode>): add its row to prices.tsv`, and the checkpoint exits 4, as for an unpriced Claude model.
- **Malformed files.** A first line that is no known header (this one, or the same without `billing`), a row that can't be read, or a `cache_write_1h` above its `cache_write` fails the pricing with the file's path and line, the same way.
- **The audit.** `/audit-implement-epic` reads the `cli:` rows beside the agents' rows. Each call keeps its own role (`review-codex`, `check-opus`), so the per-session role table and "Cost by role" show each reviewer's cost on its own line, after the agents' roles. The "Reviewer agents" column of "Review rounds" counts a step's `review-<cli>` calls beside its reviewer agents.

## The session row, checkpoints and drains

Under protocol 2 (#9152) the costs comment also holds three tables after `table agents`. Under protocol 1 the comment and `checkpoint --late` are version 58's.

- **`table session`.** Columns `session`, `first`, `last`, `skill`, `requests`, `over_200k`, `written_again`, `driver`, `agents`, `total`, `steps_finished`, `average_finished`, `steps_started`, `average_started`, `targets_counted`, `average_skills`, `note`. There are two rows: the session's, keyed `<key>.<n>`, and the loop driver's, keyed `<key>` with the note `loop driver` and `-` in its six step and average cells. The session's row leaves the loop driver out. An unpriced loop driver's row is `-` in every figure, and its note says why (see [The loop driver's row](#the-loop-drivers-row)).
  - `first` and `last` are the earliest `first` and latest `last` over the row's agents. `requests`, `over_200k`, and `written_again` (the agents' `rewrites`) are sums.
  - `driver` is the session agent's cost on the session's row and the loop driver's cost on its own row. `total` is the row's sum, and `agents` is `total` less `driver`. All three are dollars with 4 decimals.
  - The six step and average cells are the tripwire's `finished`, `started`, and `skills` figures at this checkpoint. Each is `-` where the tripwire prints `-`.
  - `skill` is the larch version the session ran on the session's row, and the version the loop started with on the loop driver's row (see [The skill's version](#the-skills-version)).
- **`table checkpoints`.** Columns `session`, `time`, `requests`, `context`, `dollars`, `finished`. Each checkpoint adds a line: the session agent's last request time (or the checkpoint's own time if it has none), its requests and last context, its cost so far, and the steps finished. The lines are thinned by their own `time`, not by when they were written. Two lines from the same second keep the later one. From the first line, a line is kept when it is 600 seconds or more after the last kept line, and the last line is always kept. These lines replace version 58's `driver` lines.
- **`table drains`.** Columns `session`, `time`, `context`. The first checkpoint (or `context --driver`) that finds the session agent's context at or over `LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT` writes the run's `draining` record as `<time>\t<context>`, once. Later checkpoints leave it as it is. The drain line comes from that record and is never thinned. An empty record, as an older checkpoint wrote, gives no drain line.
- **`checkpoint --note <text>`.** A note is one line with no tab and no `|`. Any other note is refused with exit 1, and nothing is written. The note becomes the session row's `note`, and a checkpoint without `--note` writes `-`. At done the session passes `--note 'epic closed'`.
- **`checkpoint --late`.** Under protocol 2 it exits 1 and names `record-session`.
- **The audit.** `/audit-implement-epic` reads the three tables by name. It reports a session's summary row, its drain, and a late record, and a drains row shows the session drained.

### The loop driver's row

Under protocol 2 (#9158) a session's costs comment prices the loop driver over that session's interval alone, so the loop rows of a loop's sessions sum to the loop driver's spend once. Under protocol 1 the loop driver's row prices the whole main transcript in every session's comment, as version 58's does.

- **The transcript.** The checkpoint reads the loop driver's transcript from the session's binding, under the [path rules](#transcripts). A session with no binding, or whose transcript breaks those rules, has no priced loop driver row: its `table session` row reads `-` in every figure with the note `loop driver: no transcript bound`, `table agents` has no loop row, and the checkpoint goes on. A binding and run that name no loop give the note `loop driver: no loop recorded`.
- **The loop.** Its directory is `run.tsv`'s `loop`, else the binding's; its id `run.tsv`'s `loop_id`, else the binding's.
- **Where the loop began.** The loop's first session's `launched` is the first line of `sessions.tsv` whose `loop` is the loop's id. The loop began at the operator's last prompt at or before that time, compared to the millisecond. A prompt is a user line whose content is a string (no tool result), not `isMeta`, not a compact summary, and with no origin kind or `human` (no task notification). Lines before that prompt are skipped before any request is counted or priced, so a model with no price there fails nothing. With no such prompt, nothing is skipped. A later loop in the same transcript begins at its own first launch's prompt.
- **The interval.** A session's interval is `(from, to]` of request times. `from` is the latest `to` of the loop's other sessions in the loop directory's `driver.tsv`; for the loop's first interval it is the loop's beginning, inclusive. `to` is the checkpoint's own time to the millisecond. Each request counts once, by its id, in the interval its time falls in. A request with no time counts in the interval of the checkpoint that first sees it.
- **`driver.tsv`.** Header `session id loop from to untimed`, tab-separated, one line per session, times as `2026-01-02T03:04:05.678Z` (`from` is `-` when the loop had no prompt to begin at). `untimed` lists the percent-encoded ids of the requests with no time that session counted, comma-separated, or `-`, so no later interval counts them again. After a checkpoint's costs comment is written, it replaces its line or adds it, writing the file whole through a temporary file and a rename. A checkpoint whose comment write fails leaves the file as it was, so the next checkpoint's interval starts at the last cut that reached the epic. A session that never checkpointed leaves no line, and its requests fall into the next session's interval.
- **The row.** `table agents`' loop row is keyed by the bare session id, with agent `loop`, item `-`, role `loop`, and description `loop driver`. Its first and last request ids and times are its interval's. The line `driver-interval <loop id> <from> <to>` (UTC to the millisecond) follows it in the comment, so an audit can join a loop's rows and check that their intervals touch and don't overlap. `table session`'s loop driver row carries its dollars in `driver` and `total`.
- **What the sum means.** For a loop whose sessions all checkpointed, the loop rows sum to every request of the loop driver's transcript from the loop's beginning to the last checkpoint, each once. The loop row counts in none of the tripwire's averages, not in its `spend`, and not in `loop-start`'s `spend`.
- **Both forges.** Nothing here reads or writes the forge beyond the costs comment, the same on GitHub and GitLab.

### A session recorded late

`larch implement-epic record-session --epic <ref> --session <n> (--run <run directory> | --key <session key>) [--transcript <.jsonl>] --note <text>` records a session that ended without its last checkpoint (killed, out of context, the machine slept). It runs outside any session and writes the session's comments only, never the body, so it takes no lock.

- **Transcripts.** The loop driver's transcript is the run's `transcript` record, else the session's binding, else `--transcript`. It prices the agent described `session <n>` and its agents as a checkpoint would, and with `--run` the panel's CLI calls of the run's steps ([The panel's CLI calls](#the-panels-cli-calls)). Without `--run` it cannot read those calls again, so it keeps the `cli:` rows the session's last checkpoint recorded, cost and all. An agent whose description a step's and a work's could both have, such as `q6 review` with a step `q6`, stays the step's: the steps are the run's state table's, or without `--run` the state table in the epic's body.
- **The loop driver.** Its loop comes from the run's `run.tsv`, else the session's binding. It counts the loop driver from the loop's last cut to the last request before the next session's `launched` (when no later session of the loop launched, to now, or to the last request before the beginning of a later loop in the same transcript, found by another loop's binding that names that transcript and launched after this session), and records its cut in `driver.tsv`, only while no later session of the loop has a line there. Otherwise a session with its own line there is priced again over that line, from its `from` to its `to` with the untimed requests it lists, as its last checkpoint counted it, and `driver.tsv` stays as it is. A session with no line there reads `-` with the note `loop driver: counted in session <id>`, naming the later session whose interval holds those requests. A session the loop's `sessions.tsv` doesn't list reads `loop driver: no loop recorded`. So the sum stays exact whichever of the two is written first.
- **What it writes.** The session's costs comment, by its key, edited in place among the trusted comments. A comment with the key's marker by an untrusted account is left alone, and a new one is written beside it. Every other session's comments stay as they are.
- **What it keeps.** From the session's earlier row: `skill` and the six step and average cells, or `-` in each for a session never recorded. From the loop driver's earlier row: `skill`, or `-`. Its checkpoint lines, drain, `context` line, `skill` line, and `tripwire` line stay. It adds no checkpoint line, since its context is unknown. It adds the line `recorded-late <UTC time>`.
- **With `--run`.** The key and number come from the run. Its `anomalies.md`, when present and not blank, replaces the session's anomalies comment. Its `draining` record, when it holds a line, is the drain line.
- **Output.** `recorded <key> <dollars> <epic>`: the session's rows without the loop driver's, 2 decimals.
- **Refusals.** Exit 1 with the epic unchanged: an unpriced session (`unpriced <why>`, as `price` prints it), an `anomalies.md` it can't read (before any forge read), a `--key` that is no session key, a note that breaks the note's rule, a state block in the epic's body it can't read (without `--run`), or an epic or comments it can't read or write.

## The per-step cost table

`larch implement-epic table --run <run directory> [--all]` (#9156) prints what each step cost. It is a new command, so it works on runs of either protocol. A column that a version-58 record lacks reads `-`. It reads the epic's comments and each PR's size from the forge and writes nothing.

- **Which sessions.** Without `--all`, the run's own session: priced now from its transcripts, as a checkpoint prices it, else from its last costs comment. With `--all`, every session of the epic, from the epic's trusted costs comments (parts joined), with the run's own session priced now in place of its comment when it can be.
- **Which steps.** The run's state table gives them, in its order. Without `--all`, each step an agent of the session was charged to or that the session started. With `--all`, every step except one that is `todo` or `dropped` and that no session charged.
- **Columns**, in order: `Step Issue PRs Kind Lines Dollars Own Fix Review-opus Discuss-opus Other Rounds/3 Blocking Not blocking Capped Alone Peak k Over 150k Over 200k Fixer rounds Codex k in/cached/out Cursor k in/cached/out`.
  - `Issue` and `PRs` show each reference as the project's last path part and its number (`widgets#12`, `widgets!3`). PRs are comma-separated, and `-` means none.
  - `Kind` is the level of the last `risk` line in any session's timeline for an issue step, or `-` with none. For any other step it is the step's kind.
  - `Lines` is additions plus deletions over the step's PRs. It is `-` with no PR, or when the forge gives no size for one of them.
  - `Dollars` is everything charged to the step, with 2 decimals. Then by role: `Own` (`own`, successors included), `Fix` (`fix`), `Review-opus`, `Discuss-opus`, and `Other` (every other role).
  - `Rounds/3`, `Blocking`, `Not blocking`, `Capped` and `Alone` are the state's `rounds`, `blocking`, `other`, `capped` and `decided_alone`.
  - `Peak k` is the largest `peak` of the step's `own` rows, in thousands. `Over 150k` is those rows' `to_200k + to_250k + past_250k`, and `-` when one of them has no bands (a version-58 row). `Over 200k` is their `over_200k`. All three are `-` for a step with no `own` row.
  - `Fixer rounds` counts the distinct rounds named by the step's `fix` rows (`<step> fix <n>`). A fixer started again for its round counts once.
  - The Codex and Cursor columns are the input, cache read and output tokens of the step's rows for that CLI's panel calls (roles ending `-codex` or `-cursor`), in thousands, `/`-separated.
- **Shared rows** follow the steps, each with its dollars in `Dollars` alone: `shared: the session agents`, `shared: the loop driver` (the sum of the loop rows with a `driver-interval` line, each its own interval, plus the newest row of each transcript among the rows without one, by last request, on a tie the later session's: a version-58 or protocol-1 loop row prices the whole main transcript of its operator conversation and holds every earlier row of that transcript, so each transcript counts once; rows price one transcript when their `first` matches, and their `first_id` too when both have one), `shared: charged to no step` (item `-` or no step of the state), `shared, in all`, and `shared, a step` (that sum over the number of step rows).
- **Summary rows.** `mean` and `median` are given for each column from `Lines` to `Fixer rounds`, over the steps that have a figure. A median of an even count is the mean of the two middle values in numeric order. Dollars have 2 decimals, and the rest have 1. `mean, the shared in` and `median, the shared in` add `shared, a step` to the dollars' figure. `per 1,000 lines` is 1,000 times the dollars of the steps with lines over their lines. `per 1,000 lines, the shared in` adds `shared, a step` for each of those steps.
- **What is unknown.** A step started by a session that can't be priced now and has no costs comment shows `-` in every dollar column. With `--all`, if a session's costs comment ends before the last line of its timeline and no `recorded-late` line came since, the dollars of the steps it charged are a floor, marked `+` (`4.10+`). A step no session charged shows `-`. Unknown and floor dollars are left out of the dollars' means, medians and per-1,000 figures.
- **Output.** The first line is `Each step's cost, over <which sessions> (dollars at list prices read <YYYY-MM-DD>; k: thousands of tokens):`. `<which sessions>` is `session <key>`, or `every session of the epic, <keys>`. Clauses follow it, each after a semicolon and a space: `session <key> unpriced (the dollars of the steps it started -)`, `session <key> to its last checkpoint (<time>): the dollars of steps <steps> at least those shown (+)`, `the loop driver of the version-58 sessions <keys> from its newest row (session <key>'s)` (one for each transcript priced by two or more loop rows without a `driver-interval` line, naming that transcript's sessions), and `no cost recorded for step <s> (its dollars -)`, in that order. The table follows in a code fence. Each cell is padded to its column's widest cell plus two spaces, the last column is unpadded, and trailing spaces are removed. It exits 1, printing nothing, on a run with no state or a costs comment it can't read.

### The done summary

Under protocol 2, `finish --run <r> --file <summary>` writes:

```text
FYI: Epic done: <epic URL>
<epic title>
Child Issues: <the number of the epic's child issues>
Affected Repos:
<one repository URL a line>
Not children (the forge's child limit):
<one issue URL a line>
Summary: <the file's text>
```

- **`Affected Repos`.** Every repository with a child issue, or with a PR of a `merged` or `done` step (skill steps' PRs included), sorted, each once, as the forge's web URL.
- **`Not children`.** This line and its issues appear only when the found table has rows whose `adopt` is `no: child limit`, or a marker comment of the run's account names a plan issue refused for the child limit. Each issue is listed once, and an issue that is a child now is left out.
- **One header.** The file holds the text alone. If it starts with this header anyway, the header is dropped, and so is a `Summary:` label that starts the text. The header is the first non-blank line starting `FYI: Epic done:`, the line after it, then count, list and URL lines up to a blank line or the text. A URL after that blank line belongs to the text. A file that is missing, empty, or holds the header alone is refused with exit 1, and nothing is closed or written.
- **At done.** `loop-end` prints `done`, the summary as `finish` wrote it, a blank line, then `table --all` for the hand-back's run. When the table can't be made, it prints `Each step's cost: none, <why>` instead, so a failed table never blocks the end of a finished run.
- **Both forges.** Reads go through the run's forge interface: GitHub's sub-issues and PR additions and deletions, and GitLab's epic children and MR diff statistics. Only the reference forms (`#`, `!`) and URLs differ.

Under protocol 1, `finish` and `loop-end` print and write what version 58 did.

## The skill's version

A run spans many sessions and often several larch releases. Under protocol 2 (#9153) every session records which larch it ran, and `loop-start` says when the running larch is older than the run's records. Under protocol 1, `loop-start`, `checkpoint` and the state block are version 58's: no `skill` line, no version recorded.

- **What identifies the running larch.** `version` is `version` in `${CLAUDE_PLUGIN_ROOT}/.claude-plugin/plugin.json`, three numbers. `projection` is the 40-hex projection commit the install was fetched from, the release tag's commit. `source` is the 40-hex commit on `main` the release was cut from, the projection commit's first parent. The release workflow builds the executable with both commits as constants: `LARCH_RELEASE_PROJECTION_COMMIT` and `LARCH_RELEASE_SOURCE_COMMIT`, set for the release build alone. A development build, an override executable, or a release built before this change has neither, so both are `-`. A version larch can't read is `-` too, and every line still prints.
- **Recorded per session.** Each protocol-2 checkpoint writes the line `skill <version> <projection> <source>` into the session's costs comment, and the session row's `skill` cell holds `<version>`. At the loop's first session, `loop-start` writes the running version to the loop directory's `skill` file. Each checkpoint copies that file into the loop driver's row's `skill` cell, or `-` without one. A loop driver keeps the text it started with for the whole loop, so its row names that version even when a later session runs a newer install.
- **Recorded on the epic.** Each protocol-2 checkpoint writes `Written by larch <version>.` into the state block, after the `Protocol: 2` line: the version of the state's last writer. A version larch can't read writes no such line. A state block with no such line has no recorded version.
- **`loop-start`'s `skill` line.** Under protocol 2 it is always printed, after the `tripwire` line, in one of three forms. A tab separates `skill`, the version, and the note; the note's own words are separated by spaces:

  ```text
  skill <version>
  skill <version> older than the run's <recorded version>
  skill <version> stale working tree <X.Y.Z> ahead of installed <X.Y.Z>
  ```

  `older than the run's` is printed when the state block's recorded version is higher than the running one, by major, then minor, then patch, each as a number. An equal or lower version, or one that is not three numbers, prints the plain line. `stale` is printed only when the current directory is a larch development checkout (its git working tree holds `skills/implement/SKILL.md`) whose `.claude-plugin/plugin.json` is ahead of the installed plugin's. This is `scripts/check-stale-plugin.sh`'s rule written in Rust with the same cases: every other outcome (not a dev clone, versions match, installed ahead, skipped) prints no `stale`. When both hold, `older than the run's` is printed.
- **Nothing updates itself.** No command fetches, installs or upgrades larch, and nothing refuses to run because of the version. The operator reads the `skill` line and decides whether to update first.
- **The audit.** `/audit-implement-epic` reads the `skill` line.

## Blocks in the epic

Only bounded blocks live in the epic body. A checkpoint rewrites only these blocks, keeps every other byte, and proves the write keeps the shared description contract with `/epic`'s proposal block (`check_shared_description_write`, writer `ImplementEpic`).

```text
<!-- implement-epic:<name>:begin -->
...
<!-- implement-epic:<name>:end -->
```

| Block | Where | Holds |
|---|---|---|
| `plan` | body | the Plan table: `Step \| Status \| Issue \| Blocked by \| What`, each row after its blockers, no dropped step |
| `state` | body | the state, waiting, found, and moved tables as fenced `state.tsv`, `waiting.tsv`, `found.tsv`, `moved.tsv` blocks, plus a `Skill steps: none` line when set |
| `continuation` | body | the last session's `continue.md`; removed when the epic closes |
| `timeline` | comment per session | the session's step logs (see [Timeline](#timeline)) |
| `anomalies` | comment per session | the session's `anomalies.md` |
| `costs` | comment per session | the loop driver's row (key `<session key>`), the session's agent rows (key `<session key>.<n>`), driver lines, the session agent's `context <tokens> <ok\|over>` line, under protocol 2 the `skill <version> <projection> <source>`, `prices read <YYYY-MM-DD>`, and `driver-interval <loop id> <from> <to>` lines, and the price lines (`spend`, under protocol 2 `loop` and `session`, `finished`, `started`, `skills`, under protocol 2 `steps`, `tripwire`) when the checkpoint priced the tripwire; under protocol 2 the rows are `table agents` and every part is separated by a blank line (see [Agent cost rows](#agent-cost-rows)) |

Each per-session comment starts with `<!-- implement-epic:<name>:<session key> -->`, holds its text in a fence longer than any backtick run inside it, is edited in place at each checkpoint, and continues in `<!-- implement-epic:<name>:<session key>:2 -->` and so on. Round files on PRs are trusted from any account with write access, so a run can change operator or token (section 4.5). The per-session epic comments are matched by marker among comments by accounts with write access on GitHub; on GitLab, where larch reads no group membership, only the run account's epic notes count. Both rules fail closed. The first checkpoint replaces the plan's own first table whose first column is `Step`.

Under protocol 2 the state block's first line is the hidden writer line (see [One writer machine per epic](#one-writer-machine-per-epic)) and its next is `Protocol: 2`, then, when the writer's version is known, `Written by larch <version>.` (see [The skill's version](#the-skills-version)). A state block without the `Protocol: 2` line is protocol 1, and `Protocol: 1` is never written. Every reader refuses a block naming another number with `this epic's records are protocol <n>, newer than this larch reads`. A protocol-1 session on protocol-2 records is refused, and so is a protocol-2 `start-run` on protocol-1 records: the first `loop-start` of a new protocol-2 loop migrates them first (see [Moving a protocol-1 epic to protocol 2](#moving-a-protocol-1-epic-to-protocol-2)). An epic with no state block may start under either protocol.

Under protocol 2 each body block's marks must pair: no marks, or one begin mark followed later by one end mark, outside code fences. Any other arrangement is refused with `the epic's <name> block is broken: its begin and end marks don't pair. Mend the description by hand`, and a checkpoint writes nothing. Every command that reads the state block (`start-run`, `loop-start`'s `steps` line, `draft`, the checkpoint, and `audit-implement-epic collect`) goes through one reader, after [overflow parts](#size-and-overflow-parts) are put back. `loop-start` prints `steps none` only when there is no state block; a block it can't read fails `loop-start` with the reader's message, and the audit reports it as a fault.

### Size and overflow parts

Under protocol 2 (#9143) the size limit is per forge and checked on the whole body a checkpoint would write: the epic's own text, `/epic`'s record, every block, the operator's rules, and the continuation. GitHub allows 65,536 characters (Unicode scalar values); GitLab 900,000 bytes of UTF-8, under its 1 MiB, leaving room for a person's edits and `/epic`'s record. So a multibyte body can fit one forge and not the other. Per-session comments keep their own 65,000-character split and are not counted. Protocol 1 keeps version 58's rule on both forges: 65,536 characters of the composed body, and a body over it fails the checkpoint before anything is written.

A checkpoint composes the body unfolded. When it is over the limit, it folds, stopping at the first stage that fits:

1. **`state`**: the state block's four fenced tables, exactly as the block would hold them, go into the part `state`. The block keeps its other lines (the writer line, `Protocol: 2`, the `Written by larch` line, `Skill steps: none`) and lists the part where the tables were.
2. **`plan`**: the `plan` block's rows whose Status is `Done`, in table order, go into the part `plan`. The block keeps its unfinished rows, then `Finished steps: <count>, in the part listed below.`, then its part list.

Each checkpoint starts again from the unfolded body, so a body that fits again is written unfolded. The size is measured before anything is posted, with each listing's id written as 20 digits, the longest a forge gives. A body over the limit fully folded is refused with exit 1, `the epic body would be <size> <characters|bytes> with the state tables and finished plan rows folded, over <limit>: the epic is left as it is`, and nothing is posted or written. The checkpoint prints `body <size>/<limit> <characters|bytes> fold <none|state|state+plan>` right after its `checkpoint` line.

A part list has one line per comment, in the block the part came from:

```text
- part <name> <k>/<n> <comment id> sha256:<64 lowercase hex>
```

`<k>/<n>` counts the part's comments from 1; the id is the forge's decimal id (a GitLab note's number); the hash is SHA-256 of the comment's payload. A list whose numbers don't run 1 to `n` without a gap, that names a comment twice, or that lists another block's part is refused. A part comment's first line is `<!-- implement-epic:part:<name>:<k>/<n> -->`, then one sentence saying `/implement-epic` keeps part of the epic's state there and the epic lists it, then the payload in a fence longer than any backtick run inside it. The payload is the exact text between the fence lines. A part is cut at whole lines into comments of at most 65,000 bytes each, first line, sentence and fence included, and the payloads of `1/n` to `n/n` joined are the folded text.

**Reading.** One function, `blocks::parts::unfold`, puts the parts back before any protocol-2 reader of the `plan` or `state` block reads: `start-run` (so `next` and the state verbs), `loop-start`'s `steps` line, `draft`, the checkpoint's composition, and `audit-implement-epic collect`. It reads each listed comment by id and checks its payload's hash. A comment that is missing, is no part of that name and number, or doesn't match its hash fails the reader with `the <block> block lists part <name> <k>/<n> in comment <id>, which <is missing|doesn't match its hash>: the state can't be read`; it is never read as an empty table, and the audit reports it as a fault with the state unreadable. The hash is the trust: the body fixes the content, so a part is read whoever wrote it. A protocol-1 reader that meets a folded block meets protocol-2 records and refuses them as such.

**Writing**, under the epic's write lock:

1. Compose unfolded and fold, sized with placeholder ids.
2. For each comment of the new list, keep the listing of the confirmed body when its name, numbers and hash are the same; otherwise post the comment, read it back by id, and check its hash. A failure stops the checkpoint with the body unchanged; what it posted stays unlisted.
3. Write the body with the compare-before-write. Only a write that succeeds, or a read-back showing exactly this body, confirms it.
4. Delete the comments that begin with a part first line, pass the per-session comments' trust rule (write access on GitHub, the run's own account on GitLab), and are not listed by the confirmed body. A failed deletion prints `part <id> left: <why>` and does not fail the checkpoint; the next checkpoint's cleanup tries again. Other comments are never deleted.

The comments a confirmed body lists are never edited or deleted before the next body is confirmed, so after any failure the epic reads as the last checkpoint left it. **Keep the part comments**: deleting or editing a listed one by hand makes the state unreadable. The forge calls behind this are `read_comment` (one comment of the epic by id, with its author) and `delete_comment` (GitHub's issue comment, GitLab's group epic note).

### The operator's rules

A rule the operator gives in conversation reaches only the session agent that runs, so `rule` (#9160) writes it into the epic's description, where the next session finds it. It is a new command, the same under both protocols; only protocol 2's session brief says when to use it.

`larch implement-epic rule --epic <ref> --scope <scope> --question <q or -> [--date <YYYY-MM-DD>] [--file <path>]` takes the rule's text from `--file`, else from standard input. `--date` is today in UTC by default. It refuses, exit 1 with the epic unchanged: a date that is not `YYYY-MM-DD` with month `01` to `12` and day `01` to `31`; a scope that is blank, more than one line, or holds a tab or `|`; a question that is neither `-` nor one word of ASCII letters, digits, `_` and `-`; a rule with no line but blank ones; a file it can't read.

**The entry.** The date, the scope and the question, then the rule's lines, each after a `>` and one space (an empty line gets `>` alone), so that taking the quote off gives the rule back. Blank lines before the rule's first line and after its last are dropped.

```text
(2026-01-02, step s4, answering q3):

> merge acme/widgets#12 by hand
```

With `--question -` the first line is `(2026-01-02, step s4):`.

**Where it goes.** Under one `### The operator's rules` heading, outside every block larch writes (each `implement-epic` block and `/epic`'s record) and outside fenced code. A fenced line is never read as a heading or a block mark, and a fence the description ends inside runs to its end. When the section is there, the entry goes at its end, after one blank line: the section ends before the next heading of any level or the next block mark. When it is not, a new section goes before the first larch block other than `plan`, else before a fence the description ends inside, else at the end:

```markdown
### The operator's rules

The operator's rules for this run, each in their words, quoted, with its date, its scope and the question it answered, if any (`larch implement-epic rule`).

(2026-01-02, step s4, answering q3):

> merge acme/widgets#12 by hand
```

Every other byte of the description is kept, a last line with no line end included.

**Written once.** When the section already holds the entry whole (its lines in a row, and no quoted line right after them), nothing is written and `rule` prints `rule there <ref>`, tab-separated. A shorter rule that begins a longer one is no match, and a copy elsewhere in the description is none.

**The write.** Under the epic's write lock (see [One writer machine per epic](#one-writer-machine-per-epic)), with the lock line `<pid> rule of <epic> -`. Each try reads the description, puts the entry into the unfolded copy, folds it as a checkpoint does (see [Size and overflow parts](#size-and-overflow-parts)), with the entry counted in the whole body, and writes it with the compare-before-write and the shared description check. A body changed since the read is made again on a new read; after 5 tries the refusal is `the epic's description changed between the read and the write, 5 times: the epic is left as it is; run rule again`. A write whose answer was lost is told by the next read. When all 5 writes fail on a server error or timeout and no read finds the body changed, the forge is failing, not another writer: the refusal is `the epic's description could not be written: 5 tries failed (<last error>); the epic is left as it is; run rule again`. A body over the limit even folded is refused with the epic unchanged. An epic whose state block is protocol 1 is never folded: a body over the limit is refused.

**Read back.** After the write, `rule` reads the epic again and checks the entry is whole in the section, then prints `rule written <ref>` (tab-separated), followed by any `part <id> left: <why>` line of the part cleanup. Otherwise it refuses: `the rule isn't read back from <ref>: run rule again, which writes it where it isn't there`. A hand edit is never the fix, since a checkpoint could lose it.

**Both forges.** The description is the GitHub epic issue's body or the GitLab group epic's description, read and written through `RunForge`. Neither forge offers a conditional write, so the compare-before-write and the 5 tries narrow the window between two machines but don't close it. The size limits are the checkpoint's.

### Tables

`state.tsv` columns: `step kind issue blocked_by merge_after state mr head review rounds blocking other capped red_after note`, tab-separated with a header and `-` for empty. Kinds are `issue`, `skill`, `person`, `chore`, `reformat`; states `todo`, `doing`, `review`, `agreed`, `merged`, `done`, `dropped`. Every change is validated (every blocker a step, no cycle over `blocked_by` and `merge_after`) and a refused change leaves the table as it was. `waiting.tsv` is `kind ref holds since why` with kinds `approval`, `decision`, `person`, `question` (`q1`, `q2`, ...). `found.tsv` is `issue step bug_of`; `moved.tsv` is `issue to`.

Under protocol 1 every table has this fixed header in this order. Under protocol 2 each table is declared once as a list of columns, each with a name, optional older names, and an optional default, and is read by column name: the header's columns may come in any order, a column named twice, an unknown column, or a row with another number of cells than the header is refused, and a declared column the header lacks reads as its default (refused when it has none). A protocol-2 writer writes the declared names in declared order.

Protocol 2's tables record more. Protocol 1's tables, their validation, and every verb that reads or writes them stay as above.

- **`state.tsv`** is `step kind issue blocked_by merge_after state mr head review rounds blocking other capped red_after note decided_alone`. `decided_alone` counts the step's findings its owner settled alone after the review cap, or is `-`, unknown. A new step (`draft`, `add`, a found step) gets `0`. A version-58 table lacks the column and reads it as `-`, since a step version 58 worked may have had findings decided alone that nobody counted. `set <step> decided_alone=<n>` takes a count; `-` can't be set.
- **`found.tsv`** is `issue found_in against filed adopt`. `found_in` is the step the issue was found in, or `-` for none. `against` is the merged step it is a bug of, `none` for a bug of no merged step, or `-` for unknown. `filed` is the UTC date of filing, `YYYY-MM-DD`, or `-`. `adopt` is `-`, or exactly `no: child limit` when the forge refused to make the issue a child for its child limit. Version 58's `step` reads as `found_in` and its `bug_of` as `against` (a `bug_of` of `-` stays unknown, never `none`); its missing `filed` and `adopt` read as `-`. The reader checks form only, since a found row outlives a re-planned step; `found` names steps of the table.
- **`waiting.tsv`** also takes the kind `author`: an agreed step whose PR its author is to merge. Its `ref` is a PR reference (`owner/repo#<n>` on GitHub, `group/project!<n>` on GitLab) and `holds` names the steps whose PR it is. `waiting-add --kind author` refuses any other ref, including an issue the run knows (the epic, a step's issue, a found or moved row's issue), which on GitHub has a PR's form. Only its PR's merge or close settles it ([The waiting list under protocol 2](#the-waiting-list-under-protocol-2)), so the run never lands a step it holds.
- **References.** Each `blocked_by` and `merge_after` item is a step or `<step>:agreed`, never the row's own step. Anything else after a `:` is refused, and so is a step named both plain and with `:agreed` in one cell. Each step has two events, its agreement and its merge. Its agreement waits for each plain `blocked_by` step's merge and each `blocked_by` `<step>:agreed`'s agreement. Its merge waits for its own agreement, each plain `merge_after` step's merge, and each `merge_after` `<step>:agreed`'s agreement. An agreement is freed by `agreed`, `merged` or `done`; a merge by `merged` or `done`; a `dropped` step frees neither. The cycle check runs over these events and refuses a table whose steps wait for each other in a circle, naming one. So "A merges after B:agreed" with "B merges after A" is accepted, while two steps each blocked by the other, plain or `:agreed`, are refused. `next` and `land` read these items as [The scheduler under protocol 2](#the-scheduler-under-protocol-2) says.
- **A skill step's `head`** holds the state of each of its PRs, in its `mr` order: `merged`, `open`, `closed`, or `-` for not read yet; the whole cell is `-` when nothing has been read. The table check accepts this form, and only this form, in a skill step's `head`; every other step's `head` stays one commit SHA per PR. `step start` on a skill step sets its `head` to `-` and keeps its `mr`, since PR states an earlier attempt read are not confirmed by the new one.

### Round files on a PR

Under protocol 1, as in version 58: a final findings or answers file is posted on the step's first PR as a comment whose first line is `<!-- implement-epic:<step>:<file> -->`, then one line saying what it is, then the file in a fence. A step's owner opens that PR long before the session records it from the hand-back, so `round-post --pr <pr>` (#9317) posts on `<pr>` while the state lists no PR for the step or lists `<pr>` first, refuses any other PR, and writes no table; without `--pr` it posts on the state's first PR, as version 58 does. `round` prints one more than the largest `findings-<n>.md` or `answers-<n>.md` number. `round-fetch` restores only comments by accounts with write access (GitHub author association `OWNER`, `MEMBER`, or `COLLABORATOR`; GitLab Developer or above), the latest of each name, and never overwrites a file.

Under protocol 2 (#9178), every file of a step's review is posted on a PR of the step as soon as it is checked, and the next owner reads it back from every PR of the step, in any session, on any machine.

- **Names.** A round file's name is a letter or digit, then letters, digits, `.`, `_` and `-`, ending `.md`; a marked comment naming anything else is left alone. The files: `findings-<n>.md` (the compiled list, or a check's merged list), `findings-<n>-<reviewer>.md`, `triage-<n>.md`, `discuss-<n>-<k>.md`, `vote-<n>-<k>-<party>.md`, `outage-<n>-<k>.md` (a discussion round's panel outage), `answers-<n>.md`, `decisions-<n>.md` (the owner's decisions before a fixer's round), `decided-<n>.md`, `after-<m>.md`, `exhausted-<m>.md`, `session-<cli>.md` or `session-<cli>-<g>.md`, and a Codex thread's total `usage-<role>-<round>-codex-<attempt>[-for-<reviewer>]-<digest>.md`.
- **`round-post --run <run> --step <step> --pr <pr> --file <file>`** posts the file as a comment: the marker line, a line saying what it is (`--what`, else said from the name), a blank line, then the file in a fence of backticks longer than any run inside it, so no line runs as a slash command or quick action. An empty file is posted too. It prints `posted <pr> <name>`, or `there <pr> <name>` for a Codex total the PR already holds from the run's account.
- **Trust.** Only comments by the run's own account count: the account the forge token belongs to, read once per command through the forge's current-user call. Another author's marked comment is skipped with `skipped <name> comment <id>: by <author>, not the run's own account <account>`. So a run that changes account (another operator or token) finds no round files and reviews its open steps again. Epic comments keep protocol 1's trust rule.
- **Which comment counts.** Of the run account's comments of one name: for findings, triage, answers, decisions, marks and sessions, the first that is in its file's form (a session's first line holds a session id: a run of 8 or more letters, digits, `-` and `_` with a digit in it; answers parse as in [Answers and decisions](#answers-and-decisions); findings have numbered headings `## <i>. blocking: …` or `## <i>. not blocking: …`, each number above the one before (a compiled list keeps its triage numbers and skips a dropped item's), or no heading and only lowercase `key: value` lines; a reviewer's `findings-<n>-<reviewer>.md` may also have no heading and a `result: none` line, or a check's `settled:` and `later:` lines, beside other text (#9180); a name with no form check takes the first). For a discussion thread, and for a round's `decided-<n>.md`, which grows by one heading a decision, the latest. For a vote, the latest failed-party marker (`none: <why>` alone, after an optional `heads:` line), else the first ballots in their form: each `## <m>. keep|drop|amend <fix id>|amend new[: <reason>]` with a `severity:` line, an `amend new` with a `fix:` line, one per item (#9180). A vote of a counted round reads only comments posted before the round's first counting comment, by comment id: its compiled `findings-<n>.md` in form or, for discussion round 1, a `discuss-<n>-2.md` or `vote-<n>-2-*` comment. So a ballot posted after the tally never changes what the tally read. Each comment passed over prints `skipped <name> comment <id>: <why>`.
- **`round-fetch --run <run> --step <step> [--prs <pr>,…]`** reads the marked comments of the state's PRs of the step, then of the given ones not listed, and writes each chosen file into the step directory, its fence dropped. A file the directory has is this session's and is kept, except a copy the continuation carried from an earlier run (listed in the directory's `carried` file), which the PR's replaces and which leaves the list. A failed party's local marker vote is never replaced. It prints the `skipped` lines, then `fetched <name>`, `fetched <name> over its carried copy`, or `kept <name>` in name order, or `none`.
- **`round-adopt --run <run> --step <step> --pr <pr> --file <file>`** applies the same choice to one reviewer's `findings-<n>-<reviewer>.md`, `vote-*.md` or `session-*.md` and, when the PR's counting text differs, renames it over the local file, so two calls of one round end with one answer whichever posted first. It prints `adopted`, `same`, `kept` (a local marker vote), `none` (no comment counts yet: post it, then adopt again), or `late` (a later round was reserved since: nothing written), each followed by the file.
- **The round lock.** `<run>/steps/<step>/.round.lock` holds the taker's pid and who it is. It is written beside its place and linked in, so it is never seen half-written, and only its taker removes it, on any return. A taker waits up to `ROUND_LOCK_SECONDS` while a live process holds it. A lock whose process is gone is reclaimed under `.round.lock.reclaim`, re-read there and removed only while it is still the dead one's. An entry of that name that is no lock (a directory, a link, a file naming no process) is never taken. A malformed `ROUND_LOCK_SECONDS` is refused before any work. The lock orders the processes of one run directory only.
- **`round --run <run> --step <step> [--prs …]`** fetches, then under the lock prints `round <n>`: one more than the largest round of any round file in the step directory and of any reservation `round-<n>`. It reserves the number by creating `round-<n>` exclusively, holding the time and the step's PRs, so no number is given twice. `round --dir <step dir>` stays version 58's.
- **`round-review --run <run> --step <step> [--prs …]`**, before a first review and before each check, fetches, then under the lock counts the review rounds that ran: a round `n` with a reviewer's `findings-<n>-<reviewer>.md`, or whose `findings-<n>.md` is a check's (`settled:` and `later:` lines before its first numbered heading). The one check after agreement is not a review round: a round with an `after-<m>.md`, or whose `findings-<m>.md` has an `after: <n>` line before its first heading. Under 3 rounds it reserves the next as `round` does and prints `review <r> of 3`, then `round <n>`. At 3 it reserves nothing, prints `capped 3: review rounds <n>,<n>,<n>` and exits 3. The cap counts from the files, never from the state's `rounds` column, so every owner of the step counts the same.
- **`round-count --run <run> --step <step> [--prs …]`** fetches, reserves nothing, and prints `reviews <r> of 3: <rounds or none>`. A reserved round whose review wrote nothing counts none.
- **A late call.** A call that writes a file of round `n` holds the round lock from its last look for a later reservation to its write. When a round after `n` has been reserved (a successor took over), it writes nothing and prints `late <file>`.
- **Failures.** A PR that is no reference, a missing file, an unsafe name, a step that is none of the run's, a forge refusal, or no current-user answer exits 1 and writes nothing. A round lock not had in time exits 1 with nothing counted.

### Answers and decisions

Under protocol 2 (#9182), a fix round's `answers-<n>.md` has one numbered heading per finding of `findings-<n>.md`, each followed by one line of text: `## <m>. fixed in <sha>` (the fixing commit, at least 7 hex characters), `## <m>. later` or `## <m>. disputed`. Text may follow the kind on the heading line (`## 3. later: a separate issue`). Lines that are not numbered headings are the answers' text, so an empty file, or one with no numbered heading, answers a findings file with no finding.

- **What may be answered how.** A settled finding is answered `fixed`, or `later` when it was settled not blocking. `later` is never given on a finding headed `## <m>. blocking: …`. `disputed` is given only on a checker's new finding (its heading ends `(new)`) or on a red pipeline's failed job (its heading exactly `## <m>. blocking: the job <name> failed`), and never on a finding with a `settled:` line under it. The one fixing the round disputes a failed job when the job's log shows it failed for the infrastructure.
- **The owner's decisions.** When a fixer makes the round's fixes, the owner first writes and posts `decisions-<n>.md`, one heading per finding it decided not to fix: `## <m>. later: <why>` or `## <m>. disputed: <why>`, empty for none. Each answer other than `fixed` must be that finding's decision, and each decision must be answered as decided, so a fixer that swaps two answers with the counts unchanged is refused. A failed job's `disputed` is the fixer's own and needs no decision. The decisions file is checked against the findings by the same `later` and `disputed` rules.
- **`check-worker --kind answers --run <run> --step <step> --file <answers> --fixed <n> --disputed <n> --later <n> [--findings <file> [--decisions <file>]]`** prints `<file>: <f> fixed, <d> disputed, <l> later` and exits 0. On a refusal it prints every fault on its own line and exits 1: a missing file, a count that differs from the headings of its kind, a numbered heading of no kind, a number given twice; with `--findings` also an answer for no finding, a finding with no answer, and a `later` or `disputed` the rules above refuse; with `--decisions` an answer that is not as decided. The owner checks its own answers before posting them. A fixer's answers are written as `candidate-answers-<n>.md`, checked with `--decisions` by `fixer-check` ([The fixer past the limit](#the-fixer-past-the-limit)), and renamed to `answers-<n>.md` only once they pass. Only a passed file is posted, and only a passed file counts as a round's answers.
- **Protocol 1.** The `--file` form with no `--run`, or with a protocol-1 run, is version 58's: `--file --kind findings|answers --counts`, counts against headings, and any finding may be disputed. A `findings` file must also show its review (#9302), as §8.2 says. The protocol-2 arguments are refused there. Without `--dir`, `--file` is required, as in version 58. `--dir --round` is protocol 2's compiled form, which reads its run from the directory ([The compiled list](#the-compiled-list)). Under protocol 2 `findings` keeps its `--counts` form.

### Reformat and chore blocks

A reformat step's issue holds one fenced `reformat` block of plain-word commands whose first word is an allowed formatter or runner (`make` with no variables, `npx`/`uvx`/`uv run`/`npm exec` of a known formatter, `npm run`, `pre-commit run`, `cargo fmt`, or a known formatter). A chore issue carries `<!-- implement-epic:chore -->` and one fenced `chore` block of `close-pr`, `delete-branch`, and `close-issue` lines. Both blocks are trusted only when the issue's author and last editor have write access; otherwise the step becomes a question row.

### Clones

`clone --run <run> --step <step> [--prs <PR>[,<PR>...]] [--branch <name>]` gives one agent a fresh clone of a step in `<run>/steps/<step>/clones/<step>-<n>`, `n` the first number whose directory does not exist. The directory is claimed by creating it exclusively, so concurrent calls never share one, and `clone` never reuses or removes a clone; `clean` deletes it once the step merges. The step's PRs are its `mr` column, or `--prs` (change references of the run's forge). Each unmerged PR's branch is read from its source project, the fork for a fork PR; an unmerged PR whose source project the forge cannot name, as for a deleted fork, is refused with exit 1 before anything is cloned. The clone is of the last unmerged PR's source project, else the last PR's project, else the issue's; a step with no issue is refused. It is checked out at the last unmerged PR's branch, or with none at the project's default branch or `--branch`. Every other unmerged PR's branch is a local branch: tracking `origin` when its source project is the cloned project, else fetched untracked from a remote `project-<n>`, `n` counting the other projects in order of appearance, since git refuses some project names, such as `<owner>/x.lock`, as remote names. One branch name in two projects is refused, since a clone holds one. A merged PR is never fetched, and a PR closed without merging counts as unmerged. The output is tab-separated: `cloned <dir> <commit>`, then `pr <PR> <branch> <target> <head>` per PR in order, the head the clone's own and `-` for a merged PR.

### Reviewer calls: staging a step

`review-cli` is protocol 2's caller of the panel transport (#9179); a protocol-1 run is refused and never calls it. A reviewer runs with no network and no forge CLI, so everything it reads is staged as files in its own clone, and every reviewer of a round reads the same issue text, the same diffs from the same bases, and the same heads.

```
larch implement-epic review-cli --run <dir> --step <step> --cli <codex|cursor|opus|fable>
  --role <review|discuss|check> --brief <file> --clone <dir> --round <round>
  --attempt <1|2> --prs <pr>[,<pr>...]
  [--findings <file>] [--answers <file>] [--before <head>[,<head>...]]
  [--only <n>[,<n>...]] [--for <cli>] [--thread <file>] [--paths <path>[,<path>...]]
  [--post <pr>]
```

`<pr>` is `owner/repo#<n>` on GitHub and `group/project!<n>` on GitLab, lowest of a stack first. `--round` is `<n>` for a review or check and `<n>-<k>` (k 1 or 2) for a discussion vote. `--findings`, `--answers`, `--before`, `--only` and `--for` are a check's: the findings checked, their answers, the heads the fix started from (`-` for a merged PR), the findings the check is limited to, and the reviewer whose findings the substitute `--cli` checks. `--thread` is a vote's discussion thread. `--post` names the first of `--prs`.

- **Refused before anything** (exit 1, nothing staged, the clone unchanged, no CLI started): a missing option or a value that is none of its kind; an option the role takes not; a check without `--before` or `--findings`; a vote without `--thread`; an `--only` finding the findings file has not; a `-fast` model or no pin for the role and CLI; a step that is none of the run's or has no issue; a PR the forge cannot read or whose branch the clone has not; a `--before` of `-` for an open PR; a vote while the step directory has no `vote-<n>-<k>-owner.md` (`the owner votes first: …`); every PR merged; a forge refusal; a malformed `CLI_SECONDS`, `GRACE_SECONDS` or pins file.
- **The staging directory** is `<clone>/.git/scratch/review-<role>-<round>-<cli>-<attempt>/`, made empty for the call; under `.git`, nothing staged is a tracked change. It holds exactly: `issue.md` (the issue's URL, title and text, then its comments oldest first, each under `## Comment by <author> at <time>`, system notes left out); `pr-<i>.md` per PR (title, URL, description, and for a merged PR a line saying so); `diff-<i>.patch` per open PR; `heads` (one line per PR, the forge's full head id at the call, `-` for a merged PR); `brief.md`. A check adds `findings.md` (the findings checked, `--only`'s alone, an earlier check's `settled:` and `later:` lines above the first heading dropped), `answers.md` (the answers to those findings alone) when `--answers` is given, `fix-<i>.patch` per open PR from its `--before` head to its staged head, and `highest` (the highest finding number in the step's `findings-*.md` and `triage-*.md` files and the findings checked, this round's own `findings-<round>-<cli>.md` files left out, `0` for none). A vote adds `thread.md`. With `--paths`, each patch holds only those paths and `diff-<i>.stat` beside each diff holds the whole diff's `git diff --shortstat` line.
- **A diff's base.** For a PR whose target is an earlier open PR's branch in its own project (a stack), the clone's merge base of the lower PR's staged head and its own, as the forge's three-dot view of a stack: the lower head itself once the upper holds it, so the upper diff holds only its own change, and a lower fix not yet merged into the upper never shows in it reversed. Otherwise the forge's merge base for the staged head (GitHub's compare, GitLab's diff refs); one reported for another head is refused. A lower PR from a fork whose branch name the upper's own project also has takes the forge's merge base.
- **The clone at the head.** The checkout moves, detached, to the last open PR's staged head. Refused, the clone as it was: a head or base the clone has not, a head that is no full commit id, no head from the forge, a change to a tracked file in the working tree or the index (a staged change put back included), and an ignored file where the staged head tracks one.
- **The call.** The prompt is one line: `Read <stage>/brief.md first, and do what it says. What it names is in <stage>/, beside it, and the code is the clone, <clone>: read only those, write no file, run no gh or glab, and give your answer between the markers the brief gives.` The CLI runs in the clone with its pinned model and effort and a cleared environment holding only `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`, `TMPDIR`, `OPENAI_API_KEY`, `CURSOR_API_KEY` and `NO_OPEN_BROWSER=1`. Its raw output and the answer text (`answer.md`) go beside the staging directory, in the same name with `.out`. It prints `staged <dir>`, then `answered <cli> <session>` or `failed <why>`, or `stopped` (exit 143, on TERM, INT or HUP). The answer is then read as [Reviewer calls: the answer](#reviewer-calls-the-answer) says.

### Reviewer calls: the answer

After the call, `review-cli` (#9180) reads the reviewer's answer, checks it against what was staged, and writes the reviewer's file into the step directory. The owner triages, tallies and gates the landing on these files, so a malformed answer is a retriable failure, never a file. A protocol-1 run never calls it.

- **The answer** is the last block between a line `<<<IMPLEMENT-EPIC-ANSWER` and a line `IMPLEMENT-EPIC-ANSWER>>>` in the answer text (Codex's last message, Cursor's and Claude's result), blank lines around it dropped, trailing carriage returns and spaces ignored on the marker lines. Its first line is `heads: <sha>,<sha>,…`, one per PR in the step's order, each the staged head or a prefix of it of at least 7 hex characters, `-` for a merged PR's. Its last line is its role's counts line.
- **A review.** Findings numbered `1, 2, …` in turn, each headed `## <i>. blocking: …` or `## <i>. not blocking: …`, or a line `result: none` and no finding. Last line `blocking: <b>   not blocking: <nb>`, which must match the headings.
- **A discussion vote.** One ballot per item of the thread (a `## <m>. …` heading of `thread.md`): `## <m>. keep|drop|amend <fix id>|amend new: <reason>`, then `severity: blocking` or `severity: not blocking`, and for `amend new` a `fix: <text>` line. Last line `keep: <a>   drop: <b>   amend: <c>`. A ballot with its kind and no reason is written `## <m>. <kind>: no reason given`. A ballot may close with its own counts line (1 for its kind, 0 for the others); each is checked and dropped, and the counts are their sum. A counts line before any ballot, two in one ballot, or a ballot without one where others have one is a fault. An amend's fix id must be one the thread lists under that item as `fix <id> (…): …`; an id `<m>.<j>.<party>` must also be an `amend new` on item `m` in that party's `vote-<n>-<j>-<party>.md` of the step directory, `j` this round or round 1 (the owner's own vote of this round, written first, included). An item number written with leading zeros is refused.
- **A check.** First `settled: <numbers or none>` and `later: <numbers or none>`, then each finding still open under its number, its heading ending `(open after round <r>)`, and each new finding numbered above the staged `highest`, its heading ending `(new)`, in ascending order. Every finding checked is in exactly one of `settled:`, `later:` or open, and `later:` never holds one checked as blocking. An open finding keeps the severity it was given, and an `(open after round <r>)` heading names a finding checked (#9188). Last line `blocking: <b>   not blocking: <nb>`.
- **The file.** A review's and a check's is `findings-<n>-<cli>.md`; with `--for <reviewer>`, a check writes `findings-<n>-<reviewer>.md` with a line `checked by: <cli>` (an answer's own `checked by:` line is dropped). A vote's is `vote-<n>-<k>-<cli>.md`. The file is the answer with its counts lines dropped and its `heads:` line given the full staged heads.
- **Order of work.** Once the answer checks, the command takes the step's round lock ([Round files on a PR](#round-files-on-a-pr)), looks for a later round's reservation or file, and only then links the file into place, never writing through what is at its path. A later round reserved: nothing written, `late <file>`. The file there already, written by another call meanwhile: kept as it is, `kept <file>`. Something at the path that is no regular file, such as a dangling link: `failed`. The lock is released before any post. A file there before the call started is kept with no CLI called, no forge read but the post's, and no usage row, unless it is set aside as [Reviewer calls: one session per step](#reviewer-calls-one-session-per-step) says.
- **Post.** With `--post <pr>`, the file written or kept is posted on `<pr>` as a round file, unless a comment of it already counts there, and the comment that counts is read back and adopted as `round-adopt` does. Lines before the last: `posted <file>`, `posted <file> there already` or `unposted <file> <why>`, then `same <file>`, `adopted <file>` (another call's answer, now this file's text), `kept <file>` (a failed party's marker) or `unadopted <file> <why>`. After `unposted` or `unadopted` the owner calls again as attempt 2, which finds the file there, adopts the PR's answer if it has one, and else posts its own copy. The owner never posts a reviewer's answer by hand.
- **Usage rows.** Every call that ran a CLI appends exactly one row to `<run>/steps/<step>/cli-usage.tsv`, each attempt its own, and a call that kept a file before starting its CLI appends none. The file and its rows are described in [The panel's CLI calls](#the-panels-cli-calls). A row that could not be appended prints `unrecorded cli-usage.tsv <why>` before the result line, which it never replaces.
- **Stops.** `TERM`, `INT` and `HUP` are held off from the moment before the CLI starts. A stop that came before then ends the call with no CLI called and no row (`stopped`, exit 143). A stop while the CLI runs stops it and writes its row, status `stopped`, with whatever usage the CLI had reported. A stop that arrives after the CLI ended is taken after the row: the Codex total is still posted, the answer and its session file are not, and the call exits 143. A stop that arrives during a post is taken once that post is done, and the call ends `stopped`, exit 143: one during the Codex total's post keeps the answer from being posted, and one during the answer's post lets that post and its adopt finish. Since the signals are caught from before the CLI starts, no signal cuts the count or the row's write short.
- **Codex totals.** A Codex call that took a turn keeps its thread's running total in `usage-<role>-<round>-codex-<attempt>[-for-<reviewer>]-<digest>.md` in the step directory before its row and its answer, and with `--post` posts it after its row: `posted <file>`, `posted <file> there already`, or `unposted <file> <why>` (the owner posts it by hand with `round-post`; it needs no adopt). A total that can't be written fails the call with exit 1, no row and no answer.
- **Result lines and exits.** The last line is `wrote <file>` (exit 0), `kept <file>` (exit 0), `late <file>` (exit 0) or `failed <why>` (exit 2). `failed` reasons are the transport's classes (`timed out after <n>s (LARCH_IMPLEMENT_EPIC_CLI_SECONDS)`, `not logged in (<cli>)`, `rate-limited (<cli>)`, `capacity (<cli>)`, `session-lost (<cli>)`, `exit <status>: <first error line>`, or `exit <status>` when the CLI printed no error, …) and every answer fault: `no markers: …`, `an empty answer between the markers`, `no heads line: …`, `heads <given> differ from the staged ones, <staged>`, `no counts line: …`, the grammar's faults (several joined by a semicolon), `the step's round lock was not taken in <n>s`, and `the file could not be written: …` (the reviewer's file or the answer text `answer.md`). A failed call removes its staging directory, keeps its raw output, releases the round lock, and records its usage row before printing its line. Exit 2 means: run the same call once more as attempt 2. Exit 1 is a refusal before any call, including a malformed `ROUND_LOCK_SECONDS`, and also a Codex total that can't be written (`the Codex total <file> could not be written: …`): that call ran its CLI but left no row and no answer, so the owner fixes the step directory and runs the call again. A stopped call exits 143.

### Reviewer calls: one session per step

Under protocol 2 each reviewer keeps one session for the whole step (#9181). Its review, votes and checks all happen in that session, resumed at each call, so it remembers what it argued and conceded. Protocol 1 is unchanged.

- **The session file.** A reviewer's session is kept in `<run>/steps/<step>/session-<cli>.md`, its id on the first line (a letter or digit, then letters, digits, `.`, `_`, `:` and `-`). No other step resumes it. A session file with no valid id, or with one the reviewer's CLI cannot resume (a Codex or Claude id must be a UUID), fails the call, exit 1, before anything is posted or staged.
- **First call.** It starts a session, and under the round lock links the id the CLI reports into place as `session-<cli>.md` before the answer, never on a kept or late answer. Of two first calls ending together, the first to link wins: the second keeps the first's answer, or finds only its session and fails (exit 2) so that its retry resumes it.
- **Later calls** (a vote, a check, a retry) resume the session through the transport's resume command lines. The session goes on the PR before any answer of it.
- **A lost session.** When the transport says `session-lost`, the call writes the id to `.session-<cli>.lost` and fails, exit 2. Attempt 2 starts a new session in `session-<cli>-<g>.md` (`g` one past the last) and prints `session <file> <new id> replaces <old id>`, which the owner logs as a `note`. The last session file of a reviewer is its session. Rate-limit, capacity and login errors keep the session.
- **Two runs' sessions.** A successor owner in another run directory may start a second session of the same reviewer. The step's session is the one the PR's first counting comment of the session file names, whichever run posted first. A resumed call given `--post` reads the PR first: with no comment of it, it posts its own and reads it back; with another id, it writes that id over the local file (`adopted <session file>`) and resumes it. An id on the PR that the CLI cannot resume is never written over the local file, whether read first or read back after a post, before or after the CLI's call: `failed the PR's <session file> holds …`, exit 2, and before the call nothing is staged. Comments it cannot read, or a session not posted or not read back: no CLI called, no usage row, exit 2, with `failed <session file> is on no comment of the PR yet` or `failed <session file> is posted, but not read back as the PR's yet` for the last two, and a kept answer is not posted.
- **Writer records.** Each answer has a record beside it, `.<name>.writer`, holding `<cli> <session id>`, linked into place before the answer. An answer the PR does not have yet is posted only as the work of the PR's session. One written in another session is renamed `.<name>.set-aside-<session>`, never posted, with the line `set aside <file> as <new name>: session <A> wrote it, the PR's is <B>`. A kept answer set aside before the call is answered again in the PR's session; one set aside after it (a first call whose read-back finds another run's session, or a twin's kept answer) fails the call with `failed set aside …`, exit 2, and the retry answers in the PR's session. An answer with no record is taken as the session's the file held before any adopt. An answer adopted from the PR loses its record.
- **A substitute's check** (`--for <cli>`) writes the failed reviewer's file in its own session. An answer there is posted only with a record naming the substitute's session on the PR; every other is set aside (`unrecorded` where no session is named), with `set aside <file> as <new name>: <reviewer>'s session <id> wrote it, the PR's is <id>, <cli>'s, whose check --for <reviewer> this is`. A substitute with no session yet (a first call, or attempt 2 after a lost one) sets aside every answer there, saying `the PR's is none yet`. The failed reviewer's own later call posts a substitute's answer only where its record names the session the substitute's last session file holds, confirmed against the PR; comments it cannot read fail the call, exit 2, nothing set aside or posted.
- **What is posted** is the answer as the call read it under the round lock with its record. One linked at the path while the post runs is never posted: the PR's answer is read back over it (`adopted <file>`).
- **Lines** before the last, as they apply: `unposted <session file> <why>`, `unadopted <session file> <why>`, `adopted <session file>`, `set aside …`, `session … replaces …`. With the session on no comment of the PR, the answer is not posted: `unposted <file> its session <session file> is on no comment of the PR yet` when the session's post failed, or `unposted <file> its session <session file> is posted, but not read back as the PR's yet` when the post went through and the read-back did not confirm it; the owner posts the session file, adopts it, and calls again as attempt 2.

## Protocol 2 review: triage and settle

Under protocol 2 (#9185), once a step's review round `n` has run, the owner triages every reviewer's findings into one numbered list. Its numbers are the step's finding numbers from then on. The owner marks each item `accepted` or `contested`, and only contested items are discussed. `settle` tallies the votes, so the owner never counts them. Under protocol 1 nothing calls `settle`.

**The triage file.** The owner writes `<step dir>/triage-<n>.md`, logs phase `triage` with text `<n> accepted <a> contested <c>`, and posts the file on the step's first PR as a round file.

```text
heads: <each PR's head the reviews read, comma-separated, in the PRs' order>
reviewers: <the reviewers that ran, space-separated>
## <m>. accepted | contested: <one line>
raised: <the findings' ids, <reviewer>-<i>, comma-separated>
severity: blocking | not blocking
fix <m>a (<the ids that proposed it>): <the fix, as proposed>
fix <m>b (<ids>): <another reviewer's fix, where they differ>
why: <for a contested item: the owner's reason, with the line or the rule that shows it>
```

- A finding's id `<reviewer>-<i>` is finding `i` of `findings-<n>-<reviewer>.md`. Every numbered finding of every reviewer's file is in exactly one item's `raised:` line.
- `accepted` means the owner agrees: the item is fixed with its first fix at the triage's severity. `contested` means the owner disagrees, wants the fix or the severity changed, or the reviewers' proposals conflict.
- **A panel round** has no reviewer's findings file. Its items are raised by the last check before it, `raised: check-<i>`, and its `reviewers:` line names the parties. Past the step's 3 review rounds, every blocking finding `i` of that check must be a `contested` item `i` raised by `check-<i>` alone. An item may raise `check-<i>` only for a blocking finding that has had its 2 check rounds or is past the step's cap, and that went to no panel before ([Caps and the end path](#caps-and-the-end-path)).

**A vote file**, `vote-<n>-<k>-<party>.md` for discussion round `k` (1 or 2), holds an optional `heads:` line, then one ballot per item open in that round:

```text
## <m>. keep | drop | amend <fix id> | amend new: <reason>
severity: blocking | not blocking
fix: <for amend new alone: the proposed fix>
```

A party whose call failed after its retry has a file holding `none: <why>` alone, after an optional `heads:` line.

**`settle --dir <step dir> --round <n>`** reads `triage-<n>.md`, every `findings-<n>-<reviewer>.md`, the checks before a panel round, and the vote files of rounds 1 and 2, in one scan of the step directory. It reads nothing from the forge, so it behaves the same on GitHub and GitLab. Its rules:

1. **Parties.** A round's expected parties are the triage's reviewers and the owner (`owner`). A party whose file is `none:` is no party of that round; parties are counted round by round. The owner is never `none:`.
2. **A complete round.** A round decides only when every expected party has a file. Otherwise it decides nothing and is due again, so a successor owner calls only the parties with no file.
3. **The threshold.** With `p` parties, a side wins with at least `p - 1` of them when `p` is 3 or more, and with all of them otherwise. `keep` and every `amend` count as fix. Fix-or-drop and the severity are each settled by the threshold. An item settles when drop wins, or when fix wins and the severity is settled too.
4. **The second round, then a majority.** An item still open after round 1 goes to round 2. After round 2, a simple majority decides each count: fix when fix ballots are at least the drop ballots, blocking when blocking ballots are at least the not-blocking ones. A tie is fix and blocking, and its `how` is `tie`; otherwise it is `majority`. A fix wrongly kept costs one fix; a real fault wrongly dropped ships.
5. **A settled item is frozen.** Its ballots in a later round are ignored, even ill-formed ones.
6. **Which fix.** Only amendments name a fix: `amend <id>` names `<id>`, and `amend new` names `<m>.<k>.<party>`. The fix the most amendments name wins. With no amendment, the base fix wins: the triage fix with the most ids in its parentheses, then the first. With amendments tied at the most, the base fix wins when any ballot names it (a `keep`, or an amend of it); otherwise the tied fix the first party names wins, in the order owner, then the reviewers in the `reviewers:` line's order.
7. **What an amend may name.** A triage alternative of that item (`<m><letter>`), or `<m>.<j>.<party>` where `j` is 1 or 2 and earlier than the current round, and that party voted `amend new` with a `fix:` line on item `m` in round `j`. The owner's own `amend new` may also be named in the same round, since the thread lists it before the panel votes. A zero-padded id such as `02.1.owner` is refused.
8. **An outage.** When every reviewer's file of a round is `none:`, the owner's vote never decides alone. The stand-in `opus` votes, unless the triage names `opus`. With no stand-in file yet, `settle` prints `outage <k> opus due` and the round is incomplete. With its ballots it prints `outage <k> opus voted`, and `opus` is a party. When its file is `none:` too, or the triage names `opus`, it prints `outage <k> fix`: each open item settles fix with its base fix, at the triage's severity, `how` `tie`. Outside an outage the stand-in's ballots count for no one, but its `amend new` with a `fix:` line may be named later.

**Output.** On success, exit 0 and one tab-separated line per item, in number order: `item <m> <fix|drop|open> <fix id or -> <blocking|not blocking|-> <how>`, where `how` is `accepted`, `agreed 1`, `agreed 2`, `majority`, `tie` or `open`. Then the outage lines, then `settled accepted <a> agreed <g> majority <j> tie <t> dropped <d> open <o>`, then `due discuss 1`, `due discuss 2` or `due compile`.

**Refusals.** Exit 1, nothing on stdout, and every fault found on stderr: no triage; no reviewer, or a reviewer named twice or named `owner`; a findings file of a reviewer the `reviewers:` line doesn't name; a named reviewer with no findings file outside a panel round; the end path's panel missing an item for a blocking finding; a panel item raising a finding that does not block, a finding with check rounds left while the step has a review round left, or a finding that went to a panel before; an item numbered twice, of neither kind, or with no `raised:`, `severity:` or fix line; a fix line numbered for another item; a severity that is neither value; a raised id that is no finding of the round; a finding in no item or in two; a vote of no expected party; a `none:` with no reason, beside ballots or other lines, or for the owner; a complete round with no party; a missing ballot for an item open in its round; a ballot of no kind; a missing or unknown severity; an amend naming no alternative or an unknown one; an `amend new` with no `fix:` line; two ballots for one item; and a ballot for no contested item.

## Protocol 2 review: discussion

Under protocol 2 (#9186), each contested item of a triage is discussed by the owner and every reviewer that ran the review, in at most two rounds. A finding the owner disagrees with is argued by the people who read the code. It is not decided by the owner alone, and not escalated to a person who hasn't read it. The owner votes before it reads any other ballot, so its vote is its own judgment. Each reviewer votes in its own resumed session of the step ([Reviewer calls: one session per step](#reviewer-calls-one-session-per-step)), so it remembers its review and what it conceded, and reads the owner's reasons against them. This section is the owner's flow for a discussion round, which the protocol-2 owner's brief (#9207) carries. Protocol 1's single review agent and its `disputed` escalation are unchanged.

**Rounds.** Discussion round 1 always runs, for every contested item, so the panel sees the owner's reasons before anything settles. Round 2 runs while `settle` prints `due discuss 2`. There is no third round: after round 2, `settle` decides by majority.

**The thread.** For review round `n` and discussion round `k`, the owner writes `<step dir>/discuss-<n>-<k>.md`, one item per heading. Round 1 lists every contested item; round 2 lists the items `settle` prints `open`.

```text
## <m>. <one line>
fix <id> (<raisers>): <the fix>
> <party>, <round or triage>: <its position and reason>
```

- **The fixes**, one a line: the triage's `<m>a`, `<m>b`, and so on; in round 2 also each round-1 `amend new` as `<m>.1.<party>`; and the owner's own `amend new` of round `k` as `<m>.<k>.owner`. A ballot may amend only an id listed under its item.
- **The positions**, under the fixes: the owner's `why:` from the triage, and in round 2 each round-1 ballot, quoted. A quoted line starts with `>` and a space, so it never reads as a heading or a fix line.
- **Posting.** The owner posts the thread with `round-post` on the step's first PR before any call, and again as it grows. For a thread, the latest comment of its name counts.

**The owner votes first.** Before reading any other vote, the owner writes `<step dir>/vote-<n>-<k>-owner.md` in the vote form of [Protocol 2 review: triage and settle](#protocol-2-review-triage-and-settle): a `heads:` line with each PR's head, comma-separated, then one ballot per item. It posts the file. `review-cli --role discuss` refuses a call (exit 1) while that file is missing, so no reviewer's ballot comes before the owner's.

**Each reviewer votes in its session.** For each reviewer that ran the review, the owner starts these calls in the background, all at once:

```
larch implement-epic review-cli --run <dir> --step <step> --cli <reviewer> --role discuss
  --brief <file> --clone <clone> --round <n>-<k> --attempt <a> --prs <PRs>
  --thread <step dir>/discuss-<n>-<k>.md --post <first PR>
```

- **The brief** is `brief`'s for `<step> discuss <reviewer>`, from the template `references/v2/discuss.md`.
- **The session.** The call resumes the reviewer's session of the step. It starts a new one only where a lost session is replaced. Staging adds `thread.md`, the thread.
- **The answer** is a discussion vote as [Reviewer calls: the answer](#reviewer-calls-the-answer) checks it: a `heads:` line with the staged heads, one ballot per thread item, and a last line `keep: <a>   drop: <b>   amend: <c>` counting the ballots of all items together. A bare `## 1. keep` is taken as `keep: no reason given`. The file `vote-<n>-<k>-<reviewer>.md` holds the full heads and the ballots, without the counts line.
- **Faults.** Each of these is `failed <why>`, exit 2: no markers; no heads or counts line; counts that don't match the ballots; heads that are not the staged ones; an item of the thread with no ballot; a ballot with no `severity:` line; `amend <id>` of an id not listed under that item; an amend of `<m>.<k>.<party>` whose party's vote holds no such `amend new`; an `amend new` with no `fix:` line; two ballots for one item; and a ballot for an item not in the thread.

**Retry and failure.** A failed call runs once more as attempt 2. A reviewer that fails its retry is no party of that round. The owner writes its `vote-<n>-<k>-<reviewer>.md` holding `none: <why it failed>` alone, after an optional `heads:` line, and posts it. No `round-fetch`, `round-adopt` or `review-cli` writes over a `none:` file, whatever the PR holds: each prints `kept <file>`. So a late answer can't turn a recorded failure into a ballot after the tally has read it.

**An outage round.** When `settle` prints `outage <k> opus due`, the owner calls `review-cli … --cli opus --role discuss` (brief `<step> discuss opus`), retried once. Its file `vote-<n>-<k>-opus.md` is a party of the round. When it fails too, the owner writes its `none:` file, and `settle` prints `outage <k> fix` and settles each open item fix. The owner then writes `<step dir>/outage-<n>-<k>.md` and posts it with `round-post` on the step's first PR. The file names the items and why each call failed:

```text
outage <k> fix
items: <the open items' numbers, comma-separated>
<party>: <why its call failed>
```

**The tally.** After each round's files are in, the owner runs `settle --dir <step dir> --round <n>`. It never counts votes itself. While a party's file is missing, `settle` says `due discuss <k>` again, and a successor owner calls only the parties with no file. A call whose file is there already keeps it, with no CLI called.

**Log lines.** After each round, the owner logs phase `discuss` with `<n>-<k> parties <parties>`, the parties that voted comma-separated as [Timeline](#timeline) reads them (`1-1 parties owner,codex,cursor`). Then it logs phase `settled` with `settle`'s `settled …` line verbatim. After each review it logs phase `review` with `<n> ran <reviewers> failed <reviewers or ->`. A stand-in is written `<stand-in> for <cli>`, once for each CLI it stands in for: `1 ran opus for codex,opus for cursor failed codex,cursor`.

**A short panel.**

- **Opus in a review outage.** In a first review or a check, when neither Codex nor Cursor is left (each failed after its retry), the Opus reviewer reviews, even on an easy step: `review-cli … --cli opus --role review`, retried once. A step must have an independent reader before it merges, and Opus is the one CLI larch can always run.
- **No review at all.** When no reviewer's review call succeeds, nothing is reviewed and nothing merges unreviewed. The owner hands back `escalate` with the line `stuck no-reviewer <why>`. A fresh owner takes the step at its PR later.
- **The session's side.** When a hand-back's `reviewers:` line shows a panel CLI that failed, the session agent logs an anomaly and runs `reviewers` again before it starts the next step's owner. Steps go on with the reviewers that run, Opus standing in. The session never winds down for an outage. The session's brief carries this rule.

**Both forges.** The thread, the vote files, the `none:` files and the outage file are round files, posted through the forge interface: a PR comment on GitHub, an MR note on GitLab. Only the run's own account's comments count ([Round files on a PR](#round-files-on-a-pr)). Nothing else differs between the forges.

## The compiled list

Under protocol 2 (#9187), once `settle` says `due compile`, the owner writes the round's compiled list. It is what the owner fixes and what the checks read, so `check-worker` holds it to the tally: a fix copied loosely, an item dropped or a severity softened is refused, not lost.

**The list.** `<step dir>/findings-<n>.md` holds a `heads:` line first, then each item settled `fix` (accepted or voted), by its triage number:

```text
## <m>. <blocking | not blocking>: <one line>
<file>:<line>
<why it is wrong>
Fix <the settled fix's id>: <its text>
settled: accepted | agreed in round <k> | majority | tie
```

A dropped item stays in the triage and the votes with its reasons, and is not in the list.

**`check-worker --kind compiled --dir <step dir> --round <n>`** runs the tally of `settle` over the same step directory and compares. The run is the one the directory sits in, so the arguments of the other forms (`--file`, `--counts`, `--run`, `--step`, `--fixed`, `--disputed`, `--later`, `--findings`, `--decisions`, `--blocking`, `--not-blocking` and `--only`) are refused with `--dir` and `--round` as a usage error. It refuses (exit 1, every fault on stderr) when:

- the file is missing;
- `settle` refuses the round, or says anything but `due compile`;
- an item settled `fix` has no heading;
- a heading's number is a dropped item, an open item, or no item of the triage;
- a heading is neither `blocking:` nor `not blocking:`, or differs from the settled severity;
- a finding has two headings;
- a finding has no `Fix <id>:` line, a `Fix` of another id, two `Fix` lines, or an unnumbered `Fix:` line;
- its `Fix` text differs from the settled fix's text, both trimmed: the triage's `fix <id> (…): <text>`, or for an `amend new` id `<m>.<k>.<party>` that ballot's `fix:` line;
- no settled fix text exists in the triage or the votes;
- a finding has no `settled:` line, two of them, or one that differs from `settle`'s `how` (`agreed 1` is `agreed in round 1`).

On success it prints `findings-<n>.md: <b> blocking, <nb> not blocking`, exit 0. The first compiled list's counts are the hand-back's `blocking` and `other`. The step directory must sit in a run's `steps` directory, whose `protocol` file says 2; under protocol 1, `compiled` is refused as an unknown kind, as version 58 refuses one, and `check-worker` keeps its `--file --kind --counts` form.

**The round's record.** On success the command appends the round's records to the step's `log.md` as `note` lines, each once: a note whose text is already in the log is not written again. Their forms are in [Timeline](#timeline): a `findings <n>:` note for the items, dropped ones included; a `panel <n>:` note for a panel round's items, numbered by the check's finding; and `findings <n>: none <reviewers>` for a clean review.

**When the step is agreed.** With nothing blocking in the compiled list and the pipeline green on the heads the review read, the step goes to its small-findings round and then agreement. A panel round's list is the exception: every item kept there gets its one last fix before agreement, whatever its severity. Anything blocking starts a fix round on this list. `implement_epic::handback::compiled::next` codes this rule.

**Posting.** The owner posts the compiled list on the step's first PR as a round file with `round-post`. The first comment of its name in its form counts, so a later session's landing gate reads it. The check and the record are local; posting goes through the forge interface, so nothing differs between GitHub and GitLab.

## Checks of fixes

Under protocol 2 (#9188), each round of fixes is checked by the reviewers that raised its findings, each in its own session of the step ([Reviewer calls: one session per step](#reviewer-calls-one-session-per-step)), not by one new checker agent. A reviewer that argued for a fix judges whether the fix does what was settled, and remembers what it conceded. A checker reads what changed since the findings were written, not the whole PR again. Under protocol 1 the owner still starts one checker agent per round, and `check-worker` refuses `--kind checked`.

**Before the check.** The owner fixes round `n`'s findings, writes and checks `answers-<n>.md`, pushes, and waits for the pipeline at the new heads. Then it reserves the check's round `m` with `round-review`, which prints `review <r> of 3` and `round <m>`, or `capped 3: …` with exit 3. A check round counts toward the step's 3 review rounds.

**`checks plan --dir <step dir> --round <n> <reviewers…>`** takes the reviewers that ran the first review, in the panel's order (`codex`, `cursor`, `opus`, `fable`), and prints one line `<reviewer> <numbers, comma-separated>` for each reviewer that checks any of `findings-<n>.md`'s findings. A finding goes to each given reviewer that raised it, and one raised by none of them (a failed job, a conflict, a raiser not among them) to the first given. A finding's raisers are, in order: the `raised by: <reviewers>` line under its heading (a merged check's file); else its triage item's `raised:` ids in `triage-<n>.md` (`<reviewer>-<i>`); for a panel item raised `check-<i>`, the raisers of finding `i` in the latest `findings-<x>.md` with `x` < `n` that has it, followed the same way; else none. It refuses (exit 1): a missing `findings-<n>.md`; one marked `after: <k>`, since the check after agreement gets no second round ([After agreement](#after-agreement-one-check-and-red-rounds)); one with no finding to check; a reviewer named twice or not in lowercase letters.

**The check call.** For each planned reviewer, all at once in the background, each with a fresh clone and the brief for `<step> check <reviewer>`:

```text
larch implement-epic review-cli --run <dir> --step <step> --cli <reviewer> --role check
  --brief <file> --clone <clone> --round <m> --attempt <a> --prs <PRs>
  --findings <step dir>/findings-<n>.md --answers <step dir>/answers-<n>.md
  --before <the heads the findings were written against> --only <its numbers> --post <first PR>
```

It resumes the reviewer's session and stages `findings.md` (only `--only`'s findings), `answers.md` (only their answers), `fix-<i>.patch` (each open PR's change from its `--before` head to its staged head) and `highest`, as [Reviewer calls: staging a step](#reviewer-calls-staging-a-step) says. The answer is checked by the check's grammar ([Reviewer calls: the answer](#reviewer-calls-the-answer)) and written as `findings-<m>-<reviewer>.md`, full heads, counts line dropped. Each fault is `failed <why>`, exit 2, for the retry.

**`check-worker --kind checked --file <findings-<m>-<cli>.md> --findings <findings-<n>.md> --blocking <b> --not-blocking <nb> [--only <numbers>]`** checks a file already written by the same grammar, its counts given apart. It reads the step's other findings and triage files beside `--findings` for the highest number, this round's own checkers' files and its merged `findings-<m>.md` left out. It prints `<file>: <b> blocking, <nb> not blocking`, exit 0, or every fault on its own line, exit 1. The run is the one `--findings`'s directory sits in; under protocol 1 the kind is refused as version 58 refuses an unknown one, and `--blocking`, `--not-blocking` and `--only` are refused with any other kind.

**A substitute.** A reviewer whose check fails after its retry has its findings checked by **`checks substitute <failed>[,<failed substitute>…] <reviewers…>`**: the next reviewer of the panel after the failed one, in the panel's order, wrapping to the first, that is not in the failed list. It runs once its own call has ended, in its own session: `review-cli … --cli <substitute> --role check … --only <the failed one's numbers> --for <failed>`, which writes the failed reviewer's file with a `checked by: <substitute>` line. A new finding it raises is its own. With no reviewer left, `substitute` prints `no reviewer left: <failed> failed` and exits 1. A failed reviewer not among the reviewers, or a reviewer named twice or not in lowercase letters, is refused.

**`checks merge --dir <step dir> --round <n> --into <m> <reviewers…>`** writes `findings-<m>.md` from each planned reviewer's `findings-<m>-<reviewer>.md`:

- the heads they share;
- `settled: <numbers or none>`: the findings every checker of it settles;
- `later: <numbers or none>`: those some checker leaves for later and none holds open;
- each finding any checker holds open, under its number, with a blocking checker's text where they differ, else the first's;
- each new finding, renumbered past the step's highest before round `m`, in the reviewers' order, then each file's order;
- under every heading, `raised by: <reviewers>`: the open finding's checkers, or the new finding's reviewer (its file's `checked by:` reviewer for a substitute), which the next plan reads.

It prints `wrote findings-<m>.md`, or `kept findings-<m>.md` when the file is there with the same text, then `blocking: <b>   not blocking: <nb>`. It refuses (exit 1, nothing written): a planned reviewer's file missing; files of different heads; a file checking a finding `checks plan` didn't give it; a given finding with no disposition or two; a `findings-<m>.md` there with other text; a `findings-<n>.md` marked `after: <k>` (as `checks plan`); no finding to check; a reviewer named twice or not in lowercase letters; a round that is no whole number; a protocol-1 run. On success it appends the round's `checked <m>: …` note ([Timeline](#timeline)) to the step's `log.md` once, each finding checked with its answer's word from `answers-<n>.md`.

**The log and post.** The owner logs phase `review` with text `<m> ran <checkers> failed <checkers or ->`, a substitute named as `cursor for codex`, and posts `findings-<m>.md` with `round-post`. Its open and new findings are the next fix round's.

**No check at all.** Outside the check after agreement ([After agreement](#after-agreement-one-check-and-red-rounds)), when every planned checker and every substitute fails, the round stays unchecked and nothing lands: `merge` refuses, so no `findings-<m>.md` is written, and the owner hands back `escalate` with `stuck no-reviewer <why>`. The step is then not agreed, so the landing gate blocks it. A fresh owner runs that check at the same heads, from the files posted on the PR.

**Both forges.** `plan`, `substitute` and `merge` read only the step directory. Staging reads the fix patches from the clone with git; posting goes through the forge interface. Nothing differs between GitHub and GitLab.

## Caps and the end path

Under protocol 2 (#9189), a step's review ends inside the step, always. A cap per finding alone would let a step go on as long as each check finds something new in the last round's fixes, each round a full panel, so the step has a cap too. A disputed finding never goes to a person: the panel that read the code decides it, and what its last fix leaves short the owner decides alone, on the PR and in a count. Under protocol 1 the per-finding cap still escalates `disputed <file> <numbers>` to a person step, there is no step cap, and `round-review`, `round-count` and `decide` are not called.

1. **Per finding: 2 check rounds.** A finding's count is the check rounds it has been open in: each review round `m` whose `findings-<m>.md` is a check's and holds the finding under its number, not as a new finding (`(new)`). A new finding starts at none. A red pipeline's round, a conflict's and the check after agreement count for no finding. `implement_epic::caps::check_rounds` codes the count.
2. **Per step: 3 review rounds**, a fixed limit, counted from the step's files after a fetch from its PRs, so an earlier owner's posted rounds count ([Round files on a PR](#round-files-on-a-pr)): its first review and each check, one each. A compiled list, a red pipeline's round, a conflict's, a panel round and the one check after agreement are none. The owner calls `round-review` before a first review and before each check; every other round is reserved with `round`, which counts nothing.
3. **Past the step cap.** After review round 3, or when `round-review` exits 3, nothing is checked again: every finding still open, a new one from the last check among them, takes the end path at once, as if past its 2 rounds. A fix past the cap has no check: it is answered, pushed and green, and a comment on the step's first PR says what it changed. A red pipeline's fix before agreement past the cap is the same: its green pipeline is its gate.
4. **The panel round.** A blocking finding still open after its 2 check rounds, or past the step cap, goes once to the panel and counts in the hand-back's `capped`. The owner reserves round `p` with `round` and writes `triage-<p>.md`: each such finding a `contested` item by its own number, `raised: check-<number>`, the checker's fix as `<number>a`, the owner's answers and the checker's reasons in `why:`, and the `reviewers:` line naming the reviewers that ran. Then the discussion with every reviewer that ran and the owner, and the compiled list, as in any round. `settle` refuses a panel item raising a finding that does not block, a finding with check rounds left while the step has a review round left, and a finding that went to a panel before.
5. **The panel's word is final.** A dropped finding is done. A kept one gets one last fix, whatever its size and severity, answered `fixed` (never `later`). `check-worker --kind answers` refuses a `later` answer to a panel round's list (a round with a triage and no reviewer's findings), and `brief --role fixer` a `later` decision on one. That fix is outside the per-finding cap; the checker checks it while the step has a review round left.
6. **Decided alone.** If the checker still holds that last fix short, or no check is left and the owner finds it short itself, the owner decides that finding alone and counts it in the hand-back's `decided_alone`. A decision covers its own finding alone: every other blocking finding, and the pipeline, still meet the normal conditions for landing.
7. **Non-blocking findings past a cap.** A finding that doesn't block, past its 2 rounds or the step cap, or whose fix takes more than a few lines, becomes a `found` line and is no longer open. It is never a panel item.
8. **Small findings before agreement.** Before handing back agreed: when an open non-blocking finding's fix, as its findings file gives it, is a few lines in files the PR changes (or a doc line the repo's rules tie to one of those files), it has had fewer than 2 rounds, and the step has a review round left, the owner runs one fix round on that file: it fixes those and answers the larger ones `later`. With no commit, the pipeline already green stands. The round counts toward the step cap. One still open after its second round is a `found` line. After its check the agreement rule holds again.
9. **Heads.** When a repair moves a head during a discussion or a check (a red pipeline, a conflict), the repair takes its own round. Votes and checks made on the old heads stand for the items the repair didn't touch; the items it touched are checked again at the new heads.
10. **No review item leaves the step.** An owner's escalations are only `question`, `infra` and `stuck <why>`; `record` refuses `disputed` ([The owner's hand-back](#the-owners-hand-back)). The hand-back's `capped` counts the findings that went to the panel, and `decided_alone` the decisions; each is a bare number, `0` for none.

**`decide --dir <step dir> --round <q> --finding <number> --why <text> [--pr <first PR>]`** records a decision alone. `q` is the round of the check that holds the last fix short, the panel's own list's round with no check left, or the round `m` of the check after agreement ([After agreement](#after-agreement-one-check-and-red-rounds)), whose last fix has no check. It refuses (exit 1, nothing written or posted) a protocol-1 run, a `why` that is empty or more than one line, a `findings-<q>.md` that is missing or lacks the finding, and a finding `decided-<q>.md` already decides with other words. When `q` is the check after agreement (an `after-<q>.md` naming a round, or a `findings-<q>.md` marked `after:`), it needs no panel and refuses only a finding that does not block, which is a `found` line; the finding may be one the check holds open or raises. Otherwise it refuses a finding that no panel round up to `q` kept (a `triage-<p>.md` with item `<number>` raised by `check-<number>` alone, whose `findings-<p>.md` holds it), and a `q` that is neither such a panel round `p` nor a check round after it whose `findings-<q>.md` holds the finding open, not as `(new)` (so a red pipeline's round, a conflict's and any other list are refused). With nothing refused, under the round lock, it adds the heading `## <number>. <why>` to `decided-<q>.md`, logs phase `decided` with `<q> <number> <why>`, posts the file as a round file on the step's first PR, and comments there `Step <step>: finding <number> of round <q> was decided by the step's owner alone, after the panel's last fix: <why>` (for the check after agreement, `after the last fix after the check after agreement: <why>`). The first PR is the state's; while the state lists none, `--pr` names it, and a `--pr` other than the state's first is refused. It prints `wrote` or `kept decided-<q>.md`, `logged decided <text>` or `logged already`, `posted <pr> decided-<q>.md` or `there <pr> decided-<q>.md`, `commented <pr>` or `commented <pr> there already`, then `decided <q> <number>`. Each part is done once, so a run again after a forge failure finishes the rest, and with the same finding and words changes nothing.

**Both forges.** The posts and the comment go through the forge interface: a PR comment on GitHub, an MR note on GitLab. Nothing else differs.

## After agreement: one check, and red rounds

Under protocol 2 (#9190), a fix made after a step is agreed, for a red pipeline or a conflict at landing, is code no one has read, and it is what lands. It gets exactly one check, outside the step's review rounds, unless it is an equivalent rebase. Under protocol 1 a red or conflict after agreement still takes an ordinary fixer and checker round, and the landing's findings keep version 58's text (`## <i>. blocking: CI failed after agreement`, `## 1. blocking: <pr> conflicts at landing`); the `checks after`, `exhausted` and `red` verbs refuse a protocol-1 run.

- **Red rounds.** A red pipeline before the first review, or between a fix and its check, is a round of its own, `n` reserved with `round`. **`checks red --dir <step dir> --round <n> --ci <ci-wait output file>`** writes `findings-<n>.md` from the CI wait's `failed <job> <name> <reason> <url>` lines, one finding per failed job, numbered from 1:

  ```text
  ## <i>. blocking: the job <name> failed
  <the job's log URL>
  ```

  It prints `wrote findings-<n>.md` (or `kept` when the file is there with that text), then `blocking: <k>   not blocking: 0`. A status with no URL gets `-`. When every failed job failed for the infrastructure with its retries spent (the CI wait's `infra <url>` line), it writes nothing and prints `infra <the pipeline's URL>`: the owner escalates it. It refuses (exit 1) output that is no red, a `failed` line of another form, a red with no failed job, and a `findings-<n>.md` there with other text. The owner answers in `answers-<n>.md`: a job that failed for the code `fixed in <sha>`; in a mixed red, a job whose log shows it failed for the infrastructure `disputed`, quoting the log's line. The CI wait retries no job of a red with a failure of the code's in it, so those jobs stay as they failed. Both files are posted, and the review or check after it takes the next round. Past the step's review rounds, its green pipeline is all it needs until agreement.
- **A disputed job is judged from its log.** A checker of a red round settles a `disputed` job when the quoted log line shows a failure of the infrastructure's, and holds it open otherwise. A job held open is headed `… failed (open after round <r>)`, no longer the job form, so it cannot be disputed again. The answers check accepts `disputed` on a heading of the job form exactly with no `settled:` line, and needs no decision for it ([Answers and decisions](#answers-and-decisions)).
- **One check after agreement.** A red's or a conflict's fix after agreement gets one check, whether or not the step has review rounds left, and it counts as none of them. For a conflict, the owner first runs `checks same` on each PR the round moved; when every one is `same`, there is no check, and the round's findings are answered `fixed`.
- **`checks same --clone <clone> --target <target commit> --before <agreed head> --head <new head>`**, `<target commit>` the commit `merge-target` merged (its `target:` line) or any revision of it, prints `same <before> <head>` or `changed <before> <head>`, both full SHAs, exit 0. It fails (exit 1) on a commit or target the clone hasn't. Each head is diffed against its merge base with the target, with no user or system Git configuration:
  - first, a binary file in either diff is `changed`. Its content is not in the diff: the index lines the next comparison drops are the only record of it;
  - otherwise, with 3 context lines, index lines dropped and each hunk header's line numbers dropped (its function name kept): equal is `same`. So a resolution that moved the change's lines, or left other lines around them, is not a rebase;
  - otherwise, with no context, and index, similarity, hunk-header and `\ No newline` lines dropped, it compares the change as the landing gate reads it (paths, modes, added and removed lines). If these differ, `changed`: an edit the target also made drops out of the head's change;
  - otherwise a replay: a throwaway `git clone --shared --no-checkout` of the clone (the owner's clone untouched), the agreed head checked out detached, the new head's merge base with the target merged in with `--no-ff`, hooks, rerere and signing off. Clean, and its tree equal to the new head's tree: `same`. A conflict in the replay goes to `rows --clone <the throwaway clone> <conflicted .md paths>`, with no `--run`, so nothing is logged (#9195). When `rows` ends `clean`, the replay commits with `git commit --no-edit` and is judged as a clean replay. When `rows` ends `conflicts …`, or no conflicted path ends in `.md`, it is `changed`. So a round `rows` resolved, which the replay reproduces with the same row merge, needs no check.
- **`checks after --dir <step dir> --round <n> --into <m> <reviewers in order>`.** Otherwise the owner reserves `m` with `round` (not `round-review`, which would count it toward the cap) and runs `checks after`. It writes `after-<m>.md` holding `after: <n>` and prints `<the first reviewer> <every finding number of findings-<n>.md, comma-separated>`. Run again with the same text, it prints the same. The owner posts `after-<m>.md` before the check runs, so the round is never counted as a review round however it ends. The first reviewer checks in its resumed session, the fix patch alone: `review-cli --run <dir> --step <step> --cli <the first reviewer> --role check --brief <file> --clone <clone> --round <m> --attempt <a> --prs <PRs> --findings <step dir>/findings-<n>.md --answers <step dir>/answers-<n>.md --before <the agreed heads> --only <numbers> --post <first PR>`, with a substitute by `checks substitute` when it fails. Then `checks merge --dir <step dir> --round <n> --into <m> <that reviewer>` writes `after: <n>` after the heads line of `findings-<m>.md`, and refuses an `after-<m>.md` that marks another round. The owner logs its `review` line and posts the file.
- **What `after` refuses** (exit 1, saying why): `findings-<n>.md` missing, or a check's (a `settled:` and `later:` line before its first heading: a check's findings get no second round); a `triage-<n>.md` or a reviewer's `findings-<n>-<reviewer>.md` there (a review's round); a round with no finding; any finding heading other than `## <i>. blocking: a conflict with …` or `## <i>. blocking: the job …`; `m` not past `n`; an `after-<m>.md` there with other text; a reviewer named twice or not in lowercase letters; a protocol-1 run.
- **The outcome.** There is no second round, and the step's earlier findings stay closed. A blocking finding the check holds open or raises gets one last fix with no check (`answers-<m>.md`, pushed, green, and a comment on the PR saying what it changed). What the owner finds short of that fix it decides alone (`decide`, `decided-<m>.md`). A finding that doesn't block is a `found` line.
- **`checks exhausted --dir <step dir> --round <n> --into <m>`.** When no reviewer's call of that check succeeds (each retry and every substitute failed), it writes `exhausted-<m>.md` holding `exhausted: <n>` and prints its path. It refuses with no `after-<m>.md` naming `n`, with a `findings-<m>.md` or a reviewer's `findings-<m>-<reviewer>.md` there (the check ran: merge it), or with an `exhausted-<m>.md` holding other text. The owner posts it, and a PR comment says the fix went unread. The pipeline is the gate, and there is no escalation. An `after-<m>.md` with neither a merged check nor this record is a check begun and not ended, and blocks the landing.
- **What the gate reads** ([The reviewed gate](#the-reviewed-gate)): `after-<m>.md`, `exhausted-<m>.md`, the `after:` mark, and the job form. The landing gate accepts a red job's blocking finding answered `disputed` only where its heading is that job form exactly and it has no `settled:` line of its own.
- **Both forges.** `red`, `after`, `exhausted` and `merge` read only the step directory and the CI wait's output, whose `failed` lines have one form on both forges. `same` works in the local clone. Posting and PR comments go through the forge interface.

## Conflict and red rounds after agreement

Under protocol 2 (#9195), a landing that ends `conflict` or `red` after the panel agreed gets a round of its own, run by the step's owner. It is outside the step's 3 review rounds and counts toward no finding's 2 check rounds. Under protocol 1, `land-record` writes version 58's findings (`## 1. blocking: <PR> conflicts at landing`, "merge the default branch in") and its `fix-round` marker, and the owner and its fixer work as version 58's do.

- **When a round starts.** The owner's own landing ends `conflict <PR> <why>` or `red <PR> <status> <URL>`: the owner reserves round `n` with `round` and starts it. The session agent's landing ends that way: `land-record` takes the step back to `review`, reserves `n` the same way, writes `findings-<n>.md` and the `fix-round` marker, and the session agent starts an owner with `why=conflict` or `why=red`. `n` is one past every round file and reservation of the step and is never reused, so no earlier round's file is overwritten.
- **The findings.** Both open with the record line `heads: <agreed heads, comma-separated, in PR order>`. A conflict's one finding is `## 1. blocking: a conflict with <target branch>`, then the landing's why, then `Fix: merge <target branch> into <source branch>; never a rebase or a force-push.`. A red has one finding for each `failed` line the landing printed before its `head` lines: `## <i>. blocking: the job <name> failed`, `<name>` the job's name (not the forge's id), then that line with its log URL. A red with no `failed` line (the merge queue's red, or the CI limit's timeout) has the one finding `## 1. blocking: the job pipeline failed`, then the landing's `red` line, so `checks after` takes it and the owner may dispute it.
- **`larch implement-epic merge-target --run <dir> --step <step> --round <n> --pr <PR> --clone <path>`.** It reads the PR's target branch, and the target project's clone URL, from the forge: the base repository on GitHub, the target project on GitLab, even for a fork PR. It refuses (exit 1) a clone not on the PR's source branch at the PR's current head, with uncommitted changes, or on the target branch; a PR the step doesn't list; and a round neither reserved by `round` nor written by `land-record` as a conflict round. An owner's own landing, and its CI wait, write no table, so while the state lists none of the step's PRs, a PR the round's reservation lists (`round --prs`), or whose landing the step's log ends in a conflict (`landing: ends conflict <PR>: <why>`), is the step's. The record's `heads:` for a round `land-record` wrote are the state's, which the session's landing used; for a round `round` reserved, the step's last logged `agreed` line's, the heads the owner gave `land`. Either falls back to the other, and with neither (a conflict before agreement, from the owner's `ci-wait`) to the PRs' current heads. In the clone it fetches `refs/heads/<target>` from that URL through the remote `larch-target` (added, or pointed at the URL), then runs `git merge --no-ff` of the commit fetched. It never rebases and never force-pushes, so every reviewed commit stays an ancestor of the new head.
  - git merged with no conflict: `resolver git`, then `clean <new head>`.
  - git left conflicts: `rows --clone <path> --run <dir> --step <step>` on every conflicted path whose name ends in `.md`, so `rows` logs its `rows:` note. When it ends `clean`, `git commit --no-edit`, then `resolver rows` and `clean <new head>`.
  - anything left (`rows` ended `conflicts …`, or no `.md` path to try): `conflicts <path>,<path>...`, the paths still unmerged, exit 0, with the merge left in progress for the owner.

  In every case it writes `findings-<n>.md` with the record lines `heads:`, `target: <target project> <target branch> <40-hex target commit merged>` and `paths: <conflicted paths, or ->`, then the conflict finding. The why is `findings-<n>.md`'s when `land-record` wrote it, else the step's last `landing: ends conflict <PR>: <why>` note, else `<PR> conflicts with <target branch> at landing`. It logs the note `conflict <n> <PR>: merged <target commit>, <clean|conflicts> <paths or ->`. On the `paths:` line and in the note, paths are %-encoded as a `rows:` note's are, a comma written `%2C`, and comma-separated.
- **The owner's part.** It resolves what is left in its own clone. Past the fixer limit, it runs `git merge --abort` and its fixer runs `merge-target` again. It pushes the merge commit to the PR's source branch, in the PR's source project, logs `pushed <merge commit>: <what>`, and writes `answers-<n>.md`: `## 1. fixed in <40-hex merge commit>: resolved by <git|rows|owner|fixer>; <what was kept from each side>` (for `rows`, both sides' rows). For a red, it fixes the jobs that failed for the code, answers `disputed`, quoting the log line, for a job that failed for the infrastructure, and escalates `infra <pipeline URL>` when every failed job failed for the infrastructure after the retries (no round). The findings and answers are posted on the PR as round files.
- **The one check after agreement.** `checks same --target <the target commit merged>` runs first for each PR the round moved; when each is `same`, no check runs and the answers stand. Otherwise the owner reserves `m` and runs `checks after`, and the check's `after-<m>.md` and merged `findings-<m>.md` record the new heads (`checks exhausted`'s `exhausted-<m>.md` when every call fails), as [After agreement](#after-agreement-one-check-and-red-rounds) says. Then CI at the new head, and a new landing with the new heads.
- **Who counts a red.** The owner's hand-back `red_after` counts only the `red` last lines of landings the owner ran itself; never the red its start line names, which `land-record` counted, and never a predecessor's. `land-record` adds 1 for a red of the session agent's landing and nothing for a conflict, and recording a hand-back adds its `red_after` to the state's, so each red is counted once.
- **The record.** The posted `findings-<n>.md` (`heads:`, `target:`, `paths:`), `answers-<n>.md` (the merge commit and the resolver), and the check's files (none when `checks same` said `same`, which a reader can run again from the two heads) are the round's record. Carrying an operator's lift across the round reads the check's files from the run's own step directory, not from the PR: when they are not there, the lift does not carry.
- **Both forges.** Only where the target is fetched from differs. The push goes to the PR's source project, which may be a fork. On GitHub the landing has already tried the non-rewriting update-branch call; on GitLab its merge of the target in met the conflict first.

## The scheduler under protocol 2

`next` is still a pure function of the run directory: the state and waiting tables, the `running` list, the `draining` marker, the saved `Parallel:` lines in `parallel.tsv` ([Pacing](#pacing-parallel-project-n)), and two per-step files, a step's `script.lock` and the `handback-recorded` marker. It calls no forge, so it behaves the same on GitHub and GitLab. Under protocol 1 it prints exactly what [section 7](#7-the-scheduler-next) says. Under protocol 2 (#9162):

- **When a list is free.** A `blocked_by` or `merge_after` item `x` is free once `x` is `merged` or `done`; `x:agreed` once `x` is `agreed`, `merged` or `done`. A list is free when every item is; `-` is free.
- **A skill step under way frees each project on its own.** A plain `blocked_by` item naming a skill step `k` that is `doing` is also free for step `s` when `s` has an issue, `k`'s `mr` lists at least one PR in that issue's project (everything before a reference's last `#` or `!`), and each of those PRs is `merged` in `k`'s `head`. A PR open, closed or not read yet, a step with no issue, and a step in a project where `k` has no PR wait for the whole skill step. This frees `blocked_by` only, for starting and landing; a `merge_after` naming a skill step waits for the whole step. So a PR stuck on its approval holds only its own project's steps.
- **Lines.** Steps a waiting row holds get no line. `land <step>`: agreed, with both `blocked_by` and `merge_after` free. `close <step>`: a `merged` step, or a skill step that is `doing` and not on the `running` list. An earlier session started that skill step and nothing holds it now: the session agent reads its PRs and closes the step once every PR it opened has merged; when its `handback.md` does not say `finished: yes`, it briefs a finish agent (`brief --role skill --number <n>`, one more than the highest brief there) and makes its Agent call. `start`, `review`, `chore`, `reformat` and `person` lines are as in protocol 1, with "ready" meaning a free `blocked_by`.
- **Who gets a slot.** When the `AGENTS` slots can't cover every ready issue or skill step, steps already under way get them first: each ready step in `review`, then each ready `doing` issue step (one an earlier session left), then `todo` steps. A `doing` skill step not on the `running` list gets `close` and takes no slot. Within each group the order is the table's. Lines still print in table order, so only who gets a slot changes. Chores, reformats and person steps take no slot, and `land` and `close` lines are unchanged. Protocol 1 gives slots in table order, as version 58 does.
- **Acts.** A `land`, `start`, `review`, `chore`, `reformat` or `person` line is an act, and so is a `close` line, except a `merged` step's whose note starts with `left:` and a space, or has `left:` and a space right after a `;` and a space: the session agent has said it waits for what that names. A skill step's `close` always counts.
- **Under way.** A step on the `running` list that no waiting row holds is under way when it is an issue or skill step `doing` or in `review` with no `handback-recorded` marker, or a reformat whose `script.lock` names a live process. `record` and `skill-record` write the marker; the next `brief --role owner` or `--role skill` of the step removes it. So a step whose hand-back is recorded with no successor yet, a step taken back into `review` with no owner started on it, a held step, and a chore (its command runs inside the session agent's own call) are not under way.

| Verdict, in this order | When |
|---|---|
| `done` | every step `done` or `dropped`, and the waiting list empty |
| `blocked` | every step `done` or `dropped`, and a row still open: the session reports the rows and ends, since the epic can't close while a row is open |
| `limit <n>` | the run has a limit and reached it (see [A limited run](#a-limited-run)) |
| `drain <n>` | the session drains; `n` counts the steps under way |
| `go` | the pass printed an act |
| `wait` | a step is under way |
| `blocked` | otherwise |

Every waiting row still prints its `waiting <kind> <ref> <holds> <since> <why>` line, whatever the verdict, and the `AGENTS` slot count (who gets the slots is in **Who gets a slot** above), chores and reformats taking no slot, and the refusal of a skill step in a run marked `Skill steps: none` are as in protocol 1.

`land` re-checks `blocked_by` the same way: a step whose `blocked_by` is not free prints the one line `blocked blocked_by <items not free, comma-separated, as written>`, takes no lock, and merges nothing. A blocker can move back between the scheduler's pass and the landing (a revert sets it back to `review`), and the landing is the last point before a merge. Its `merge_after` check frees `x:agreed` items as above.

### Pacing: `Parallel: <project> <n>`

Under protocol 2 (#9163), an epic's plan can cap how many of one project's steps are under way at once, for a project whose CI is small, whose PRs all touch the same files, or whose merges invalidate each other's reviews. A step under way that waits lends its place to what it waits for, so the cap never leaves a project's steps waiting on each other forever. Under protocol 1, `draft` and `next` ignore these lines.

**The line.** A line of the epic's body is a `Parallel:` line when, ignoring case, it opens with optional spaces or tabs, an optional list marker (`-`, `*` or `+`, then whitespace), an optional `**`, the word `parallel`, then `:`, `:**` or `**:`. A trailing carriage return is dropped first. The rest, trimmed, holds a project path and a number:

- Bold may pair across the label and the value (`**Parallel:** **acme/widgets 2**`), wrap the whole line (`**Parallel: acme/widgets 2**`), or wrap the value alone (`Parallel: **acme/widgets 2**`). A closing `**` may have one `.` just before or after it. A `**` that pairs with nothing makes the line malformed.
- After the bold is removed, one trailing `.` is dropped, unless one was already taken with the `**`. The rest must be exactly two words.
- The first word is the project path, optionally wrapped whole in backticks, matching `^[A-Za-z0-9][A-Za-z0-9._-]*(/[A-Za-z0-9._-]+)+$`. GitLab paths may have more than two parts (`acme/tools/widgets`). The second word is `n`, matching `^[1-9][0-9]*$`.

Lines that don't open with the label, such as `Parallel steps: one at a time` or `In parallel: acme/widgets 0`, are no `Parallel:` lines. No other `*` or backtick is stripped, so `Parallel: acme/widgets 1*2` and `Parallel: acme/widgets 2**` are malformed.

**Drafting.** `draft` reads the lines of the epic body it read. A malformed line is the fault `fault "<the line>" is no line Parallel: <project> <n>, a project's path and a number of its steps under way at once, 1 or more`, and a project given on two lines is `fault <project> given twice`. A well-formed line naming a project that no issue or reformat step of the draft is in (dropped steps don't count) is the warning `warning parallel: <project> is the project of no issue or reformat step of the draft, so its line caps nothing until a step has an issue there`, and the draft is still taken: another repo's part of an issue is drafted on the first repo's issue until its own issue is filed.

**The saved lines.** `next` never calls the forge. `start-run` and an accepted `draft` save the epic body's `Parallel:` lines into the run directory as `parallel.tsv`, one row per line in body order, no header: a well-formed line as `project<TAB>n`, and a malformed line, possible only in a body edited mid-run, as the line itself with its tabs turned to spaces, so `next` can name it. `next` reads a malformed line as no line, and a project given twice takes its smaller `n`. Each case prints one warning on stderr, `next: warning: <the fault's text>`, and stdout is unchanged. A run never stops on a plan line once its plan has been accepted.

**A step's project.** An issue or reformat step is in its issue's project (everything before the last `#`). Skill, chore and person steps, and a step with no issue, are in no project, and no cap applies to them.

**The cap.** For each capped project, `next` counts the project's steps that are `doing`, `review` or `agreed`, whether or not a waiting row holds them or they wait on another step. A `todo` step in a capped project starts only while that count is below `n`, or on a lent place. A step an earlier session left `doing` or `review` is started again whatever the count: it is already counted. Steps the cap holds wait in table order, and each start raises its project's count within the same pass. The `AGENTS` slot limit still applies on top.

**Lending.** A step in a capped project that is `doing`, `review` or `agreed` and waits (its `blocked_by` is not free, or it is `agreed` and its `merge_after` is not free) lends its place in each capped project to what it waits for. What it waits for is found by walking back from it, skipping steps that are `merged`, `done` or `dropped`:

- from the lender: its `blocked_by`, and its `merge_after` too when it is `agreed`;
- from a plain item `x`: `x`, then `x`'s `blocked_by` and `merge_after`;
- from `x:agreed`: when `x` is `agreed`, the walk stops at `x`, which uses the place until it lands; otherwise `x`, then `x`'s `blocked_by` only, since its agreement needs it started, not what it merges after.

A step the walk reaches in a capped project that is under way uses the lender's place there. A reached `todo` step may start on a place no step uses yet, past the cap, and every place lent to it in that project is then used for the rest of the pass. So a lender lends at most one step per project at a time.

**Example.** `Parallel: acme/widgets 1`, and four `acme/widgets` steps in table order: `a`; `b`, blocked by `a`, merging after `c`; `c`; and `u`. The first pass starts `a`, and `c` and `u` wait. Once `a` merged, `b` starts and the others wait. When `b` is `agreed` it waits for `c` to merge, so it lends its place: `c` starts on it, and `u` still waits. `c` lands, then `b`, and only then does `u` start.

A run whose epic has no `Parallel:` line schedules as it did before pacing.

## A limited run

`/implement-epic <epic> --limit <n>` starts at most `n` steps, counted from the run's start and across its sessions, finishes them, and ends (#9161). An operator who judges a change to the method on real work runs a few cheap child issues of an epic, then reads what each step cost. A later run without `--limit` goes on from the state the limited run left.

- **Protocol 2 only.** Under protocol 1, `loop-start` refuses it, `refused --limit needs protocol 2`, and so does `start-run`; `next`, `step`, `checkpoint` and `loop-end` behave as version 58's.
- **The argument.** `--limit <n>` may stand anywhere after the epic in the skill's arguments. `n` matches `[1-9][0-9]*`; anything else (`0`, `02`, `two`) is refused, `refused --limit is <value>: want a number of steps, 1 or more`. The loop driver passes it to `loop-start --limit <n>` on its first pass only, and only when the arguments name it.
- **Kept in the loop.** `loop-start --limit <n>` writes the loop directory's `limit` file, `<n>/<since>`, `<since>` this start's UTC time (`YYYYMMDDTHHMMSSZ`, the session id's start second), and its `first` file, this session's number: a new limited run starts here. A start without `--limit` keeps both while the loop goes on (the last verdict `next`, `broken` once, or `blocked` with answers recorded), and at a new loop removes `limit` and writes `first` anew. A start that fails puts both back as they were. `loop-start` prints `limit <n>/<since>` or `limit none`, and the brief's `{{limit}}` names it.
- **Kept in the run.** The session agent passes it on as `start-run --limit <n>/<since>`; any other form is refused, `refused --limit is <value>: want <n>/<since>`. `start-run` writes the run's `limit` file and `run.tsv`'s `limit`, and fills the run's `counted` list from the state block's limit line of the same `<since>`; a line of another `<since>` counts nothing, so a later limited run's count starts from none. It prints `limit <n> steps, <k> started`, tab-separated.
- **What counts.** `step start` counts a step started from `todo` once, before its agent's Agent call: an issue step, a reformat and a skill step alike, so the limit is a number of steps that make PRs. A chore and a person step count nothing. A step under way when the run began (`doing`, `review`, `agreed`, or named by a continuation) is finished and never counted, nor is one a successor owner or a later session takes up again. A counted step that ends blocked or dropped keeps its place, and one given up and started again counts once.
- **What `next` holds.** With `spare` the limit less the counted steps (and less any fresh step a scripted job already holds), a step is *fresh* when it is `todo`, no chore or person step, and not counted. `owed(s)` walks `s`'s `merge_after` and `blocked_by` (an `<step>:agreed` entry read as the step), skipping a step seen and one `done`, `dropped` or `merged`, through every step it reaches, chores too: each fresh step not yet reserved counts 1. First, each counted step not `done`, `dropped` or `merged` reserves its owed steps when they fit in `spare`, as they did when it started, so the room it needs to merge stays kept while it is unmerged. Then each uncounted step under way (`doing`, `review` or `agreed`), in table order, reserves its owed steps when they fit in what is left: a run resumed with `--limit <left>` has the earlier run's steps under way and uncounted. The counted steps come first, so no uncounted step takes their room. An uncounted step whose owed steps don't fit reserves none of them: each costs as a fresh step below, so the run never starts more than `n` steps, and the step is *stranded*, unable to merge within the limit. Then, in table order, a ready fresh step not reserved costs `1 + owed(s)`: with `spare` below that it is held, else it starts and its owed steps are reserved. A reserved step is paid for already when its turn comes. So no step starts that the limit would leave unable to merge. The `AGENTS` cap still applies below the limit.
- **The `limit <n>` verdict.** After the `done` and all-finished-but-waiting checks, `next` prints `limit <n>` when nothing is left of the limit or a step was held for want of room, every counted step is `done`, `dropped` or `merged`, no step is `doing`, `review` or `agreed` but a stranded one, the pass did nothing, no agent is under way, and no step is held back only by a drain (a counted step given up, a chore). It says so in a draining session too. A counted step held by a question is unfinished, even one given up, so the run is `blocked` first. A stranded step stays where it is, and a later run without `--limit` finishes it.
- **Starts and an early end.** In a limited run the session checkpoints once a pass's `step start`s and `step review`s are made, before their Agent calls. When that checkpoint begins a drain, exits 3 or 4 (the tripwire), or winds the session down `blocked`, the session gives each of those steps up (`step give-up`), a review owner's too, and makes no Agent call for it: their count stays, and the next session starts them at no further cost. A step given up keeps its state, PR and round, an issue step `doing` with no PR recorded too, since its owner may have opened one: the next session's owner goes on from there, `step start` from `doing` charges nothing, and a late owner's hand-back still records. A skill step whose agent was never given its Agent call goes back to `todo` instead: no late-owner path covers a skill agent, so the next session's `next` prints `start <step> skill`, and its `step start` counts nothing more, the step being counted already. `give-up` tells it by the step: `doing`, no PR recorded, and nothing in its directory from an agent of it (`called`, which every skill agent writes first, before it runs or resumes its skill; a `handback.md`, recorded or not; `skill-run`, `targets`, `stopped`, `reports/`, `reports.md` or `relayed.md`; or a `brief-skill-<n>.md` with `n` above 1, a finish agent's). So an agent that left nothing there never started its skill, and `todo` starts it once. A skill step whose agent ran stays `doing`, since the skill it started may still be running: the next session's `close <step>` briefs a finish agent, never a new first agent.
- **The state block's line.** Each checkpoint of a limited run, and `show`, write before the tables:

  ```text
  Limit: 2 steps from 20260102T030405Z; started: s4, s5
  (this run, `/implement-epic --limit`, starts at most that many steps: each it has started counts, a blocked or dropped one too, and none that was under way when it began)
  ```

  `started: -` when none. A run with no limit writes no such line.
- **The session's verdict.** The hand-back takes `limit`, with a continuation that says the run ended at its limit, checked as a `next`'s. A `limit` hand-back in a loop with no `limit` file is broken, `verdict limit, and the run has no limit`.
- **`loop-end` at `limit`.** It records the verdict, keeps the session's questions as every end but `done` does, lets go of the loop lock, and prints, tab-separated: `limit <n> <why>`; the resume line, never with `--limit`; then the per-step cost table (see [The per-step cost table](#the-per-step-cost-table)) over the sessions from the loop's `first` session on, showing the steps they charged and the run counted, or `Each step's cost: none, <why>`. The loop ends there, neither blocked nor tripped.
- **`--limit <left>` on another stop.** A `stop` or `ask` end of a limited run, and a second break in a row whose hand-back names its run on a `run:` line, end the resume line with a space and `--limit <left>`: `n` less the lines of the `counted` list of that session's own run of this limit, the run whose `run.tsv` names this epic, session and session id, the loop's `<n>/<since>` as `limit`, and `session <n>` as `agent`. With no such run, or none left, the line names no limit, and the operator gives one.
- **Both forges.** The count lives in the run, the loop directory and the epic's state block, the same on GitHub and GitLab; the table reads PR sizes through the forge layer.

## The waiting list under protocol 2

Under protocol 1, `waiting-add`, `waiting-check`, `waiting-settle`'s log line and `checkpoint` take, print and decide what [section 21](#21-waiting-list-and-questions) says. Under protocol 2 (#9166):

- **Kinds.** `approval` (a PR owing a person's approval), `author` (an agreed step whose PR its author merges, never the run), `decision` (an issue), `person` (a step), `question` (`q<n>`, the operator's).
- **`waiting-add`.** Every step named in `--holds` must be in the table, else `waiting-add refused: no step <step>` and nothing is written. `--kind author --reference <PR>` takes a PR reference with a whole number (`acme/widgets#12` on GitHub, `acme/widgets!12` on GitLab), else `waiting-add refused: an author's ref is its PR`, and holds at least one step. Each step a new or changed row holds goes on the run's `parked` list. A run's `waiting.tsv`, `adds`, `questions` or `parked` that is there but can't be read refuses the add, named, before any write. A new row prints `waiting <ref> added`; a ref already listed is kept, `waiting <ref> kept`, except:
  - an `approval` row added again gains each new step after the ones it holds, takes the new why and keeps `since`, and prints `waiting approval <PR> <all holds>`. A landing or an owner's hand-back that ends `review-required` adds the same way, so a step landed again and owed the approval again waits on the row once more;
  - an `author` add for a PR listed as `approval` turns that row into the author row the same way: kind `author`, its holds followed by the new ones, the new why, `since` kept. It prints `waiting author <PR> <all holds>`;
  - a question with `--reference q<n>`, whose row is listed with exactly the same holds and why, and whose add this run directory recorded (a line `q<n>` in the run's `adds` file, written before the row), is the retry of an add that failed after writing its row. It writes only the `ask` line, unless that line is already in the log after the last `answer:` line for `q<n>`, and prints `waiting question q<n> <holds>`. Any other listed `q<n>` is kept. `--reference -`, no reference, or a `q<n>` not listed takes the next `q<n>`: one more than any the run directory gave or settled, or the list holds. So a retry needs the ref the failed add gave, which `waiting-show` prints.
- **`waiting-check`** reads each row but questions from the forge, and prints `settled <kind> <ref> <merged|closed|approved> <holds>` for each settled row, `released <ref> <steps>` for each partial release, then `waitlist <rows> <refs>`, the refs comma-separated in list order or `-`. It prints no `land` lines: `next` prints them once the hold is gone. A run's `waiting.tsv`, `parked`, `adds` or `questions` that is there but can't be read refuses the check, named, before any write.
  - `approval`: merged or closed settles it. When it holds an `agreed` step whose `mr` lists the PR, and the PR is open and either mergeable, or only behind or conflicted with no approval still owed (`approval_owed`), it is `approved`: the landing brings the base in or resolves the conflict. `approved` releases only those agreed steps. A row that holds other steps too (a step that waits on this PR's merge) keeps them and stays listed, with a `released` line; otherwise it is settled. When the PR is settled `merged`, `merged` is first written into each skill step's `head` at the PR's place in its `mr`, so the scheduler frees that project's steps; a skill step whose `head` is `-` as a whole is left alone.
  - `author`: merged or closed settles it, nothing else, however mergeable the PR is. Once settled `merged`, the held steps are free and the next `land` finds the PR merged. A PR closed unmerged is replaced, in the same list write, by a question with the next `q<n>`, the same holds and the why `<PR> was closed unmerged by its author: drop <holds>, or what?`, recorded and logged as any question.
  - `decision`: settled `closed` when its issue is closed. `person`: settled `closed` when its step's issue is closed, and the step is closed.
- **`approval_owed(change)`** is a forge call. GitHub reads the PR's review decision: `APPROVED`, or none where no review is required, owes nothing; `REVIEW_REQUIRED` or `CHANGES_REQUESTED` owes a review. GitLab reads the merge request's approvals: `approvals_left` 0, or the paid approvals endpoint missing (GitLab Free), owes nothing, and the merge status alone decides. Any other read that fails leaves the row waiting.
- **`checkpoint`** prints the same `waitlist` line in place of a `waiting` line per row. The rows in full come from `next` and `waiting-show` alone.
- **`waiting-show --run <run>`** prints `waiting <kind> <ref> <holds> <since> <why>` for each row, in list order, and nothing else. It calls no forge and writes nothing. A missing list prints nothing; an unreadable one is an error (exit 1). It is a new command, so it works under either protocol.
- **Log lines**, under the first step the row holds that the run still has, else in the run's own log: a question's add `ask: <q> holds <holds>: <why>`; its settle `answer: <q> holds <holds>`, then `: <answer>` when an answer is given; a `decision` or `person` row's add `escalate: held for <ref>: <why>` under each step it holds, except a `person` row's own step.
- **An owner's question.** When an owner hands back `escalate question <text>` about the scope of the operator's order (what the epic's plan, or a rule the operator gave, covers) or about merge order or a merge window, the session agent adds a question row holding only the steps the answer affects, which may be fewer than the owner's step, or `-`. Any other question still becomes an issue for the issue's owner and a `decision` row holding the step. Which kind it is, is the session agent's judgment.

## Skill steps under protocol 2

A skill step runs another skill whose own agents do the work, one per target (#9205). Under protocol 1, `skill-record`, the hand-back's keys and the checkpoint behave as [section 12](#12-skill-steps-generalized-from-the-sources-release-propagation-step) says, an unknown key included. The `reports` verb is new and works under both. Protocol 2's brief is `references/v2/skill-step.md`, for the step's first agent and for a finish agent (`<step> skill 2` and later).

**Step files.** In the step directory:

- `reports/`: one file per report, `*.md`, written whole under another name and renamed. Its first line is `target: <name>`, `<name>` one token: a repository path, or the skill's own name for a target. The rest is the sub-agent's last message, as it came. A skill that lets its sub-agents write a file is given this directory. When a target has several files, the newest is its report.
- `reports/relayed/<target>.md`: a report recorded with `--relayed`. `reports/answered/<target>-<k>.md`: a report moved aside with `--answered`, `<k>` the first free number. In these names each `/` of a target is written `%2F`.
- `reports.md`: the reports, each under `## <target>` and a blank line, after a blank line. The helper is its one writer. A line of `##`, a space and a name opens a block only when the name is a target the step has seen, so a report's own headings stay in its block.
- `reports.tsv` and, under protocol 2, `handbacks.tsv`: the rows of the timeline's tables, without the `step` column.
- `waits.log`: each `waiting` line a `reports --wait` ended with.

**`reports --step-dir <dir> [--wait <targets> | --answered <target> | --relayed <target> --file <file>]`.** Lines are tab-separated. The exit status is 0 in every case except a refused call (exit 1): a missing directory, a malformed target, a file that cannot be read or written.

- **Gathering.** Each target's report goes into `reports.md` when it differs from the last report under that heading. Blank lines are ignored when comparing, so a report added by hand is not added twice. Each addition prints `gathered <target>` and adds a row to `reports.tsv`. A file whose first line is not `target: <name>` prints `skipped <file> <why>` and is left alone. With no flag, it gathers once and prints `reported`.
- **`--wait`** (targets comma-separated, or `none`) gathers every `AWAIT_POLL` seconds for at most `AWAIT_SECONDS`. It ends `reported` once each named target has a report in `reports/` (one not yet answered), or `waiting <targets still without one>` (space-separated), and its caller runs it again.
- **`--answered <target>`**, run before the agent answers a sub-agent that waits on it, gathers, then moves that target's report aside and prints `answered <target> <file or ->`. A later wait for that target takes only the sub-agent's next report.
- **`--relayed <target> --file <file>`** records a report that reached the top session after its parent ended. The loop driver sends it verbatim to the session agent, which writes it to `<dir>/relayed.md` and runs this. A file without a `target:` first line gets one; a file for another target is refused. It writes the report into `reports/relayed/` and prints `recorded <target>`, or writes nothing and prints `kept <target>` when that target already has a report waiting, or when the file (blank lines aside) matches a report in `reports.md` or `reports/answered/`. It gathers nothing itself.
- **A target that never reports.** The finish agent runs `reports --wait` until it prints `reported`. Once 48 `waiting` lines have named a target (about two hours), it writes `target: <name>` and `state: stopped: no report` to `<dir>/no-report.md`, records it with `--relayed`, and lists `<name>: no report` under the hand-back's `stopped`. The target then has its block in `reports.md`, and no later agent starts it again.

**Optional fields.** The hand-back may add `targets: <n>` and `follow-ups: <issue>=<kind>[,<issue>=<kind>...] | none`. A report may carry `fix: yes | no` and `follow-up: <issue> <kind>` lines anywhere after its first. `<kind>` is `[a-z][a-z0-9-]*`, the skill's own word for why it filed the issue; larch keeps no list of kinds. Each field is optional. In a hand-back an unknown key, or a malformed value of a known one, is refused; in a report a line of another form is part of its text.

**What `skill-record` reads.** It reads every PR of the hand-back's `merged` and `waiting` from the forge (`read_change`: GitHub's `merged` and `closed` flags; GitLab's `merged`, `opened`, `closed` and `locked`, where `locked`, a merge GitLab is still carrying out, reads as open on every protocol). It sets the step's `mr` to those PRs in hand-back order and its `head` to their states, each `merged`, `open` or `closed`, and prints `mr <PR> <state> <URL>` for each. A PR whose state can't be read gets `-` in `head`, is treated as open, and prints `mr <PR> - <why>`. Each PR `open` or `-` gets an approval row holding the step and the later steps in its project, as a waiting PR does. `next` is `wait` while any PR is `open` or `-`, and the step stays `doing`, so the scheduler frees each project as its PRs merge; it is `close` once every PR is merged or closed, and the step is `merged`. `stopped` and `finish` are unchanged.

**The timeline tables.** At each checkpoint the session's `timeline` comment gains, after the `### run` and `### <step>` logs, a `### skill steps` section with two fenced TSV tables, `handbacks.tsv` and `reports.tsv`, read by column name: one row per hand-back `skill-record` recorded in this session, and one per report gathered. Their columns, in order:

- `handbacks.tsv`: `step agent finished targets merged waiting stopped issues waiting_for follow_ups`;
- `reports.tsv`: `step target report fix follow_ups`.

`agent` is the agent's description (`<step> skill`, `<step> skill 2`, from the step's newest skill brief). `report` is `gathered`, `relayed` or `none` (a target that never reported). `follow_ups` is the `<issue>=<kind>` list. A field not given is `-`; a list given empty is `none`. Cells are one line, with no tab and no `|`. The tables are part of the comment and go through its size and continuation rules. A session with no such rows writes no section.

## Child issues and the epic's end

Under protocol 2 (#9167), `step`, `checkpoint`, `sync`, and `finish` change as below. Under protocol 1 they take, print, and decide what they did before, and `done` is an unknown operation.

- **`step --run <run> done <step> <why>`.** It moves a `todo` or `doing` step whose issue's Done-when holds with no PR to `done`. It is refused for a step with no issue (`close` is for those), a step with its own PR (it closes by `close` once that merges), and a blank or multi-line why. In order, it logs `note: done with no PR: <why>` in the step's log unless that text is there already, writes the state, sets the issue's status, posts `Step <step> is done with no PR or review of its own: its Done-when holds with no change to make. <why> (/implement-epic)` on the issue unless a comment with exactly that body is there, and closes the issue Done once every step sharing it is finished, else prints `kept <issue> <steps>`. A retry after a failure finds the step `done` and repeats nothing done already. No review is recorded: `mr`, `head`, and `review` stay `-`.
- **Status.** An issue is To do while its steps haven't begun, In progress once one has begun or has a PR, and closed once all are finished: Done when one of them is `done`, won't-do when all are `dropped`.
- **`reopen --run <run> --person <step>`.** It carries out the operator's answer to the checkpoint's question about an issue a person or a direct push closed while its step was unfinished. It is refused without `--person`, for a step with no issue, and for a `merged`, `done`, or `dropped` step. An open issue prints `open <issue>`. Otherwise it reopens the issue with `Reopened on the operator's word: step <step> of the epic is <state>; it was closed by <login or ->.`, sets the status its steps want, settles that question when it is on the waiting list, and prints `reopened <issue> <login or ->` and `status <issue> <status>`. A run's `waiting.tsv` or `parked` that is there but can't be read refuses it, named, before it posts the comment. `reopen` is a new command, so it works under either protocol.
- **A step's own close.** A PR's closing keyword closes the issue when the PR merges, which under protocol 2 can come before the session records the step `merged`. So the sync leaves a closed issue closed when its step is `merged`, or when a merged PR or MR closed it and that change is one of the step's PRs, or the step's owner or a landing of it is under way: the step is on the run's `running` list, or a live process holds the step's `landing.lock` or a project's landing lock naming the step. The closer names one of the step's PRs by its reference, its page (GitHub), or its global id (GitLab, `ChangeRequest::global_id`). Such an issue gets one line, `differs <step> <issue> closed by <PR or ->, step is <state>: left closed`, and no comment, status change, or question; `close` later closes the step without reopening it. Any other change's close of an unfinished step is reopened with today's comment, and a person's or a push's close of an unmerged step is still a question.
- **Who closed it.** `RunForge::closed_by` names a change as the closer only when it merged: GitHub lists an open PR with a closing keyword among an issue's closure references too, so its binding keeps only the references whose `merged` is true. It gives a person's or a push's close with the closer's login when the forge names one: the actor of GitHub's last `closed` event, the `user.username` of GitLab's last closing state event.
- **Counts.** The child line stays `children <count> <done> <in progress> <to do> <other> <no step's>`. `done` is a child closed as completed or open with a Done status; `in progress` and `to do` go by status; `other` is a child closed as won't-do or a duplicate, or with any other status; `no step's` counts every child, open or closed, that no step works. An `Issue` carries how it ended: on GitHub a closed issue's `state_reason` (`completed` or none is done, `not_planned` and `duplicate` are other) and an open issue's Done title prefix; on GitLab the status widget (Done is done, Won't do and Duplicate are other), else the lifecycle label, and a closed issue with no status or label is done.
- **The child limit.** `RunForge::add_child` refuses an epic at the forge's limit of children with `FailureKind::ChildLimit`, and an issue that already has another parent with `FailureKind::OtherParent`. GitHub allows 100 sub-issues and one parent per sub-issue: its binding gives another parent when the refusal's message, or one of its errors' messages, says a sub-issue may only have one parent, and otherwise reads the parent after a refused add and gives the child limit when its `sub_issues_summary.total` is 100 or more. GitLab gives neither. When the sync's add of any plan or found issue is refused either way (#9356), the sync posts `<what> and not a child: <why>. <issue>` on the epic under the marker line `<!-- implement-epic:unadopted:<issue> -->` unless a comment of the run's account carries it. `<what>` is `Filed during this run` for a found issue and `In the plan` for any other; `<why>` is `the epic is at the forge's limit of children` or `the issue already has another parent`. A found row refused for the limit also gets `adopt` `no: child limit`. The sync prints `differs <step> <issue> not adopted: child limit` (or `another parent`) and asks nothing. Each later sync prints `unadopted <issue> child limit` (or `another parent`) and tries no add: it skips every issue that a marker comment of the run's account names, reading the epic's comments only when some add is left to try. Deleting that comment lets the add be tried again. A failed read of the epic's comments, or a failed post of the mark, asks nothing either: the line ends `; not marked: <error>`, nothing is recorded, and the next sync tries the add and the mark again. GitHub's binding reads a list page too large for the response limit again in smaller pages (50, 25, 5, then 1 per page), since one page of 100 of an epic's comments can pass it. Any other refusal keeps `adopt` at `-` and asks as before, so the add is tried again. This holds under protocol 1 too, for protocol 1's `found` (after its found row is written; a child-limit refusal of an issue already a child prints nothing) and for `split`, which records the new issue on the step before the add, so a failed add leaves no unrecorded issue.
- **`finish`.** With anything open it prints, one per line, `open step <step> <state>` for each step neither `done` nor `dropped`, `open child <issue> <status>` for each open child, and `open waiting <kind> <ref> <holds>` for each waiting row, then exits 1 and closes nothing, whether or not the epic is closed already. With nothing open it prints `closed <epic>`, or `already-closed <epic>` for an epic closed already, then writes the summary in [protocol 2's form](#the-done-summary).
- **The continuation.** A checkpoint that reads the epic closed drops the continuation block and prints `continuation dropped`, with or without `--epic-closed`.

## The approvals-lift section

An issue can carry a section that says its PR may merge without the approval its project requires (#9201). The landing that acts on it is a later leaf; this section covers the text and whom it trusts.

- **The verb.** `lift-section --project <project>` reads the project's approval requirement on its default branch, with no PR (`ApprovalTarget::Branch`). For `none` it prints nothing. For `kept <why>` it prints one line with no marker: `Its PR needs a person's approval to merge: larch keeps this project's requirement (<why>).` For `lift <what>` it prints the section: the heading `## Merging without an approval`, the branch and what it owes, the forge's sentence (an admin merge on GitHub; on GitLab the settings are lifted, restored and read back), and the last line `<!-- larch:approvals-lift -->`. A failed read exits 1 with the reason on stderr and prints nothing. So does a GitLab lift left unrestored (`kept left lifted by an earlier run`): it is a passing state, not the project's policy, so stderr says to run `approvals restore` first, and the state file's local path never reaches the text.
- **The filing marker.** A section counts only when a line `<!-- larch:filed-by <skill> <run> <key> -->` follows the lift marker, `<skill>` being `issue`, `epic` or `implement-epic`. The marker says which filing wrote the section and grants nothing by itself.
- **Whom it trusts.** `lift_section_honoured(issue, pr_project)` reads the issue live. It answers `honoured` only when both markers hold and the issue's author and every account that ever edited its body are at `Maintain` or above in the **PR's** project, read through `access_level` and `issue_editors` (see [Forge reads](#forge-reads)). Such accounts could change the approval rules anyway, so the section gives no one a merge they could not make already. Any failed read is `not honoured`, and an edit history that was not read checked no editor. A Waiting row, a marker pasted by an account below `Maintain`, or a section in a comment grants nothing.
- **What `found` copies.** Under protocol 2, `found` reads `lift-section` for the project of each **new** issue it files. When the requirement is `lift` and some child of the epic in that project is honoured there, the new body is the given body, a blank line, the section, and `<!-- larch:filed-by implement-epic <epic> <step or -> -->`. Otherwise the body is filed as given; when the requirement is neither `none` nor `kept`, one stderr line says why: no child carries an honoured section, or a read failed. A comment never gets a section, since the landing reads only the description, and protocol 1's `found` files what it filed before.
- **`/issue` and `/epic`.** `--approvals-lift` is the operator's consent at filing, so a skill never sets it on its own. The skill saves `lift-section`'s output for the project it files in and hands it to its helper, which adds it after each new body: nothing for `none`, the note for `kept`, and for `lift` the section and `<!-- larch:filed-by issue|epic <run> <ordinal> -->`, the ordinal counting the batch's items from 1. `/issue` adds it in `issue create-one` and `issue create-batch`. `/epic` adds it in `epic persist-proposal` and `epic gitlab-create`, before the leaves are composed, so the recorded bodies, the approval question and in-flight recovery all carry it.

## What a run finds under protocol 2

Under protocol 2 (#9206), `found` takes, checks, prints and writes what follows. Under protocol 1 it takes, prints and decides what [section 14](#14-what-a-run-finds) says (`--bug-of` optional, `found.tsv` as `issue step bug_of`, a failed adoption a question row unless the forge refused it for the child limit or another parent, which [the child limit](#child-issues-and-the-epics-end) marks instead), and refuses the options below that protocol 1 lacks.

```text
found --run <run> --kind bug|work|person --step <found in | -> --project <project>
      --title <title> --body-file <file> --against <step | none>
      [--labels <a,b>] [--name <step>] [--blocked-by <list>] [--merge-after <list>]
      [--issue <number>] [--holds <list>]
```

- **Arguments.** `--against` is required: the merged step this is a bug of (a finding that step's own review left for later counts too), or `none` for a bug of no merged step, work the run left, a part of a split, or what was there before the run. A step it names must be a step of the table, and so must `--step` unless it is `-`. `--bug-of` is refused. `--labels` are a new issue's labels, with `bug` added once for `--kind bug`; a comment changes no label. `--blocked-by` and `--merge-after` are comma lists of steps, each may be `<step>:agreed`. `--name` names the new step; without it the name is `b<n>`, `w<n>` or `p<n>`, with `-2`, `-3` and so on after a clash. `--issue` comments on that issue of `--project`, which must be open and titled exactly `--title`; no title search is made. `--holds` names the steps a person step holds.
- **Checks before anything is filed.** Each refusal exits 1 and files nothing: a missing or malformed `--against`; a value with a tab, a `|` or a line break; a `--blocked-by` or `--merge-after` item that, `:agreed` removed, is no step; a new step the table would refuse (as every change is checked); and a `--name` that is already a step. The one exception is a retry: when that step's issue is in `--project`, open, and titled exactly `--title`, read from the forge, the comment goes on that issue alone, never on an older open issue with the same title. For `--kind person`, a run's `waiting.tsv`, `questions`, `adds` or `parked` that is there but can't be read refuses it too, named, before any write.
- **Filing.** Without `--issue` or a retry, an open issue of `--project` titled exactly `--title` gets the body as a comment; otherwise a new issue is filed with the labels.
- **The step.** When a step already works the issue, none is added. Otherwise the new step goes first in the table: kind `issue`, or `person` for `--kind person`, state `todo`, with the given `blocked_by` and `merge_after`. A person step goes on the waiting list holding `--holds`.
- **The found row.** The issue is listed once, as `issue found_in against filed adopt`: `found_in` is `--step`, `against` the step or `none`, `filed` the UTC date of the call (`YYYY-MM-DD`), and `adopt` `-`. A second call for the same issue adds no row.
- **Adoption.** `found` makes the issue a child of the epic. A refusal of kind `FailureKind::ChildLimit` is handled as child sync handles it (see [Child issues and the epic's end](#child-issues-and-the-epics-end)): `adopt` becomes `no: child limit` and the epic gets its one marked comment, so child sync never tries that issue again. Such a refusal of an issue already among the epic's children counts as adoption and marks nothing, since a forge may refuse to add a child twice. Any other failure, a timeout included, leaves `adopt` at `-` and asks nothing; child sync tries again at the next checkpoint. An adoption that succeeds resets an earlier `no: child limit` to `-`. `found` never sets `adopt` from a failure's text; only the kind `ChildLimit` sets it. Both fake forges can be scripted to refuse with any kind (`FakeRunForge::script_refusal`).
- **Output**, tab-separated and in order: `filed <issue> <URL>` or `commented <issue> <URL>` (the comment's anchor on the issue's page); `added <step>` or `already <step> <state>`; then `adopt <issue> no: child limit` or `differs <found in> <issue> not adopted: <why>` when adoption failed. The exit status is 0 once the issue is filed, even when adoption failed.

## Timeline

A step's `log.md` (and the run's own) is the only record of what happened inside a step once the run directory is gone, and an audit computes phase durations, review rounds, pipeline and lock waits, conflicts and context growth from it. This section is the one place its grammar is written down; `larch-core`'s `implement_epic::timeline` module is the one place it is coded. Every larch writer formats a fixed form with that module, `log` checks with it, and readers parse with it.

**Protocols.** Under protocol 1, `log` takes version 58's eleven phases (`start handback wait pipeline escalate agreed merged end note ask answer`) and any text, and larch's own writers keep version 58's wording. The rules below are protocol 2's.

**The line.** Every line is `- <YYYY-MM-DDTHH:MM:SSZ> <phase>: <text>`, UTC to the second, the text one line, not empty, tabs made spaces. `log --run <r> --step <s> --phase <p> --text <t>` writes it, and refuses (exit 1) a phase outside the list below, naming the phases, and a text that breaks its form, naming the form expected.

**The phases:** `start handback wait pipeline risk review triage discuss settled decided escalate agreed merged end note ask answer`.

**Phases whose text has a fixed form.** A PR is written as larch writes a PR reference for the forge (`acme/widgets#12` on GitHub, `acme/widgets!12` on GitLab); heads and commits are 40-hex SHAs; `<n>` and `<k>` are whole numbers.

| Phase | Text |
|---|---|
| `start` | the agent's description, `<step> <role>[ <n>]` (`s4 own 2`) |
| `wait` | `<PR> <head>`: a CI wait starting on that head, whoever waits |
| `pipeline` | the CI wait's first line as `ci-wait` prints it, then the head it ran on: `<verdict> <status> <url> <seconds or -> <head>`, the seconds `-` when the forge reports none, or `none - - - <head>` |
| `risk` | `<easy\|moderate\|hard\|risky> <reason>` |
| `review` | `<round> ran <clis> failed <clis or ->`, the CLIs comma-separated (`codex`, `cursor`, `opus`, `fable`), a stand-in written `<stand-in> for <cli>` (`opus for codex`) |
| `triage` | `<round> accepted <n> contested <n>` |
| `discuss` | `<round>-<k> parties <parties>`, the parties comma-separated |
| `settled` | the settle command's `settled` line: `settled accepted <a> agreed <g> majority <j> tie <t> dropped <d> open <o>` |
| `decided` | `<round> <finding number> <why>` |
| `agreed` | `<heads> rounds <n> blocking <n> other <n> capped <n> decided_alone <n>`, heads comma-separated in the step's PR order |
| `merged` | `<PR> <merge commit>` |
| `ask` | `<q> holds <steps or ->: <question>` |
| `answer` | `<q> holds <steps or ->`, then `; lifts <PR> at <head>` when the settle lifted a PR's approval, then `: <the operator's answer>` when one was recorded (a lift taken on a standing grant writes `by the operator's standing grant <g>: <words>` as that answer) |

`handback`, `escalate`, `end` and plain `note` text is free.

**Notes with a fixed form.** A `note` whose text starts with one of these prefixes must follow its form, so `note: pushed the fix` is refused while `note: looked at the CI config` is free.

| Note | Form | Written by |
|---|---|---|
| a push | `pushed <sha>: <what>` | the owner, at each commit it pushes |
| a check run | `ran <target>: <result>` | the owner, at each local check |
| a context reading | `context <go-on\|fixer\|hand-back> <tokens> <requests>: <description>` | `context` with a run and a step |
| a successor's reason | `own <n>: <reason>`, `<n>` the new owner's number, `<reason>` starting with `more`, `stale`, `stuck`, `answered`, `conflict`, `red`, `session` or `other` | `brief` when given a `--why` |
| a lock request | `landing: asks for the lock of <project> as <owner\|reformat\|driver>, asked <time>, process <pid>` | `land` |
| a lock wait | `landing: waits for the lock of <project>, held by <step> of <epic>[, behind the ticket of <step> of <epic>]`, and every 300 s `landing: still waits for the lock of <project>, held by <step> of <epic>[, behind the ticket of <step> of <epic>], after <n>s` | `land` |
| a lock taken | `landing: takes the lock of <project> as <waiter>, asked <time>, process <pid>, after <n>s` | `land` |
| a lock given up | `landing: gives up the lock of <project> as <waiter>, asked <time>, process <pid>, after <n>s: <stopped by HUP\|INT\|TERM or exit <status>>` | `land` |
| a lock taken over | `landing: takes over the lock of <project> from <step> of <epic>, whose process <pid> is gone` | `land` |
| a dead ticket passed over | `landing: passes over the ticket of <step> of <epic> for the lock of <project>, whose process <pid> is gone` | `land` |
| its own ticket gone | `landing: finds its ticket for the lock of <project> gone, and takes another` | `land` |
| a conflict | `landing: ends conflict <PR>: <why>` | `land` |
| a rows merge | `rows: clean; merged <paths or ->` or `rows: conflicts <paths>; merged <paths or ->` | `rows` |
| a conflict round's merge | `conflict <n> <PR>: merged <target commit>, <clean\|conflicts> <paths or ->`, paths %-encoded and comma-separated, a comma as `%2C` | `merge-target` |
| a review round's record | `findings <n>: <item> <reviewers> <fix\|drop> <severity> <how>[; …]`, or for a clean review `findings <n>: none <reviewers>` | `check-worker --kind compiled` |
| a panel round's record | `panel <n>: <i> <fix\|drop> <severity> <how>[; …]` | `check-worker --kind compiled` |
| a check round's record | `checked <m>: <k> <answer> <settled\|later\|open>; …; <k> new <reviewer> <severity>` | `checks merge`, through the writer `CheckedNote::of` |

**A round's records** carry who raised each finding and how it settled to the audit, since the step's files are gone after the run. In a `findings` note each item `settle` tallies has an entry, dropped ones included, in number order: `<reviewers>` are the reviewers of its `raised:` ids (`<reviewer>-<i>`), comma-separated, `-` with none. In `<severity>` and `<how>` a space is written `-`: `not-blocking`, `agreed-1`, and `-` for a dropped item's severity. A panel round's items raised `check-<i>` alone go in the `panel` note under the number `i` of the finding the check raised, so the audit can settle that finding by this record. A clean review's `findings <n>: none` note names the triage's reviewers, so the audit counts their zeros. A `checked` note has one entry per finding the check round checked, in number order: its answer's word in `answers-<n>.md` (`fixed`, `later`, `disputed`, or `-` with none) and where the merged `findings-<m>.md` leaves it; then one entry per new finding with its `raised by:` reviewer and its severity (`blocking` or `not-blocking`). The `settled:` and `later:` lists it reads are the merged file's own, before its first heading; a `settled:` line in a finding's text is never read as one. `/audit-implement-epic` reads a timeline holding these notes without fault.

In a `rows:` note each path is percent-encoded (`%` as `%25`, space `%20`, tab `%09`, `;` `%3B`, a path that is `-` alone `%2D`) and paths are space-separated, so a path with blanks keeps its bounds. `<time>` is UTC to the second and `<n>` whole seconds. The ask, take and give-up notes of one request share `<project>`, `<waiter>`, `<time>` and `<pid>`, so a reader pairs them, and a retry in the same second is another request because its process differs; a wait note belongs to the request it follows.

**Today's writers under protocol 2.** `land` writes its CI wait as `wait: <PR> <head>` (protocol 1: `CI on <PR> <head>`) and its wait for a project's lock as the lock-wait notes (protocol 1: `wait: landing lock held by <pid> <step> of <epic>` every 300 s), so a `wait` line always means CI and a reader can time a pipeline from it. Its `merged` line is `<PR> <merge commit>` under both. The other writers of these forms use the module as they arrive.

**The timeline comment.** Each checkpoint copies the run's log under `### run` and every step's log under `### <step>`, without filtering: a line not of the line's form (one written by hand) is copied as is, and a reader reports it as a fault. A heading of more than one word (no step name holds a space) opens a section of another kind, such as `### skill steps` with its fenced tables ([Skill steps under protocol 2](#skill-steps-under-protocol-2)); the timeline reader passes over its lines to the next heading, and the section's own reader, `SkillSteps::parse` in `implement_epic::reports`, reads it.

## Same change

A head that a forge update or a merge-in left after review lands without a new review only when it makes the reviewed change. Protocol 1 compares, per path, the added and removed lines as unordered sets. Protocol 2 compares a change's identity (#9147), built by `RunForge::change_identity` against the head's merge base with the target branch, a given commit, or a merged PR's recorded base commit.

- **What counts.** Each file's old and new paths (byte-exact), old and new modes, its new, deleted, and renamed flags, and its `+` and `-` lines in patch order. Hunk headers, context lines, and `\ No newline at end of file` do not count, so a rebase that only moved hunks is the same change, and two swapped lines are another.
- **Opaque files.** A file has no lines to compare when its patch is binary, empty (a mode change or rename alone, an empty file), marked too large, collapsed and not rebuildable, or not UTF-8, or, from a forge, holds U+FFFD (the forge may have decoded bytes lossily). It compares by its blob: the new path's at the head, or for a deleted file the old path's at the merge base. A blob the forge gives no id for is never the same as anything.
- **Collapsed files.** A patch the forge left out is rebuilt from raw content with `git diff --no-index --no-color --no-ext-diff --no-textconv -U3 --diff-algorithm=myers` and no user or system Git configuration.
- **GitLab.** `repository/compare` gives the files, with `a_mode` and `b_mode`; `compare_timeout: true` or no `diffs` array is an error. `too_large` files are opaque and `collapsed` ones are rebuilt. Blob ids and raw contents come from `repository/files`, and the merge base from `repository/merge_base`.
- **GitHub.** `compare/{from}...{head}` gives the files and the merge base; no `files` array is an error. Modes come from the trees at the merge base and the head, walked from the root; a truncated tree is an error. A comparison listing 300 files may be cut short and is an error. A file with no `patch` is rebuilt from raw content.
- **Stacked PRs.** `stack_change` also accepts a lower PR's head that took in a merged upper PR of the same step and was then rebased, when that head makes the change of the upper PR's reviewed head. An upper PR joins the chain when it targets the source project and branch of a PR already in it, and its reviewed head contains that PR's reviewed head. PRs are read fresh on every call, in their own projects.

## CI waits

`ci-wait` and the CI waits inside `land` poll every 30 s for up to 7200 s and retry each infrastructure-failed job at most twice. Protocol 1 judges every check run and status on the head SHA; on GitLab that is the newest pipeline whose SHA is the head. Protocol 2 judges the CI that gates the PR's head (#9146):

- **The gate.** The forge's `gating_ci` answers `Ours` (the head's CI, with its checks), `NotYet` (a gating pipeline that is another commit's, or whose it is cannot yet be told), or `Absent` (none at all).
  - GitLab reads the merge request's `head_pipeline`. A pipeline whose SHA is the head is the head's. A pipeline on `refs/merge-requests/<iid>/merge` is a merged-results pipeline: it is the head's only when its commit, read in the pipeline's project, has exactly two parents and the second is the head, since a head reset onto the target would also match the first. A commit that cannot be read or lists no parents is `NotYet`, and so is a pipeline with no SHA whose own read fails or gives none. Its checks are the pipeline's jobs, classified as in protocol 1, and the verdict line's seconds are the pipeline's `duration` (its jobs' running time, the queue left out), `-` when GitLab gives none.
  - GitHub is `Ours` with the head's check runs and statuses, or `Absent` with none; never `NotYet`. Its seconds stay the checks' wall time.
- **Waiting.** `Ours` is decided by protocol 1's rule and printed with its lines. `NotYet` waits; it never gives `none` and never starts a pipeline. `Absent` on GitHub follows protocol 1's `none` rule. `Absent` on GitLab, after 60 s, reads the head's CI configuration once: the project's `ci_config_path` (`.gitlab-ci.yml` when it names none) at the head, where another project's path (`@`), a URL (`://`) or Auto DevOps counts as configured. With no configuration the wait prints `none - - -`; with one it waits on.
- **Starting CI.** `ci-wait --start` (refused under protocol 1), and every landing under protocol 2, start CI once. On GitLab, when the gate is `Absent`, the head is configured, and 120 s have passed, the wait sends `POST /projects/:id/merge_requests/:iid/pipelines` once and adds `started <id> <url>` after the verdict lines. A 4xx other than 429 that carries GitLab's own message fails the wait at once, quoting it. Any other failure is said on stderr; at the next poll the merge request's pipelines are read first, and one at the head SHA or on its merged-results ref, created no earlier than 60 s before the first try, is taken as the one started. Without one the start is tried again; 5 failed tries in a row, or the limit with no pipeline found, fail the wait with GitLab's last error. A wait that started a pipeline and reaches its limit fails naming that pipeline. GitHub has no call that runs a PR's checks in general (`workflow_dispatch` needs a workflow that declares it, and a rerun needs an earlier run), so its `start_ci` answers `Unsupported`; the wait notes that once on stderr and goes on.
- **A conflict.** GitHub runs no `pull_request` CI at a head that conflicts with its target. A wait that reads the open PR's mergeability as `Conflict` on 2 polls in a row, with no gating checks at the head (`Absent`, `NotYet`, or `Ours` with no checks), ends at the second poll with the line `conflict <PR URL>` and the verdict `conflict` (#9269). A clean read starts the count again, and a conflict while gating checks exist waits on them. A landing whose CI wait ends this way ends `conflict <pr> the forge reports a conflict during the CI wait`, and an owner treats a `conflict` from `ci-wait` as a landing's: a round whose finding is the conflict. A wait that ends `conflict` gets no `pipeline` line in the timeline.
- **Patient reads.** A read that fails with anything but not-found, a bare 403 included, is asked again after the 30 s poll, cut to what is left of the limit, up to 5 tries in all, each failure said on stderr as `GET <what> failed, asked again in <n>s (<i> of 5): <error>`. The pauses count against the limit and toward the 60 s probe. The fifth failure, or one with no time left, fails the wait with the forge's error. Writes (`retry_job`, `start_ci`) are never sent again by this rule.
- **Full SHAs.** `--head` is 40 hexadecimal digits in either case, compared with the PR's head ignoring case. A shorter value that starts the PR's head fails with `<sha> is an abbreviated SHA, a prefix of <pr>'s head <head>: give the full SHA of the commit reviewed`, and any other value is refused. Protocol 1 still accepts a short SHA.

Exit codes are unchanged: 0 with the verdict lines, 1 with the reason on stderr.

## Post-merge under protocol 2

`post-merge --run <run> --project <project> --commit <sha>` waits for the default branch's CI on a merge commit (#9196). Under protocol 1 it takes, prints, and decides what §9.4 says: no retries, and `pipeline timeout - <commit>` with exit 0 at the limit. Under protocol 2:

- **Arguments and limits.** `--commit` is 40 hexadecimal digits, refused otherwise. The wait polls every 30 s for up to 3600 s. Every forge read follows the patient-read rule of the CI waits.
- **The pipeline.** GitLab lists `pipelines?sha=<commit>&ref=<default branch>`, skips any whose `source` is `merge_request_event`, and reads, newest first, the first whose `ref` is the default branch and whose `tag` is `false`. A tag named like the branch is never read or retried. After a retry the wait follows the retried pipeline by its id. GitHub reads the check runs of the commit's `push` workflow runs whose `head_branch` is the default branch, plus the commit's statuses. A run a tag push started is never read or retried, and statuses are never retried. No pipeline after 60 s gives `pipeline none - -`; on GitHub, when the branch requires a check, the wait goes on.
- **Retries.** A failed job not allowed to fail is retried only when every failed job of the pipeline qualifies, so one failure for the code's sake leaves the red as it is.
  - On GitLab the failure reason is `api_failure`, `get_sources_failure`, `runner_external_dependency_failure`, `runner_system_failure`, `scheduler_failure` or `unmet_prerequisites`, never `stuck_or_timeout_failure`. A `script_failure` whose trace shows a failed repository fetch counts as `get_sources_failure`. The trace must also show the job stopped before its script: it starts at least one section, every section is one a runner runs before the script (`prepare_executor`, `prepare_script`, `resolve_secrets`, `get_sources`, `clear_worktree`, `restore_cache`, `download_artifacts`) or on a failure (`cleanup_*`, `*_on_failure`), and its last line with text starts with `ERROR: Job failed`. An empty trace, a cut one, an unknown section, or a trace GitLab will not give (not found or forbidden) counts as a script that began. A trace read that fails otherwise is asked again. A bridge counts as a job: one still pending or running is waited for, and one on its manual button counts as manual. A failed bridge not allowed to fail is listed, never retried, and blocks the retry of the rest.
  - On GitHub the job failed in `Set up job`, was not acquired by a runner, or failed in a checkout step or in building a container action's image (a `Build <owner>/<action>@<ref>` step) before any step of its own. A runner-lost message does not qualify here, since the job may have published before the runner was lost, and a `timed_out` job never does.
  - Each job name is retried at most twice, counting the retries the forge already lists: GitLab's jobs with `include_retried=true` less one per name, GitHub's `run_attempt` less one. A session that asks again after exit 3 never retries a job a third time.
  - Each retry prints `retried <job id> <name> <failure reason> <new job id>` at once, ahead of everything else. A retry GitHub refuses because the job's workflow run is still running (403 `already running`) is said on stderr and asked again at the next poll, with no retry spent. Any other refusal is said on stderr; retrying stops and the verdict stands.
- **After a retry** the wait goes on until every retried job has finished. A pipeline still failed with no failed job after a retry, this call's or an earlier one the forge lists, is waited for.
- **Output** on a settled pipeline, exit 0:
  ```text
  pipeline <green|red|manual|none> <status> <url>
  failed <job id> <name> <failure reason> <job url>
  diagnosed <job id> <name> <what>
  tag <name>
  ```
  `failed` lines (red only) name each failed job or bridge not allowed to fail, with the forge's failure reason whether or not the job could be retried (GitHub's is the one the pull request rule gives), else its conclusion. `manual` means the pipeline stopped at a job waiting for its button, with no failure.
- **`diagnosed`** follows each failed repository fetch (GitLab `get_sources_failure`, GitHub a checkout failure) whose retries ran out. It reads the change of the merged PR into the default branch whose merge, squash or head commit is the commit, else the first such PR, else the commit's own diff, and the job's log (GitLab's `get_sources` section, GitHub's checkout step), and says the first that applies:
  - `the merge changes .gitmodules`, `the merge changes the submodule commits of <paths>`, or (GitLab) `the merge changes the get-sources hooks in <paths>`, joined by a semicolon, then `: the code's, likely`. A hook change is a changed `.yml` or `.yaml` line naming `pre_get_sources_script` or a `GIT_SUBMODULE_` variable, or a changed line beneath a `pre_get_sources_script:` key its hunk shows.
  - On GitLab, a `.yml` or `.yaml` change whose context the diff does not show: `…, and changes <paths> beneath what its diff doesn't show, a get-sources hook or not: undetermined`.
  - Otherwise the checkout error decides: the first `fatal:`, `error:` or `ERROR:` line of the fetch section, else any `fatal:` line, at most 200 characters with any secret redacted, matched with quoted parts, URLs and paths taken off. A failure reaching the remote (an unresolved host, a timeout, a refused or reset connection, an early EOF, an RPC or 5xx failure, a TLS handshake failure) is `the runner's`. A failure on what the repository holds (`not our ref`, `reference is not a tree`, `did not contain`, `unable to checkout`, `no url found for submodule`, `did not match any`) is `the code's, likely`. Anything else, or no error line, is `undetermined`; a log the forge no longer gives (not found, gone, or forbidden) has no error line.
- **At the limit** the wait exits 3 with no `pipeline` line. Stderr says it is still running, a retried job has not yet finished, or the pipeline is still failed with no failed job after a retry, and ends `ask again`. A read that still fails after the patient tries exits 1.
- **How the session reads it.** A `red` with a `failed` job for the code's sake, or a `diagnosed … the code's, likely`, is a bug of the step that landed the commit. A `manual` is no failure. A `red` whose every failed job is infrastructure after its retries, or is diagnosed `the runner's` or `undetermined`, is an anomaly, not a bug.

## The reviewed gate

Under protocol 2 (#9191), `reviewed` is the one predicate that says whether an issue step's review ran and agreed to the heads it is about to land. `record` runs it before it moves a step to `agreed`, and `land` before it asks for the project's landing lock. Under protocol 1 neither runs it, and the verb refuses the run. `implement_epic::reviewed` codes the rules.

- **`reviewed --run <run> --step <step> --prs <PRs> --heads <heads> [--merged <commits>] [--fetch]`.** The lists are comma-separated in the state's order, one entry per PR. A head is a full 40-hex SHA, or `-` for a merged PR (the forge's head is read). `--merged` gives each PR's merge commit or `-`, the default. It prints one tab-separated line: `reviewed <step> <how>` (exit 0) or `blocked no review of <head>: <why>` (exit 4), `<head>` the step's heads or the one not read. It exits 1, the reason on stderr, for a step that is none of the run's, a head count or merge-commit count that differs from the PR count, a head that is no full SHA, and a forge read that fails or answers no usable list.
- **Trust.** Only round files this run wrote, or fetched from the step's PRs as comments of the run's own account, count: a file the continuation carried and no fetch replaced (one the `carried` file lists) does not, nor does `cli-usage.tsv` from elsewhere. With `--fetch`, a step whose files show no review round, or that holds carried round or session files, has its round files fetched from all its PRs first, as `round-fetch` does. Each `skipped` comment, one by another account among them, is printed on stderr and logged as a `note` once.
- **Other kinds.** A `skill`, `chore` or `person` step: `a <kind> step, which asks no review`. A `reformat` step: `a reformat step: its own recheck is its gate`.
- **Rules 4 to 7, from the files.** A first review ran: a reviewer's `findings-<n>-<reviewer>.md` or a check's `findings-<n>.md`, not the check after agreement, and a call made it (a review row of `cli-usage.tsv` with status `ok` or `kept`, or with no review row a `session-<cli>.md`). The newest review round has its `findings-<n>.md`. Each `## <m>. blocking:` item of the last round file is decided (`decided-<n>.md` or the newest `decided-<q>.md`), fixed at the cap (answered `fixed in <sha>` in `answers-<n>.md` on a capped step whose last file is not an ordinary check, past the rounds after agreement, or on a conflict's round with no check begun), or a red job of the exact job form answered `disputed`. An ordinary check's open blocking finding must be decided. Each `after-<m>.md` is ended by a merged `findings-<m>.md` or an `exhausted-<m>.md` naming its round.
- **Rules 8 to 11, the heads.** The newest round whose reviewer or check file has a `heads:` line of one head per PR read the agreed heads; a merged list of the same round wins, and a conflict's round with no check begun gives its own `heads:` line. Equal heads pass with `its heads read by a review or check, nothing blocking open`. Otherwise each landed head must make the same change as the read head (`same_change`, from the merge base, or a merged PR's recorded base; `stack_change` for a step of several PRs): `its heads make the change of those <file> read`. A capped step, or one past its rounds after agreement, is held per PR to its last fix: each `fixed in <sha>` of `answers-<k>.md` from the read round on, 7 or more hex digits, bound to its PR (one PR, or the step's PR the forge lists for the commit that no other sits under, by project and branch) and to its full id. The last fix is the one the others are ancestors of, or a later round's fix whose history holds an earlier one rebased unchanged. Then `its 3 review rounds ran, the cap`, or `past its review rounds after agreement (<file>): its last fix unchecked`. A push after the last fix that changes anything blocks: `<file> fixed <PR> at <fix>, the last fix, whose change <head> doesn't make: a push after the last fix`.
- **In `record`.** The move to `agreed` (from `review`, on an `agreed`, `merged` or `review-required` hand-back) is made only once the gate passes. A `blocked` gate is a refusal: `record` prints the line, exits 1, and the step stays in `review`. The forge is read only when the files leave the gate open, or when the step holds carried round or session files; a failed read stops `record` as any forge failure does (`its review unread: <why>`, exit 3). The gate runs with no fetch, except for an issue step that holds carried round or session files: since those count for nothing, `record` first fetches its round files from all its PRs, as `round-fetch` does. So a hand-back carried from another run directory records with no `round-fetch` first. Other carried files, a hand-back or a log, ask for no fetch, so once a fetch replaced the carried round files, a later `record` of the step reads no forge for them.
- **In `land`.** After the step's `landing.lock` and before the project's lock, `land` runs the gate with a fetch on the PRs and heads it lands: the owner's `--prs` and `--heads`, or else the state's. A `blocked` gate prints `blocked no review of <head>: <why>`; a gate that cannot read prints `blocked its review unread: <why>`. Either way nothing is merged and no state changes.
- **Forge calls.** Reused: `merge_base`, `change_identity`, `same_change` and `stack_change`. New on the run's forge interface: the PRs that contain a commit (GitHub `GET /repos/{owner}/{repo}/commits/{sha}/pulls`, every page; GitLab the commit's merge requests, every page), a commit by a possibly short id with its full id and parents (GitHub `GET /repos/{owner}/{repo}/commits/{sha}`; GitLab the repository commit), and the commits between two refs (GitHub's compare, paged; GitLab's compare). An answer that is not one object, or has no commits list, or an entry with no id, fails the call: the forge unread, never a verdict.

## Landing under protocol 2

Under protocol 2 (#9193), a step's owner lands its own step as soon as the panel agrees, before the session agent records its hand-back, and landings of one project take its lock in the order they asked. Under protocol 1, `land` takes, prints and decides what version 58's does: it refuses a step that isn't `agreed`, checks `merge_after` once, and takes the lock as soon as it is free.

```text
larch implement-epic land --run <dir> --step <step> [--prs <PR>,<PR>... --heads <sha>,<sha>...]
```

- **Landing by the owner.** `--prs` and `--heads` come together, in the same order, one 40-hex head a PR, each PR naming its project. With them, the step may be `doing`, `review` or `agreed`, and when the state already names PRs, the given PRs must be the same ones in the same order. Without them, the PRs and heads are the state's, and the step must be `agreed`. Either way, the PRs not yet merged must all be in one project, and the landing takes that project's lock; a merged PR is skipped, so a step migrated from version 58 whose PRs span two projects, those of one already merged, lands the rest (#9407). Anything else exits 1 with the reason on stderr, before anything is locked or logged. `land` writes no table: only the step lock, the project lock, its ticket, and the step's log. The session agent records the result from the owner's hand-back or `land-record`.
- **Checks.** At the start, each plain `merge_after` entry must be `merged` or `done`, and each `<step>:agreed` entry `agreed`, `merged` or `done`; otherwise `blocked merge_after <entries>`. An issue step then asks the `reviewed` gate, before the project's lock, so a landing that can't land never holds up the queue. Under the lock, the row is read again: a changed state, PRs or heads end `blocked the step changed`, and `merge_after` is checked again against the row as it reads now.
- **The queue.** A landing that has to wait puts a ticket in `<LAND_LOCKS>/<host>_<repo>.tickets/`, named `<asked>.<pid>`, `<asked>` the epoch second of its request. The ticket's line is `<pid>\t<step> of <epic>\t<run dir>\t<step>`, written to a file of its own and renamed into place. Tickets are ordered by `<asked>`, then by pid, and a landing tries the lock only when no live ticket comes before its own. A ticket whose process is gone is passed over and removed. A landing removes its own ticket when it takes the lock, and when it ends while waiting (`HUP`, `INT`, `TERM`, or an error). One that finds its ticket gone takes a new one, named for the clock then, at the back. A ticket that can't be renamed into place, or a queue that can't be listed after 5 tries, exits 1. A version-58 landing takes no ticket, and the lock alone still keeps it out while another landing holds it.
- **A head that moved.** After a PR of the step merges, every other PR's head is read again before its CI wait, branch update or approval check: in a stack, an upper PR's merge into the lower PR's branch moves the lower head. A moved head is taken only when its change's identity makes the reviewed change, or, for a step of several PRs, the reviewed change of an upper PR merged into it. Otherwise the landing ends `conflict <PR> <head> doesn't make the reviewed change`; an identity that can't be read ends `blocked` with the head in its line.
- **The merge.** Each try uses the calls of [Forge calls for protocol 2's landing](#forge-calls-for-protocol-2s-landing). On GitLab, a stale base (a head without the target's tip that a plain merge-commit project would merge anyway), or a step that keeps its commits, merges the target in at once; `need_rebase`, which fast-forward and semi-linear projects report, uses the typed rebase, merging the target in when it fails, and a second timeout ends `conflict`. A merge-in that conflicts ends `conflict <PR> <paths>`. A kept-commits step has its MR's squash set off and is merged with `squash=false`. The merge status is settled before it is acted on. GitHub keeps `update-branch` and its merge-method order; where `update-branch` is unavailable, it merges the target in, with the same guarded merge-in as GitLab.
- **Notes.** Each lock request, wait, take-over and end leaves a `landing:` note, as the notes' table in [Timeline](#timeline) gives them. `<waiter>` is `owner` with `--prs`, `reformat` for a reformat step, and `driver` otherwise. A landing ended by a `KILL` leaves only its `asks` note.
- **One machine.** The lock and the queue order landings on one machine only. The rule is one writer machine per epic, as [One writer machine per epic](#one-writer-machine-per-epic) says. A landing from a second machine in the same project is not queued.

## Forge calls for protocol 2's landing

These calls and rules are protocol 2's landing's: `land` uses them as [Landing under protocol 2](#landing-under-protocol-2) says. Under protocol 1 nothing here changes what a command takes, prints, or decides: every existing merge sends `squash: None`, a failed GitLab rebase is still a conflict, and nothing is rechecked.

- **Squash policy.** Repository settings carry `squash`: `always`, `default_on`, `default_off`, or `never`. On GitLab it is the project's `squash_option`. On GitHub it is `never` without squash merging, `always` when squash is the only method, and otherwise `default_off`, since GitHub squashes only when the merge's method is squash. A GitLab MR carries its own `squash` and, where the version gives it, `squash_on_merge`.
- **Kept commits.** On GitLab a step that keeps its commits keeps the project's own merge method, and every bring-up of its base merges the target in. A project whose policy is `always` is refused once per project. An MR whose own squash is on is set off once and read again; one GitLab would still squash is refused. The merge is sent with `squash=false`, because GitLab applies the parameter only when it is true. A merge that comes back with a squash commit prints its `merged` line, then fails. On GitHub only the merge-commit method keeps commits, as before.
- **Typed GitLab rebase.** A head that already contains the target's tip is `current`, and nothing is sent. An MR whose head is no longer the one given is an error, and nothing is sent. Otherwise larch asks for the rebase and reads the MR every poll (10 s, up to 300 s under protocol 2). A new head is `rebased`; a new merge error is `failed`; at the limit, an error still there is `failed` and anything else is `timeout`. A failed rebase is no conflict: GitLab replays commits one by one and stops on a branch that once merged its target in, so the landing merges the target in instead. GitHub has no such rebase and keeps `update-branch`.
- **Merging the target in.** On either forge, the PR's branch is cloned from its source project (the fork, for a fork PR) at the reviewed head, or at the head the landing left. The target branch is fetched from the target project and merged with `git merge --no-ff`, then pushed without force. A default branch is never pushed to, and a conflict lists its paths. The landing then waits up to 300 s for the PR to show the new head. A merge keeps every commit, where a rebase replays them as new ones.
- **Review kinds.** A review the forge still wants is `approval`, `thread`, `changes`, or `other`; only an approval can ever be lifted. The printed reason is the same as before. GitLab maps `not_approved`, `discussions_not_resolved`, and `requested_changes`, and every other blocking status is `other`. GitHub maps `REVIEW_REQUIRED` (a `thread` while a review thread is unresolved) and `CHANGES_REQUESTED`.
- **Settling a status.** On GitLab, while the status is still being worked out, or is `not_approved` while the approvals say none is left, the MR is read again every 10 s up to 300 s, with a recheck each poll while none is left. Still `not_approved` at the end is an approval owed. Without the paid approvals endpoint, the status alone decides. An MR just marked ready is polled within the same wait and refused if still not ready.

## What owes an approval

The forge's `approval_requirement` (#9197) reads what a PR at a head owes before it may merge. It reads the rules of the PR's own base branch, never the default branch's, so a stacked PR whose base is another PR's branch is judged by that branch's rules. It answers one of three ways, the same on both forges:

- `none`: nothing is owed.
- `lift <what>`: an approval is the single thing left. `<what>` lists what owes it, separated by semicolons.
- `kept <why>`: the PR must wait for a person. `<why>` is the first reason found.

```text
larch implement-epic approvals read --run <dir> --pr <PR> --head <40-hex sha>
```

It prints that one line and exits 0. It writes nothing. A malformed `--pr` or `--head` exits 1. Nothing here lifts anything: this is the reading every lift rests on.

- **Reads.** Each read is tried up to 5 times, a poll apart. A read that never answers keeps the PR as `kept unreadable: <which>`, never as satisfied, because a wrong guess merges unreviewed code. Whether an approval is still owed at all is `approval_owed`, the waiting list's read (GitHub's review decision, GitLab's `approvals_left`), read no other way. When it fails, the answer is `kept unreadable: approvals`.
- **Order.** The keep file comes first. Then the PR's own state (open, marked ready, at the given head), the gates that belong to other people (a required merge queue or train, requested changes, unresolved threads, required CI), and conflict or a stale base. Then whether an approval is still owed: not owed is `none`. Last come the things a lift itself needs: the run's right, the cases where a lift would reach beyond this branch, and at least one item that owes the approval. An approval owed with no item found is `kept unreadable: what owes the approval`.
- **With no PR.** Given a project and a branch alone, only the branch's reads are made: the keep file, what owes an approval (without an MR's own rules or the review decision), a required merge queue or train, the protection cases, and the run's right. `lift` then means an approval would be owed there and a lift could be allowed.
- **The keep file.** A file `.larch-keep-approvals` at the top of the base branch keeps every PR to that branch: `kept .larch-keep-approvals: <reason>`. The reason is the file's lines with blanks and `#` comments taken out, joined by a space. A project's maintainers can refuse lifts this way without changing any larch setting.
- **GitLab: what owes an approval.** A project rule (`regular` or `any_approver`) with `approvals_required` above 0 that applies to the base branch, as GitLab decides it: a rule with `applies_to_all_protected_branches` applies when the base branch is protected; any other rule naming no protected branch applies to every branch; otherwise the rule applies when one of its protected branch names matches the base branch, `*` matching any run of characters (`rule <name> (<n>)`). `code_owner_approval_required` on a protection matching the base branch, with a `CODEOWNERS` file at the top, in `docs/` or in `.gitlab/` (`code owners on <branch>`). The legacy `approvals_before_merge` above 0, only in a project with no `any_approver` rule (`approvals before merge (<n>)`). When the MR says `approval_rules_overwritten`, or that flag can't be read, the MR's own unapproved rules stand in for the project's rules (`MR rule <name> (<n>)`). An approval state with no rules array, or no Boolean `approved` for a rule, is unreadable.
- **GitLab's stale status.** When the MR's merge status says `not_approved` but its approvals say none is left, GitLab is asked to recompute the status once and the MR is read again. GitLab keeps the status from before an approval rule changed for a few seconds.
- **GitLab: kept.** `below the Maintain tier (access <n>)`; `a security policy's rule: <name> (<type>)`, whatever the override flag says; `hidden groups in rule <name>` and `hidden groups in MR rule <name>`; `code owners on a wildcard protection: <name>` and `code owners on a protection inherited from the group: <name>`, because lifting those would lift other branches and projects too; `merge trains`; `changes requested`; `unresolved threads`; `required pipeline <status>`; `merge status <status>`; `unreadable: <which>`.
- **GitHub: what owes an approval.** Classic protection's reviews (`protection on <branch>: <n> approving review(s)`, with `, last push approval` where `require_last_push_approval` is set), its code owners (`code owners on <branch>`), and each ruleset whose `pull_request` rule applies to the base branch (`ruleset <name>: <n> approving review(s)`, `ruleset <name>: code owners`). `lift` also needs the review decision to be `REVIEW_REQUIRED`.
- **GitHub: kept.** `merge queue required`, when a ruleset applying to the base branch has a `merge_queue` rule or GraphQL's `mergeQueue(branch:)` names a queue for the base branch (the only place a queue required through classic branch protection shows), with or without a PR; a queue read that fails its tries is `unreadable: merge queue`; `no bypass right: not an admin`, `no bypass right: admins enforced`, or `no bypass right: ruleset <name> allows no bypass`; `changes requested`; `unresolved conversations`, where conversation resolution is required; `required check <name> <state>`, the state `missing`, `pending` or `failed`; `unreadable: <which>`. The bypass right holds when the run's account is an admin and protection doesn't enforce its rules on admins, or the account is in the protection's bypass list, and GitHub reports that the account can bypass every applying ruleset. Reading branch protection needs admin rights, so a run without them gets `unreadable: branch protection`.
- **GitHub: rules an admin merge would bypass.** A GitHub lift is an admin merge, which carries the PR past every rule of its base branch. So each rule below keeps the PR whether or not the PR meets it:
  - `protection on <branch>: <setting>`, for classic protection's `required_signatures` or `lock_branch`, and `required_deployments` for its "Require deployments to succeed". The REST protection never shows that setting, so it is read from GraphQL's `requiresDeployments` on the branch's protection rule. A read that fails, or names no rule for a protected branch, is `unreadable: branch protection`.
  - `ruleset <name>: <rule>`, for any rule of an applying ruleset that is not read above. That covers `required_signatures`, `required_deployments`, `workflows`, `code_scanning`, `update`, and any rule type larch does not know. Only `creation`, `deletion`, `non_fast_forward` and `copilot_code_review` are left out, because they never gate a merge into an existing branch.
  - `required_linear_history`, in either form, only where the admin merge would use a merge commit. That is the first method the landing would try: the first of the run's `MERGE_METHOD` order that the repository allows, or a merge commit for a step that keeps its commits. The landing tries a later method only after a "not allowed" answer, and these rules give an admin merge none. `approvals read` judges a PR of no step by both methods, and a failed read of the repository's merge methods there is `unreadable: merge methods`.
  - `ruleset <name>: allowed_merge_methods`, where an applying ruleset's `pull_request` rule limits the merge methods and leaves out the one the admin merge would use, because the admin merge would use that method anyway. A method larch does not know counts as not allowed.
  - `behind its base`, where classic protection's `required_status_checks.strict` or a ruleset's `strict_required_status_checks_policy` requires the PR up to date, and the compare of the base branch with the head gives `behind_by` above 0. GitHub reports `blocked`, not `behind`, while a review is owed, so the compare is what tells. A failed compare is `unreadable: compare`.
- **The PR's own state.** `not open`, `not ready`, `head moved to <sha>`, `conflict`, and `behind its base` keep a PR on both forges.
- **The merge status.** It is a fact like any other read. While the forge is still working it out (GitHub's `unknown`; GitLab's `checking`, `unchecked`, `preparing` or `approvals_syncing`), the PR is read again within the same 5 tries, a poll apart; a status that never settles is `kept unreadable: merge status`. On GitHub, `dirty` is `conflict`, `behind` is `behind its base`, and `blocked` stands for gates read on their own; a state this larch version does not know is `kept merge status <state>`. On GitLab, `conflict` and `need_rebase` map the same way, and `mergeable`, `not_approved`, `draft_status`, `discussions_not_resolved`, `requested_changes`, `ci_must_pass` and `ci_still_running` stand for gates read on their own. Every other status names another gate, such as `merge_request_blocked` (an MR dependency), `status_checks_must_pass`, `security_policy_violations` or `locked_paths`, and keeps the MR as `kept merge status <status>`.
- **GitLab: what a status read on its own hides.** GitLab's status names only the first check that fails, and it runs the approval, draft, thread, requested-changes and CI checks before the security policy pipeline check, the rebase check and the conflict check. So an MR at `not_approved`, which is every MR a lift could apply to, may still conflict or need a rebase, and so may an MR at `draft_status`, `discussions_not_resolved`, `requested_changes`, `ci_must_pass` or `ci_still_running`. For every such MR, all but `mergeable`, the requirement reads GraphQL's `mergeabilityChecks`, where GitLab runs every check. larch's own read of each of those gates still keeps the MR; the checks matter where that read and GitLab's status disagree. The first failed check that is not read on its own decides: `CONFLICT` is `conflict`, `NEED_REBASE` is `behind its base`, and any other is `merge status <check>`, such as `merge status security_policy_pipeline_check`. A check status larch does not know counts as failed. A check not read on its own still `CHECKING`, or a read that fails its tries, gives `kept unreadable: merge status`; a check read on its own is skipped while `CHECKING` too, so a running pipeline stays its own reason. A GitLab without `mergeabilityChecks` therefore keeps every such MR.

### Checking a landing

```text
larch implement-epic land --check --run <dir> --step <step> --prs <PR>,... --heads <sha>,...
```

Under protocol 2, `land --check` runs every check the landing makes on each PR at its agreed head, stale base included, and merges nothing. It writes nothing, takes no lock, marks no PR ready, and changes no PR's squash setting. It prints one line a PR, in order:

- `mergeable - <PR URL>`: nothing is owed, and the landing would merge it.
- `merged - <PR URL>`: the PR is already merged, as in a partly landed stacked step; the landing takes it as done and goes on to the next PR.
- `approval <why> <PR URL>`: an approval is all that is owed, the requirement is `lift`, and the landing's CI gate and merge method checks pass; when one of them fails, its line is printed instead. `<why>` is `<n> approval(s) left` or `not approved` on GitLab, and `review required` on GitHub.
- Otherwise, the line the landing would act on: `review-required <why> <PR URL>` (a thread, a request for changes, or a `kept` requirement, with its `kept` reason as `<why>`), `blocked pipeline <status> <PR URL>`, `blocked stale_base <PR URL>`, or `blocked <merge status> <PR URL>`, such as `blocked draft` for a PR not yet marked ready, which it leaves as it is.

On GitHub, a merge status still being worked out after green CI is read again within the landing's merge-status wait, as the landing does, and the check acts on what it settles to; only a status still unsettled at the end gives `review-required branch protection blocks the merge`. A `review-required` line is never liftable. A PR that keeps its commits is checked as the landing would merge it: a project or PR that would squash anyway is refused, as the landing refuses it. Under protocol 1, `--check` is refused with exit 1, and `land` takes and prints exactly what it did in version 58.

## The operator's lift of one PR

Under protocol 2 (#9202), the operator can lift one PR's approval requirement by answering a question bound to that PR at its agreed head. Only the recorded answer lets `waiting-settle` write a lift, and the lift covers that PR at that head in this run. An approval row, a row read back from the epic, a lift file written by hand, and the session agent's or loop driver's own word grant nothing.

- **Asking, bound.** `waiting-add --kind question --holds <step> --why <question> --lift <PR>` is refused unless `<PR>` is a PR of a held step that is `agreed` at a full head, and needs the run's loop. The row's why gains `(lift <PR> at <head>)`, after a space. When the step's newest carry record for that PR ends at that head and says `not carried`, the why also gains `; not carried from <earlier head>: <its why>; carry: <file>`. A carry record newer than the PR's newest that can't be read, or whose first line is no carry, refuses the add with its path, since it may be the PR's own. Under the loop's ledger lock, taken before the ref is given, the row is written first, then the binding: `<q>\t<PR>\t<head>` in `<run>/bound`, and a `bound.tsv` row (`run ref pr head why used`). A retried add (`--reference q<n>`) writes only the binding that is missing. A run's `waiting.tsv`, `adds`, `questions`, `parked` or `bound`, or the loop's `bound.tsv`, that is there but can't be read refuses the add, named, writing nothing.
- **Answering.** `loop-answer --grant lift|hold` records the answer, as the questions and answers section says. A binding is found by its ref and question text, whatever run asked it, so a question restored in a later session keeps the binding of the run that first asked it.
- **Settling.** `waiting-settle --run <run> --reference <q> --lift <PR>` needs the run's loop, an answer to `<q>` (the one a settle takes) with `grant` `lift` and the binding's PR and head, the PR's binding, and the held step agreed at the bound head now. Then, under the ledger lock, it settles the question, logged as `<q> holds <holds>; lifts <PR> at <head>: <answer>`; releases that step alone from the PR's approval row (the row leaves the list once it holds none); writes `<PR>\t<head>\t<q>` to `<run>/lifts`, replacing an earlier row for the PR; and marks the answer and the binding used. It prints `settled <q>`, then `released <PR> <step>` or `settled <PR>` when there is an approval row, then `lift <PR> <head>`, tab-separated. Anything else is refused with its reason and `nothing settled`, writing nothing: a hold, a stale head (ask again), no loop, a reused ref asking another question, an answer whose PR or head is not the binding's, a `lifts` that can't be read or parsed, or a `waiting.tsv`, `parked`, `questions`, `answered.tsv` or `bound.tsv` that can't be read (each named). With no answer recorded, only the operator's standing grant can settle it, as [The operator's standing grant](#the-operators-standing-grant) says. A question settled once is off the list, so it grants once. `--answer` is refused with `--lift`.
- **What a lift covers.** A `lifts` row covers its PR at the bound head, and at a later head that makes the same change (a forge rebase). A head from a new review lifts nothing. `Lifts in a landing` (#9204) reads it.
- **Protocol 1.** `waiting-add`, `waiting-settle` and `loop-answer` take, print and write what they did in version 58; `--lift` and `--grant` are refused.

### Carrying a lift across a conflict round

```text
larch implement-epic lift-carry --run <dir> --step <step> --pr <PR> --from <head> --to <head>
```

`lift-carry` decides whether a lift given at `--from` carries to a conflict round's head `--to`. It carries only when all four hold:

1. `git range-diff` of the PR's own commits, each head down to its merge base with the target branch, shows every pair `=`: no commit changed, added or dropped;
2. every commit on the first-parent path from `--from` to `--to` that is not one of the PR's own commits is a merge whose second parent is in the target branch's history;
3. each such merge's tree equals `git merge-tree --write-tree` of its two parents in every path but the ones that merge reported conflicted;
4. the round's check ended with no blocking finding: `checks same` gives `same` from `--from` to `--to`, or the one check after agreement completed at `--to` (its `after-<m>.md` with a merged `findings-<m>.md` whose `heads:` names `--to`) with no blocking finding open. An `exhausted-<m>.md` is no completed check. These files are read from the run's own step directory, `<run>/steps/<step>/`, never from the PR; a check whose files are not there did not complete, so the lift does not carry.

It reads the PR's target from the forge and works in a throwaway bare clone of the target project. It fetches the PR's head ref (`refs/pull/<n>/head` on GitHub, `refs/merge-requests/<n>/head` on GitLab, so a fork PR is read from its target) and the target branch, and fetches a head no ref names by its id. `range-diff` and `merge-tree` run with no system or user Git configuration. Whenever both heads can be read, it writes `<run>/steps/<step>/carry-<i>.txt`, the first free `<i>`: the line `carry <PR> <from> <to>: carried` or `carry <PR> <from> <to>: not carried: <why>`, then the range-diff. It prints that line. A head that can't be read prints `not carried: a head can't be read from the target project` and writes nothing. Not carried: the session agent asks the bound question again at the new head, and its why names the record.

## The operator's standing grant

Under protocol 2 (#9203), the operator can give a standing grant: in their own words, for the loop under way, every lift question about an agreed step's PR in the projects those words name settles as a lift, with no question put to them. It covers nothing beyond that: no project the words don't name, no head a landing could not carry a lift to, and no later loop.

- **Granting.** `loop-grant --loop <dir> --projects <p1,p2,...> --words <text>` records grant `g<k>`, one more than any in the file, in the loop directory's `grants.tsv`, header `grant loop projects given ended words by`: the loop's id (its `loop` file), the projects comma-separated, the UTC time given, `-` while open, the words verbatim on one line, and `-` while open. It writes under the ledger lock and prints `granted <g> <projects>`. It refuses, writing nothing: with no loop under way (no loop id, or the ledger records the loop's end: a `done`, `limit`, `denied` or `tripwire` verdict, a second `broken` in a row, or `blocked` with no question kept), a project not in its forge's path form (`owner/repo` on GitHub; `group[/subgroup...]/project` on GitLab), a project the words don't name, empty words, and an unreadable `grants.tsv`.
- **Naming.** A project is named when the words contain, case ignored, as a whole token (bounded by the start, the end, a space, or punctuation other than `/`, `-`, `_` and `.`), its full path, or its last part when no other project of the same grant has that last part. So `widgets-api` does not name `widgets`, and `acme/api` does not name `other/api`. The loop driver's word never widens a grant to a project the operator didn't name.
- **Between sessions and mid-session.** Given between sessions, the grant is also appended to `answers.md`: a `#### grant <g>` heading, a blank line, `Projects: <projects>`, a blank line, `Words: <words>`, and a blank line, so the next start goes on as it does after an answer. An `answers.md` that is there but can't be read refuses the grant, named, and `grants.tsv` is put back as it was. Given mid-session, the loop driver forwards it verbatim to the session agent. Either way the session agent writes it into the epic as one of the operator's rules. The words are never put on a PR.
- **A question answered by a grant.** When the operator answers a lift question with a grant, the driver records it with `loop-grant` alone and leaves the question unanswered, so the grant settles it. Recorded with `loop-answer`, it would be a hold.
- **Settling on a grant.** `waiting-settle --reference <q> --lift <PR>` with no operator answer to `<q>` recorded takes a grant only when the grant is open and of the run's loop (the `loop_id` in its `run.tsv`), it names the PR's project, the question was bound to that PR at the head the step is agreed at now, and neither the step's newest carry record for that head nor the question's binding in `bound.tsv` says `not carried`. The binding is read in a later session's run too. Under the ledger lock it then writes `<PR>\t<head>\t<q>\t<g>` to `<run>/lifts`, marks the binding used, appends `grant run ref pr head` to the loop's `granted.tsv`, logs the answer as `<q> holds <holds>; lifts <PR> at <head>: by the operator's standing grant <g>: <words>`, releases the step as an answered lift does, and last removes the question. It prints the answered lift's lines, then `grant <g>`, tab-separated. Anything else is refused with its reason and `nothing settled`, and the operator answers the question themselves. An unreadable `waiting.tsv`, `answered.tsv`, `bound.tsv`, `grants.tsv`, `granted.tsv`, `lifts`, `parked` or `questions` refuses the settle, named, before any write, as does a carry record of the step newer than the PR's newest that can't be read or whose first line is no carry: no older record stands in for it. A settle that failed after it marked the binding used is finished by its retry in the same run, for the same question, PR and head, on a grant still open: the retry finds its `lifts` row, and each write happens once, the answer logged once. A recorded operator answer to `<q>` always wins over a grant: their `hold` is a hold.
- **Holding.** `loop-hold --loop <dir> --words <text>` ends every open grant: its `ended` becomes `<UTC time> hold: <words>` and its `by` `loop-hold`. It writes under the ledger lock and prints `ended <g>` for each grant it ended, or `ended none`. Between sessions, when it ended one, it appends `#### hold`, a blank line, `Words: <words>` and a blank line to `answers.md`. An unreadable `grants.tsv` refuses the hold, named, with nothing ended; an `answers.md` that is there but can't be read refuses it, named, and `grants.tsv` is put back as it was. After a hold, a lift settled on a grant whose merge has not started lifts nothing, because the landing reads the grant again last, just before the privileged call (`Lifts in a landing`, #9204). A merge already under way finishes. Every lift question is the operator's to answer again.
- **A hold answer.** `loop-answer --grant hold`, or any answer recorded as `hold` to a bound lift question, first ends each open grant naming the bound PR's project (`<UTC time> hold: <words>`), and only then records the answer. Each ended grant's `by` names the answer: `<ref> <run> <PR> <n>`, where `<n>` counts that run's askings of the ref in `bound.tsv` plus its recorded answers. So a retry after a failed write reports the grants it ended, and never claims an earlier hold's. `loop-answer` prints `ended <g>` after its other lines for each grant whose `by` is that answer's.
- **The loop's end.** When `loop-end` ends the loop with no next session (any end but `start` and `ask`: done, limit, denied, tripwire, or any stop), it ends each open grant with `<UTC time> loop ended: <verdict>` and `by` `loop-end`. A `grants.tsv` that is there but can't be read, or is malformed, refuses the end, named, before any write: before it removes or writes `asked.tsv`. A new loop has a new id, so an old grant covers nothing there.
- **What is published.** A lift taken on a grant leaves a note on the PR, written by the landing. The note gives the grant's id, the PR and the agreed head, and never the words: a grant may name other projects, some of them private, so the words stay in the run's own files and the epic.
- **Both forges.** The behavior is the same on GitHub and GitLab; only the project path form differs.
- **Protocol 1.** `loop-grant` and `loop-hold` refuse with `<verb> refused: protocol 1 has no standing grant`, exit 1; `waiting-settle` and `loop-answer` behave exactly as in version 58.

## Lifting an approval on GitHub

Under protocol 2 (#9199), larch can merge a GitHub PR that owes only an approval with one admin merge at the head the panel agreed. This is the GitHub binding of the forge's `merge_lifting_approval`. Under protocol 1 nothing lifts: `land` reports an owed approval as `review-required`, as in version 58. Which steps may lift, and what authorizes a lift, are the landing's to decide; the binding is called only after `land --check` printed `approval` for that PR at that head.

```text
merge_lifting_approval(pr, head, authorization, still_authorized, merge) -> LiftReport
```

`merge` is the landing's own merge choice: `MERGE_METHOD`'s order among the methods the repository allows, or a merge commit for a step that keeps its commits. The lift changes no repository setting, so there is nothing to restore, and no other PR's auto-merge is touched. GitHub itself records that the merge bypassed the branch's rules.

- **The read again.** Before anything else, the PR is read again: open, marked ready, at `head`, and its requirement, read live as [What owes an approval](#what-owes-an-approval) says, `lift`. Read after the requirement, the PR must still have the same base branch and head. Anything else lifts nothing: `lifted none <why>`, `<why>` the `kept` reason, such as `merge queue required` or `no bypass right: admins enforced`. A forge read that fails, the repository's included, is no error: `lifted none a read failed: <error>`.
- **The lock and the count.** Under the project's approvals lock, `<APPROVALS_STATE>/<host>_<project id>.lock`, the project id being the repository's numeric `id` so that a renamed repository keeps it. The lock holds `<pid> <detail>`, written to a file of its own and hard-linked into place. A lock whose process is gone is taken over under `<lock>.take`, held the same way, and a dead take-over's lock under `<lock>.take.take`; however many processes take one dead lock over at once, exactly one ends up holding it, and only its holder removes it. A lock a live process holds lifts nothing: `lifted none another lift holds <lock>`. Each PR's lifts are counted in `<APPROVALS_STATE>/<host>_<project id>_<PR number>.lifts`, one line a lift (`<UTC time>\t<head>\t<pid>`), across runs and reboots. With `APPROVALS_LIFTS` already used: `lifted none the lifts-per-PR cap (<n>) is used`. The count is the only state a GitHub lift writes. GitLab's lift takes the same lock and counts in the same files.
- **The authorization, last.** Under the lock, after the count is read, the caller's `still_authorized` is asked once, immediately before the first note and the merge. A false answer (a hold, a revoked section, an ended grant) posts nothing and counts nothing: `lifted none no longer authorized: <why>`.
- **The first note**, on the PR before the merge, starts with the two lines every lift's first note has, on both forges, then names the review rules the admin merge bypasses (the requirement's `lift` items):

  ```text
  <!-- larch:approval-lift <kind> <ref> <PR> <head> -->
  larch merges this PR without its approval, at `<head>`, authorized by <text>.
  ```

  | `<kind>` | `<ref>` | `<text>` |
  |---|---|---|
  | `section` | the issue | `the approvals-lift section of <issue>` |
  | `answer` | the question id, such as `q3` | `the operator's answer "lift" to <q>` |
  | `grant` | the grant's id, such as `g1` | `the operator's standing grant <g>` |

  `<head>` is the agreed head, 40 hex. A note never carries the operator's own words: a standing grant may name other, private repositories, and its text stays in the run's own records. A note GitHub refuses stops the lift before any lift is counted: `lifted none note refused: <why>`.
- **The merge.** Each merge sent is counted just before it is sent, whatever GitHub answers, so a landing GitHub keeps refusing never keeps sending privileged calls. It is REST `PUT /repos/{owner}/{repo}/pulls/{n}/merge` with the agreed head as `sha`, so GitHub refuses it if the head has moved, and `merge_method` in the landing's order. GitHub's answer maps to the landing's lines: merged gives the merge commit for the PR's `head` line; a moved head goes to the landing's own head-moved handling; a review still required, meaning GitHub did not apply the bypass, ends the landing `review-required <PR> <message>` with `lifted none GitHub refused the bypass: <message>`; a method not allowed tries the next method; a conflict is `conflict`.
- **The second note.** After the call, and after the lock is let go, a second note on the PR says whether it merged and as which commit, or why not.
- **Report lines,** tab-separated: `bypassed <what> <PR URL>`, printed only when the PR merged, `<what>` the requirement's `lift` items; or `lifted none <why>`. `land` prints the first as `approvals`, a tab, and the report line. Recording a landing (`land-record`, or an owner's hand-back with its `approvals:` lines) appends `approvals bypassed <what>` to the step's note, with `|` in `<what>` written as `/`, after any note text and a semicolon, so the epic's table says the PR merged past its review rules. A note that already ends with that line is kept as it is. GitHub has no `paused`, `restored`, `left lifted` or `auto-merge unresolved` line.
- **The right a token needs.** A run whose token lacks the bypass right never lifts: its PRs that owe an approval stay `review-required` and go on the waiting list. The token needs either repository admin with "Do not allow bypassing the above settings" (`enforce_admins`) off, or a place in the branch protection's bypass list; and each ruleset that applies to the base branch must list the run's account among its bypass actors, `always` or for pull requests only. A required merge queue is someone's deliberate gate, and an admin merge would jump it, so a queue lifts nothing.
- **One machine.** The lock and the counts live on the machine that lifts. The rule is one writer machine per epic, as [One writer machine per epic](#one-writer-machine-per-epic) says.

## Lifting an approval on GitLab

GitLab has no way to merge one MR past its approval rules except an administrator's override. So under protocol 2, larch merges an MR that owes only an approval by lifting the project's approval settings for that one merge (#9198). It merges the MR at its agreed head within a short window, then restores every setting. This is the GitLab binding of the forge's `merge_lifting_approval`, the same call as on GitHub, with the same `merge`: the landing's own merge choice. Its caller calls it only after `land --check` said `approval` for that MR at that head. Under protocol 1 nothing lifts, and an owed approval stays `review-required`.

The lift uses `APPROVALS_STATE` and `APPROVALS_LIFTS` as GitHub's does, and `APPROVALS_LIFT_SECONDS`, GitLab's alone, caps its window ([Configuration](#configuration)). The state directory is outside every run directory and outside `TMPDIR`, so a killed run's state outlives the run and a reboot.

- **Checks first.** The MR must be open, ready, at the agreed head, and its live requirement must be `lift`. Otherwise nothing is lifted (`lifted none <why>`), and the landing's merge is sent as it is; its answer is the lift's.
- **The lock, the count and the state file.** The lift takes the project's approvals lock and counts in the per-MR count file that GitHub's lift uses ([Lifting an approval on GitHub](#lifting-an-approval-on-github)), the host being the origin's host with no port. The lock's line is `<pid> <state file>`. Right after the lock is taken, before anything is written, paused or noted, the MR's lifts are read: with `APPROVALS_LIFTS` already used it lifts nothing (`lifted none the lifts-per-PR cap (<n>) is used`), with no note and no `restored` line. Under the lock, an earlier state file left unrestored lifts nothing. The state file `<host>_<project id>.<UTC time>.<pid>.json` is written before any change. Then `still_authorized` is asked, and a no lifts nothing.
- **Pausing auto-merge.** Every other open MR set to auto-merge into a branch the lifted settings cover is paused, its options recorded first, and gets a note. A rule with no protected branches covers every branch. A cancel refused with 401 or 403 stops the pause, and that MR is never set again. An MR GitLab reads as `locked`, a merge under way, shows no state: its record is kept, and a restore reports it `auto-merge unresolved`.
- **The lift.** The settings are read again whole, and the first note is posted. One of the MR's lifts is counted, a line appended to its count file, just before the first settings write. Each setting is lifted by its one field and read back whole. A refused write, or a read-back that differs, stops the lift and restores. The MR's own rules are lifted with the rest. A rule the MR already satisfied is never written.
- **The window.** It opens at the first settings write, and every wait in it is cut to what is left of `APPROVALS_LIFT_SECONDS`. larch saves the MR's title unchanged so GitLab computes its cached merge status again, then waits for the MR to stop owing an approval. Before the merge, it pauses any MR set to auto-merge meanwhile and reads the MR again; then, just before the merge call, it checks the deadline and the signals again.
- **Restore on every exit.** Success, failure, refusal, HUP, INT and TERM all restore. A setting that still has the lifted value is written back and read back whole. One a person changed meanwhile, or a rule deleted, is left (`changed, left`). The MR's own rules on a merged MR are left as lifted (`merged, left`). Once every setting reads back, each paused MR's title is saved and its auto-merge set again at its recorded head. Then the state file is marked restored, the lock released, and the second note posted. A restore that leaves anything lifted keeps the lock and posts no second note; the `approvals restore` that finishes it posts that note, naming the MRs paused.
- **A read during a live lift.** While a live process holds a project's lock, `approvals read` and `land --check` for that project put back the values its state file recorded in place of the live, lifted ones. An MR rule recorded there counts only in a read of the lock holder's MR. GitLab's `approvals_left` reads 0 while the settings are lifted, so a read that a put-back value applies to counts the approval as owed: it answers `lift <items>`, as for an unapproved MR, never `none`. That holds only while the window lasts. A state file left unrestored makes every read of the project `kept left lifted by an earlier run: <state file>` until a restore succeeds.
- **One machine.** The lock and the state live on the machine that lifts. Two machines lifting in one project are not serialized, so an epic has one writer machine.

The report lines are tab-separated, each tab written `\t` here:

```text
paused\t!<iid>,...
restored\t<what>\t<seconds lifted>
lifted none\t<why>
merged in the window\t!<iid>,...
auto-merge not set again\t!<iid>: <why>
changed, left\t<setting>
merged, left\t<setting>
differs\t<setting>
left lifted\t<setting>\t<value>\t<call that restores it>
auto-merge unresolved\t!<iid>: <why>
```

`left lifted` and `auto-merge unresolved` mean the restore did not finish: the state file and the lock are kept. `differs` means a setting was restored but its other fields changed meanwhile.

Every note says only what the operator may show anyone who can read the project. The first note starts with `<!-- larch:approval-lift <kind> <ref> <PR> <head> -->` and ``larch merges this PR without its approval, at `<head>`, authorized by <text>.``, where `<kind>` is `section`, `answer` or `grant`. It then names each setting and the value it is lifted to, and never carries the operator's own words. The second note says how long the settings were lifted, what was left lifted on the merged MR, which MRs were paused, and which merged in the window.

```text
larch implement-epic approvals restore [--state <file>]...
```

`approvals restore` puts back what a killed or failed lift left: the files given, or every state file in the state directory not marked restored. It does what a lift's restore does, the second note included. Run it from a clone on the lift's GitLab host. It prints one line a file, `<word> <state file> [<detail>]`, where `<word>` is `under way` (a live window, skipped), `restored`, `already restored`, `changed, left`, or `left`. A file that can't be read, was lifted on another host, or that the restore refuses is `left` with why, and the next file is restored all the same. Then it prints its `merged, left`, `auto-merge not set again` and `merged in the window` lines. It exits 3 when any file is `left`, otherwise 0.

### Restore always; a lift left behind stops the run

Under protocol 2 (#9200), every session's start and every checkpoint put back what a killed or failed landing left lifted, whichever epic's landing left it. A GitLab project left with its approval rules lifted lets anyone's MR merge unreviewed, and nothing on GitLab says so. Under protocol 1, `start-run`, `checkpoint` and `land-record` print and do what version 58's do, and restore nothing.

- **Restore at every start and checkpoint.** `start-run` and every `checkpoint` run `approvals restore` with no `--state`, so it reads every leftover state file in the state directory: any project, any epic, any run on this machine. After their own lines they print each of its lines as `approvals`, a tab, and the line as `approvals restore` prints it, the same form `land` uses for a lift's report lines. A restore that can't run at all (a state directory that is there but can't be read, or the command failing with an exit other than 0 or 3) is `approvals failed <why>`, with the last line of its error. A missing state directory has nothing to restore. A verb that then fails still carries these lines, after its `refused <why>`, because the restore has already acted. Neither verb changes its own exit status for these lines: exit 3 stays the tripwire's, and exit 4 an unpriced session's. On a GitHub-only run the restore finds nothing and prints nothing, because GitHub's lift changes no setting and writes no state file.
- **What stops the run.** An `approvals left …` or `approvals failed …` line from a start or a checkpoint, and a landing that ends `blocked left-lifted …`. On any of them the session agent winds down with the verdict `blocked`, the line in its why, as it does for a denied right, and the loop driver starts no further session. Winding down, it ends early as a drain and the tripwire do: it starts, briefs and lands nothing more, records the hand-backs of the owners under way, and starts no successor. Every step left on the running list that no owner will hand back for in the session is given up (`step give-up`), whatever left it there: one briefed but not yet given its Agent call, one whose `record` was refused (`blocked no review of <head>`), one that `record --reply` leaves running (`successor <step> why=stale`), and one a stop question holds. `give-up` keeps the step's state, its PR and any row holding it, but sends a skill step whose agent was never given its Agent call back to `todo` ([A limited run](#a-limited-run)), and the continuation names each such step. A checkpoint that also exits 3 or 4 ends `blocked` too, its why holding the line and the tripwire's average (on exit 4, what is unpriced). The run can't tell whether its next landing would lift in the same project again, so a person checks the project's settings first.
- **A landing whose lift was left behind.** Once lifts are part of a landing, `land` passes the lift's report to one function, `end_left_lifted`. The report says something was not restored when it has `left lifted` or `auto-merge unresolved` lines, or when the lift ended unfinished with neither. A merge call that fails after the lift started still returns this report, with the failure in its `merge_failure`, so a lift it left behind ends the landing the same way. The function then files an issue in the MR's project and gives the landing's last line, `blocked left-lifted <PR>: <item>; <item>...; issue <issue URL | not filed>`. The items are, in order: each `left lifted` as `<setting> <value> <call that restores it>`; each `auto-merge unresolved` as `!<iid>: <why>`; and `paused !<iid>,...` when a setting is left lifted (those MRs stay paused while it is) or when nothing else is named. Any MR the window merged is still in the landing's `head` lines and in the step's log.
- **The issue.** Its title is `Approval requirement left lifted` when any setting is left lifted, and `Auto-merge left paused by an approval lift` otherwise. With a setting left lifted, the body names each setting, the value the lift set and the call that restores it, and asks a person to restore them, then to run `larch implement-epic approvals restore` on the machine that ran the landing; the MRs paused are listed apart, staying paused until the requirement is back. With only `auto-merge unresolved`, it lists those MRs and asks a person to check each one's auto-merge, then to run the restore. With neither, it asks only for the restore, which reads the state it kept and sets again each paused MR that is still paused. An open issue with the same title in the project gets the text as a comment instead. A filing that fails leaves `issue not filed` on the line, and the run still stops. The issue names no operator words and no other project.
- **The step's note.** Recording a landing (`land-record`, or an owner's hand-back with its `approvals:` lines) appends each `restored` line to the step's note, after any note text and a semicolon, as `approvals restored <what>, lifted <n>s`, with `|` in `<what>` written as `/`.
- **Merged in the window.** Recording a landing also prints each of its `merged in the window` lines as `approvals`, a tab, and the line. The session agent puts them in its session report: those MRs merged while the project's approval rules were down.
- **One machine.** The state directory is local, so a session started on another machine can't restore what this machine left. The issue says to run the restore on the machine that ran the landing, and an epic has one writer machine ([One writer machine per epic](#one-writer-machine-per-epic)).

## Lifts in a landing

Under protocol 2 (#9204), `land` merges an agreed PR that owes only an approval when something authorizes the lift. Under protocol 1 it lands as version 58 did: an owed approval is `review-required` and an approval row, and nothing is ever lifted.

- **Which steps.** An `issue` step, which the panel reviewed, and a `reformat` step, whose PR is a formatter's output checked by its recheck with CI green. A `skill` step's PRs belong to the skill it ran, a `chore` merges nothing, and a `person` step belongs to a person: for them an owed approval stays `review-required`.
- **What authorizes it.** For one PR at its head, tried in this order: (a) the step's issue carries a lift section honoured for the PR's project ([The approvals-lift section](#the-approvals-lift-section)); (b) the run's `lifts` row for the PR, with the record behind it still valid. For an answer, that is the operator's `lift` answer the settle used, with no `hold` for the PR recorded after it in `answered.tsv`. For a row naming a grant, the grant is still open, of the run's loop, names the PR's project, and its `granted.tsv` entry is there. The row covers the PR at its head, at a head that makes the same change, and at a head `lift-carry` carries it to. Nothing else authorizes a lift: no epic row, no file written by hand, and no word from the session agent or the loop driver.
- **The order.** For each PR whose turn comes:
  1. `land` reads the authorization before it asks for the project's lock. When the PR owes only an approval and nothing authorizes a lift, no `land --check`, rebase or CI wait starts. The landing ends `review-required <PR> <why>` as before, the PR goes on its approval row, and the step's log gets the note `lift none <PR>: <why>`.
  2. It takes the project's landing lock, in its queue.
  3. It runs `land --check` on the PR. It acts on every line but `approval` as it acts on the PR itself: a stale base or a PR behind its base has the target brought in, a pipeline is waited for, a conflict ends `conflict`, and the next pass starts again at step 1. A `review-required` line (an open thread, changes requested, a `kept` requirement) ends the landing, and never leads to a lift.
  4. On `approval`, it reads the authorization again: the issue live, the `lifts` row, and the answers and grant ledgers. When it is gone (a section deleted or no longer honoured, a hold recorded, a grant ended), the landing ends `review-required <PR> lift withdrawn: <why>` and the approval row stays.
  5. It makes the forge's privileged call at once: GitLab's lift, merge and restore ([Lifting an approval on GitLab](#lifting-an-approval-on-gitlab)), or GitHub's admin merge ([Lifting an approval on GitHub](#lifting-an-approval-on-github)). The binding asks the authorization once more, just before its first note; when it is gone by then, the landing ends `review-required <PR> lift withdrawn: <why>` as in step 4. Its refusals (a required merge queue, a missing right, the cap of lifts a PR, GitLab's window) come back as `review-required <PR> <why>`.

  The lift covers that one call. A rebase, a CI wait or a push in between ends it, and the next pass reads the authorization again.
- **A head that moved.** When the PR's head is not the head in its `lifts` row and does not make the same change, the landing takes the step's newest carry record for that PR when it runs from the row's head to this one, and otherwise runs `lift-carry` itself. Carried: the row is honoured. Not carried: `review-required <PR> lift not carried: <carry file>`, and the session agent asks the bound question again at the new head. A head a new review agreed to lifts nothing, since its change is new.
- **Output.** Every report line of the binding goes into the step's log as a note, `approvals: <line>` with its tabs written as `|`. `land` also prints `restored`, `merged in the window` and `bypassed`, each as `approvals`, a tab, and the line, before the `head` lines and the last line. A lift that left something behind ends the landing `blocked left-lifted <PR>: ...`, as [Restore always; a lift left behind stops the run](#restore-always-a-lift-left-behind-stops-the-run) says. `land-record` puts `approvals restored` or `approvals bypassed` into the step's note and prints `merged in the window`.
- **What is published.** The binding's first note names the authorization: `section` and the issue, `answer` and the question, or `grant` and the grant's id. It never carries the operator's words, which may name other, private projects.

## Decisions on the open questions

- **Infrastructure failures on GitHub Actions** (question 3): a failed job is infrastructure only when its messages say the runner received a shutdown signal, lost communication with the server, hit a hosted-runner error, or was not acquired; or it failed in `Set up job`; or it failed in a checkout step before any other step of its own ran; or it failed in a `Build <owner>/<action>@<ref>` step, where GitHub builds a container action's image (as when Docker Hub refuses the image pull), before any step of its own ran (reason `action-image`). The same steps failing after a step of its own ran are real failures. A `timed_out` job is a real failure. A head with workflow files but no run is `none` under the same rule as any other: after 60 s with no check run and no status, when the base requires no status check.
- **Commands from issue text** (question 4): reformat and chore blocks stay behind the write-access guard above.
- **A companion audit skill** (question 5): built as [`/audit-implement-epic`](skills.md#audit-implement-epic) (#9128). It reads every session's `timeline`, `anomalies`, and `costs` comments under the same trust rule, reports each session and the patterns across sessions, and proposes changes to this skill.

## The step owner under protocol 2

Under protocol 2 (#9207) the step owner is the step's implementor: one Opus agent that writes the code and its fixes itself, has each PR reviewed by the panel's command-line calls, triages and argues the findings, and lands the step where its land line says so. Its brief is `references/v2/owner.md`, which puts the commands of [Context tiers and the next phase](#context-tiers-and-the-next-phase) to [Lifts in a landing](#lifts-in-a-landing) in the order a step needs them and says what the owner does at each output. Under protocol 1, `brief --role owner` fills version 58's `references/owner.md` unchanged.

- **The template.** Under protocol 2, `brief --role owner --template <root>/skills/implement-epic/references/owner.md`, the shipped protocol-1 brief, fills the `references/v2/owner.md` beside it, so a run pinned to protocol 2 never gives an owner version 58's brief. Any other template is filled as given.
- **Its values.** `{{step}}`, `{{epic}}`, `{{issue}}`, `{{issue_url}}` (read from the forge), `{{project}}` (the issue's project), `{{run}}`, `{{step_dir}}`, `{{description}}`, `{{session}}` (the session whose transcript `context` reads), `{{note_line}}`, `{{start_line}}` and `{{land_line}}`. Its clone-call sentence names `<clone>`, the directory its own `clone` call prints, since the owner makes its clones after its brief.
- **The flow.** Implement in a clone (split at the start only over the context's `size:`), the pipeline (`ci-wait`; a `conflict` is a conflict round), the risk and the panel, review to agreement (`round-review`, `review-cli`, triage, discussion, `settle`, the compiled list, answers, checks, caps and `decide`), and the landing (`land`, then a conflict or red round and its one check after agreement). Each long command is a `bgjob` job, waited for by `wait`, one wait a message. Past the fixer limit a fresh fixer makes each round's fixes and the owner waits for its `fixer-<n>.md` by `await-file`, never on the Agent call; at the hand-back limit it hands back `more` with `next:`.
- **Its PRs.** The state lists a new step's PRs only once the session agent records the owner's hand-back, so the owner gives them to every call that takes them: `--prs` to `round`, `round-review`, `round-count`, `review-cli`, `fixer-check` and `clean`, `--pr <the step's first PR>` to `decide`, and `--set prs=` to a reviewer's or fixer's `brief`.
- **A stop.** The harness refuses the session agent a TaskStop of an owner, so a session agent's message that starts `stop:` makes the owner stop itself: it hands back again only a `handback.md` it wrote itself, newer than its own brief, and never a predecessor's recorded one.
- **The lint.** A unit test in `crates/larch-core/src/implement_epic/brief.rs` lints every brief under `references/v2/` by its role: the required sentences, the owner's clone-call sentence, no level-4 brief asking for an agent, no session agent's or owner's brief telling its agent to stop an owner or an agent by TaskStop, and an owner that waits for its fixer by `await-file`, never on the Agent call. A test in `larch-cli` fails a brief under `references/v2/` that names a verb `larch implement-epic --help` doesn't list, and an owner's brief that names a verb writing the state tables (`set`, `step`, `record` and the like).
- **The hand-back.** The brief's form has the keys of [The owner's hand-back](#the-owners-hand-back) in its order, `mr` written with each PR's project (`<owner>/<repo>#<n>`), and notes go in the step log, never in the hand-back.
- **The scripted owner.** A `larch-cli` test (`tests/scripted_owner.rs`) follows the brief in order on both fake forges, each step a command line of the verbs: a new step implemented in a clone, its pipeline, risk and panel, a fake Codex's and Cursor's review, triage with one contested item, its discussion, the compiled list, one fix, its check, `land`, and `clean` of the step's clones. Its `merged` hand-back records, and every round file is on the PR. The same step past the fixer limit at its first fix gives the round to a fixer and checks its `fixer-1.md` with `fixer-check` before anything is handed back; past the hand-back limit it hands back `more` with `next:`, and the successor's brief starts at that phase.

## The loop driver under protocol 2

Under protocol 2 (#9209) the loop driver follows `references/v2/driver.md`. `SKILL.md`'s procedure stays version 58's for a loop pinned to 1, with one branch after Step 1's `loop-start`: when it printed a `protocol 2` line, the loop driver reads `driver.md` whole, follows it from its step 1's report until the loop ends, and returns to `SKILL.md` for Step 4. Under protocol 1 `loop-start` prints version 58's eight lines and no `protocol` line, so a version-58 loop never takes the branch. A loop driver keeps the text it read first for the whole loop.

- **Arguments.** `/implement-epic <epic> [<continuation file>] [--limit <n>]`. `SKILL.md` Step 1 parses `--limit <n>` anywhere after the epic and passes it to `loop-start --limit <n>` with the continuation file on the first pass only; later passes give the epic alone. A refused `--limit` ([A limited run](#a-limited-run)) stops the loop driver, as any refused `loop-start` does.
- **Model and context.** The loop driver runs on Sonnet; on another model it says so to the operator once and goes on. It runs `loop-start`, `loop-end`, `loop-answer`, `loop-grant`, `loop-hold` and a `raise` line's command, each alone, and reads their output and one hand-back a session, never a state table, a diff or a log. Only a refusal of `loop-start` or `loop-end` ends the loop; a refusal of `loop-answer`, `loop-grant` or `loop-hold` is relayed to the operator, and the loop goes on.
- **Each start.** It reports `session` and `id`, `continuation`, `answers`, `limit` and `tripwire` when not `none`, `steps`, `spend`, `skill` when it says `older than the run's` or `stale`, each `panel` line (that reviewer CLI is out and the run goes on without it), and the `migration` line and each `migration warning:` line of a run moved from version 58. It reports a refused first start of a new loop, when neither Codex nor Cursor can review, with what to install or log in to.
- **Each end.** It acts on `loop-end`'s first line ([The loop's ledger](#the-loops-ledger)): it relays a `start`'s report and starts the next session; puts an `ask`'s questions one at a time; relays a stop with its `resume` line, after a tripwire stop with the `tripped` and `raise` lines and the advice to raise the limit above the average a new session starts from; relays a `limit` end with its `resume` line and the limited run's cost table; and prints a `done` end's summary and cost table for the operator to post. A `resume` line's `--limit <left>` is relayed with it.
- **Lift and hold.** A question bound to a PR at its agreed head (`(lift <PR> at <head>)` in its text) offers "lift" and "hold". Its answer is recorded with `loop-answer --grant lift` only when the operator's answer is the choice "lift" alone, and `--grant hold` for any other answer ([Questions and answers](#questions-and-answers)). A question naming `carry: <file>` shows that file's first line and the range-diff's pairs that are not `=`.
- **The operator's words.** A rule, a step to add or an answer given while a session runs goes to the session agent under way, verbatim, by SendMessage; an answer is recorded with `loop-answer` first. A mid-session answer to a bound lift question (`(lift <PR> at <head>)` in its text, or a plain `loop-answer` refused as bound) is recorded with `--grant lift` or `--grant hold`, as between sessions. A tripwire limit (`raise to $40`) goes to the session agent, which runs `tripwire --run <run> --set <dollars>`, or after a tripwire stop the loop driver runs the `raise` line's command with those dollars. A standing grant is recorded verbatim with `loop-grant`, and a hold with `loop-hold` ([The operator's standing grant](#the-operators-standing-grant)); when the grant's words name no project, the loop driver asks once which, and records `<grant> / <answer>` as the words.
- **Notices.** The notice of an owner's fixer (described `<step> fix` or `<step> fix <n>`) reaches the loop driver, not the owner, by Claude Code's routing. The owner waits for its fixer on `fixer-<n>.md` with `await-file`, so the notice carries nothing the owner needs, and the loop driver drops it, as it drops any other notice that carries no report. Under either protocol, Claude Code routes every such notice, including the "waiting on background work" notice of an agent that ends its turn to wait, to the loop driver; this replaces the "session agent" wording of §12 and the "starter" wording of §13 in [Version 58 contract (protocol 1)](#version-58-contract-protocol-1), which keeps version 58's text. A report from any other agent below the session agent, such as a skill step's sub-agent whose parent agent ended, goes to the session agent under way, verbatim.
- **The checks.** A unit test in `crates/larch-core/src/implement_epic/brief.rs` lints `driver.md` as a session's brief: the no-decision and timeout sentences, and no clause naming TaskStop. A `larch-cli` test runs each command `driver.md` names through its clap definition. A scripted loop driver (`tests/scripted_driver.rs`) follows `SKILL.md` and `driver.md` on both fake forges: a protocol-2 start is reported with exactly the lines above; a protocol-1 loop prints version 58's eight lines and starts with no `references/v2/` in the plugin; `--limit 3` under protocol 1 stops it; a lift question answered "lift" records `lift` and one answered "Lift only after I confirm" records `hold`; a mid-session "lift" to a bound question, refused with no `--grant`, is relayed with the loop going on and recorded with `--grant lift`; a grant naming no project gets one follow-up; and a tripwire, limit, limited stop and done end are relayed with their lines.

## The session agent under protocol 2

Under protocol 2 (#9208) the session agent's brief is `references/v2/session.md`, which `loop-start` fills for a loop pinned to protocol 2. A loop pinned to 1 gets version 58's `references/session.md`, filled as before. The session agent drives one session on Opus and reports to nobody while it works: what the operator should know goes into the epic and into its hand-back, and a message from the loop driver is the operator's, written into the epic as a rule at once.

- **What the brief says.** For each line the scheduler, the watcher and the recorder print, it says what the session agent does: start an owner (`<step> own`, a successor `<step> own <k>`) or a skill agent, record a hand-back and act on its `next`, file a split's parts, land what no owner landed, keep the waiting list, run work outside any step, checkpoint, and end with one verdict. It also says why each rule keeps a run cheap: no agent is resumed, long output goes to files read by range, and the session agent reads one hand-back a step and never a diff, a log or a transcript.
- **A late owner.** The harness refuses a session agent's TaskStop of an owner, so the session agent sends the owner a message that starts `stop:` and gives it 10 more minutes. It starts no successor while the first owner's call runs, so two owners never share a branch. A second deadline passed with no hand-back stops the step's jobs and asks the operator, by a question row holding the step, to stop the owner.
- **The end-of-session sweep.** Once no background command runs, `stop-jobs --run <run>` stops every job an owner left, and each `unanswered` line is an anomaly named in the hand-back.
- **The scripted session.** A `larch-cli` test (`tests/scripted_session.rs`) follows the brief on both fake forges, each step a command line of the verbs. A late owner is asked to stop and its `more` recorded, with no second owner while its call runs. A reply with no file is recorded in form; one out of form, with a fixer that may still push, gets a successor `--why stale` once the fixer's file is there. A `stuck split` hand-back ends with the parts filed once each and a successor on part 1, and a `left:` appended to the step's note keeps the split, so `close` still waits for part 2. A step in review gets an owner at its round with no `step start`, which refuses it. An owner's agreed hand-back whose landing left an approval lifted records `landing blocked left-lifted …` before `next agreed`, and the brief winds the session down `blocked` on it. A pass's checkpoint before its Agent calls that prints `approvals left …` refuses the continuation while the pass's steps are still running, and once each is given up, a review owner's too, the continuation passes, with the review step still in `review` and `next` giving it a review owner. A pass's checkpoint before its Agent calls that exits 3 (the tripwire) ends the same way, and an owner under way whose reply is out of form gets no successor: given up, it leaves the running list, stays `doing` with its PR, and its next owner's brief goes on at the PR's branch, and the continuation passes. A step briefed but given up before its Agent call stays `doing` too, but a skill step given up at a limited run's launch checkpoint goes back to `todo`, and the next session's pass prints `start <step> skill` for it, its count unchanged. A skill step whose first agent handed back `finished: no` and whose finish agent was briefed, then given up, stays `doing`, and the next session's pass prints `close <step>`, on which a finish agent is briefed, not a new first agent. In a drain, an owner late again whose stop question is unanswered, and a review owner whose `record` is refused `blocked no review of <head>`, each keep the continuation refused until their step is given up; the first stays held by its question with no successor, the second stays in `review`, and the drain reaches `drain 0`. The late owner's step stays `doing` with no PR recorded as well: its successor's brief looks for an open PR and branch of the issue rather than starting at the default branch, and the stopped owner's late `agreed` hand-back, naming its PR, records. Under protocol 1, `step give-up` sends a step `doing` with a PR and one in review to `todo` and refuses an agreed one, as version 58 did. A rule note with double quotes and a `'`, filled into the brief's single-quoted note-append form, reaches `set` through `/bin/sh` as one word. A test in `tests/reply_left.rs` plays a job that outlives its KILL: the sweep prints `stopped <step> <job>` for a job stopped and `unanswered <step> <job> <pid>` for that one.
- **The checks.** A unit test in `crates/larch-core/src/implement_epic/brief.rs` fails a session or owner brief with a clause that names TaskStop, and a session brief with a clause that waits or runs a command in the background, unless the clause is one of the few negated ones the shipped briefs say (`ALLOWED_CLAUSES`). No `no`, `not` or modifier in any other clause excuses it, so rewording one of those sentences means rewording the list too. A test in `larch-cli` fails a brief under `references/v2/` that names a verb `larch implement-epic --help` doesn't list, and a session brief whose code span runs a command its agent can't run as written. A span runs a command when it holds `implement-epic <verb>` or `bgjob <verb>`, or starts with a verb, and the verb's next word is a `--` flag. Its words, a placeholder or a double- or single-quoted string one word (`'\''` a `'` inside single quotes), go to the verb's clap definition with every value taken as a string, so a missing required flag, positional or one-of flag (`brief --step` or `--work`) fails it. A `bgjob start` names `--step`, `--tmpdir` and `--budget-s`, a `bgjob wait` `--step` and `--tmpdir`, and `larch.sh` is written `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh"`.

## Context tiers and the next phase

Under protocol 2 (#9170) a step owner's context is read against two limits. Under protocol 1, `context` and `brief` behave as version 58's, and neither limit is read, so a malformed one fails no protocol-1 verb.

- **The reading.** The context is the last request's input plus cache read plus cache write tokens. A step owner (description `<step> own` or `<step> own <k>`, `k` a whole number) reads `go-on` below `FIXER_CONTEXT`, `fixer` at it or over, and `hand-back` at `HANDBACK_CONTEXT` or over. Any other description keeps the two verdicts against `CONTEXT`, and `--driver` is unchanged. A fixer limit not below the hand-back limit, or a value that is not a whole number above 0, is refused.
- **`context --run <run> --step <step>`** measures the step's owner with no description given: among the agents of the run's transcript described `<step> own` or `<step> own <k>`, the newest by its first request. When the transcript holds the run's own session agent (the newest described `session <n>`, `<n>` from `<run>/session`, the agent `checkpoint` measures), only the agents it started count, so an earlier session's owner of the same step is never read. It prints `<verdict> <tokens> <requests> <description>` and logs the step's note `context <verdict> <tokens> <requests>: <description>`. With no owner it exits 1, `no owner of step <step> in this session`. `--description` stays accepted and prints `<verdict> <tokens> <requests>`, logging nothing. Under protocol 1, `--step` is refused.
- **`wait --run <run> --step <step> --job <name>`** is the owner's foreground wait. It runs one `bgjob wait --step <name>` with the step directory as its tmpdir and `AWAIT_SECONDS` as its limit, and prints its output and exit code unchanged. At the job's first wait it first prints `context <verdict> <tokens> <requests> <description>`, logged as `context --step` logs it, and keeps it in `<step dir>/<name>.context`, so no later wait of that job prints it again. A reading that fails prints `context unread: <why>`, and the wait goes on. Under protocol 1 it is refused.
- **When the owner reads.** It calls `context --step` after each commit it pushes while implementing, before it logs the risk, before each triage, and before each round's fix, and it reads the free line at each wait, acting on it once the call or wait in hand has finished. At `hand-back` it finishes the call or fix in hand (files written and posted, commits pushed, the PR's **What is left** current) and hands back `more` with `next:`. The `context hand-back` note is the record of why; the owner logs no other note whose text starts with the word `context`.
- **The next phase.** A `more` hand-back names the phase its successor starts at: `implement <the part of the implementation left>`, `first review`, `round <n> triage`, `round <n> fix` or `round <n> check`. Each but `implement` may carry advice after a space, `(<advice>)`, or after a colon, `: <advice>`: the phase ends at whichever separator comes first, the advice is not blank, and the parenthesis must close. `implement`'s text is taken whole. A round is digits above 0 once leading zeros are dropped, kept without them (`round 03 fix` is `round 3 fix`). Anything else is no phase.
- **The `next-phase` file.** When a hand-back is recorded (its `next:` key, [below](#the-owners-hand-back)), a `more` with a phase writes `<step dir>/next-phase`, the phase on line 1 and the advice, if any, on line 2; any other hand-back removes it.
- **The successor's start line.** `brief --role owner --why more` with a `next-phase` file writes `{{start_line}}` from it, and refuses a `--set start_line`. With `--why stale` the file counts only when it is newer than every other owner's brief in the step directory. `<PRs>` and `<heads>` are the step's row's, `<dir>` its step directory:
  - `implement`: `Your predecessor handed back more while implementing, with this left: <text>. Go on from its work: in a clone at the branches of PR <PRs> (clone --prs), its description's What is left and git log read first; implement what is left.` With no PR recorded, the second sentence is `Go on from its work: look on the forge for an open PR of the issue and its branch, and go on at that branch, its What is left and git log read first; with none, as for a new step.`
  - `first review`: `Your predecessor handed back more with the implementation done, before the first review: PR <PRs> at <heads> is ready. Wait for its CI where your log has no green CI line for that head, set its risk where your log has no risk line, then the first review.`
  - `round <n> triage`: `The step is in review, at round <n>, its triage next, from its first missing file: a missing reviewer's findings first (only the missing reviewers' calls): your predecessor handed back more there. Its files are in <dir>, PR <PRs> at <heads>.`
  - `round <n> fix`: as triage, its middle `its fix next, on <dir>/findings-<n>.md: a fix pushed with no answers file is answered from the branch's commits; then its answers and its CI, then the check still due: this round's for a review's or a check's findings; for a red CI round, which has no check of its own, the last other round's, or with none the first review; after agreement, a red CI's or a conflict's round gets its one check`.
  - `round <n> check`: as triage, its middle `its check next, of the fixes answered in <dir>/answers-<n>.md: its CI at that head where your log has no green CI line for it, then the check`.

  Then, after a space, `Its advice: <advice>` where there is advice. Without a `next-phase` file the start line comes from the step's state, as under protocol 1, except that an agreed step that went red or into conflict names its round's fix rather than a fixer.
- **Reasons.** `--why` is `<word>[ <free words>]`, the word one of `more stale stuck answered conflict red session other`; a word followed by a colon is refused with `write the word alone: --why <word> <rest>`. A reason is required when the owner has a predecessor: a step past `todo`, another owner's brief in the step directory, or a log line other than the operator's `ask` and `answer`. It is logged whole as the note `own <n>: <reason>`. A first owner with no reason logs no `own` note. The owner's number is one more than the highest that the step's `own` lines, its `own` notes, and its owner briefs (`brief-own.md` is 1, `brief-own-<n>.md` is `n`) record.

## The fixer past the limit

Under protocol 2 (#9175) an owner whose context has passed the fixer limit hands each round's fixes to a fresh fixer, the only agent below an owner. Past 150,000 tokens a round's fixes cost more in the owner, which re-reads its whole context at every turn, than in a fresh agent whose few lines of hand-back alone enter the owner's context. The owner keeps every decision: which findings it answers `later` or `disputed` is its argument with the panel, written down before the fixer starts. Under protocol 1, `brief --role fixer` and the fixer's flow are version 58's: a fixer every round, answers checked by counts, and `await-file` and `fixer-check` are refused.

- **When.** `brief --role fixer --number <n>` refuses unless the step's newest `context` reading logged after its newest `own <k>:` line (version 58's line or protocol 2's note) says `fixer`, or `hand-back` for the call in hand. Below the limit a fixer costs a fresh context for nothing and loses what the owner knows. A conflict that the table-row merge (`rows`) resolves whole needs no fixer, past the limit too.
- **The decisions file.** `<step dir>/decisions-<n>.md`, `n` the round of `findings-<n>.md` the fixer answers, has one heading per finding the owner answers other than `fixed`: `## <m>. later: <why>` or `## <m>. disputed: <why>`, and is empty when there is none. The brief refuses a missing file, a heading that names no finding of `findings-<n>.md` or a finding twice, a heading of neither form or with a blank why, and decisions that break the rules of [Answers and decisions](#answers-and-decisions). The owner posts the file on the step's first PR with the round files.
- **The fixer's brief.** Its template is `references/v2/fix.md` ([The reviewers' and fixer's briefs](#the-reviewers-and-fixers-briefs)). Its description is `<step> fix <n>` (`<step> fix` for round 1, as every description leaves out its first number); it is a new agent, never resumed, `general-purpose`, on Opus. It gets an empty clone directory of its own, `clones/fix-<k>` in the step directory, from `brief`, and clones the PRs' project there itself; it also gets the `pr` lines, the findings file and the decisions file, and starts no agent: the level-4 lint covers every brief under `references/v2/`, a fixer's included. The brief is `brief-fix-<n>.md`. At most one new fixer replaces a failed one in a round, its brief `brief-fix-<n>-2.md`; a third `<step> fix <n>` brief is refused, and the owner corrects a refused answers file itself, from the fixer's hand-back and the branches' `git log`.
- **The fixer's hand-back file** `<step dir>/fixer-<n>.md` is written first under the clone's `.git/scratch/` and then moved onto its name in one rename, as the fixer's last act, since a file written in place can be read half-written:

  ```text
  round: <n>
  head: <each PR's head after its push, 40 hex digits, or - for a PR merged already; comma-separated in the PRs' order>
  answers: <step dir>/candidate-answers-<n>.md fixed <n> disputed <n> later <n>
  changed: <what it changed, in a line>
  checks: <each check it ran and its result, ;-separated, or none>
  ```

- **`await-file --run <run> --step <step> --file <step dir>/fixer-<n>.md [--ended]`** is the owner's foreground wait for that file, one wait per message, the Bash tool's timeout at 170000. The fixer's Agent call returns at once, with the fixer in the background, so the owner waits for a file instead of a notice. It looks at once, then every `AWAIT_POLL` seconds, for at most `AWAIT_SECONDS`. Present: it prints the file whole, then `await: exit 0`. Absent at the end: the one line `await: running`, and the owner waits again with no read in between. It touches nothing in the step directory while waiting, so a fixer that stalls leaves the step still and the watcher wakes the session for its owner; the fixer's own log notes and pushes are the step's progress. On its first call for a file it first prints the owner's context line, as `wait` does, and keeps `<file>.context` so no later wait prints it again. `--ended` (the fixer's hand-back message or the notice of its end was read before any wait printed the file) looks once: present, as above; absent, it logs `handback: fix <n>: ended with no file`, prints `await: fix <n>: ended with no file` and exits 1: the fixer failed. A file outside the step directory, or not named `fixer-<n>.md`, is refused. Once the file is printed, the fixer's hand-back message and its end's notice carry no decision and get no tool call.
- **`fixer-check --run <run> --step <step> --round <n> [--prs <PRs>]`** reads `fixer-<n>.md` and refuses a file out of the form above, a `round` other than `n`, a head count other than the step's PR count (the state's PRs, else `--prs`'s for a new step the state lists none of yet), or a short head. It then runs the answers check of [Answers and decisions](#answers-and-decisions) on the candidate with the counts the file gives, `findings-<n>.md` and `decisions-<n>.md`: every finding answered once, the counts matching, each answer that is not `fixed` exactly the decision for its finding, and each decision answered as decided, so a fixer that swapped two answers with the counts unchanged is refused. On success it logs `handback: fix <n> <heads> fixed <n> disputed <n> later <n>` once, renames the candidate to `answers-<n>.md` (refusing when an `answers-<n>.md` with other content is there), and prints `answers <path>` and `heads <heads>`; the owner posts the answers and takes those heads for the round's CI and check. Run again after a success, it checks `answers-<n>.md` and prints the same. On a refusal it prints every fault, exits 1, and renames nothing.
- **After it.** The owner's clone is behind the fixer's pushes: the owner pulls before it reads a branch again. The owner reads the fixer's hand-back alone, never its diff. It never hands back `more` while its fixer runs, since its successor would be a second owner on the branch: it waits the fixer out, then hands back.

## The reviewers' and fixer's briefs

Under protocol 2 (#9192) every reviewer of a panel, from any vendor, reads the same brief for its role, judges by the same rules, and answers in a form `review-cli` checks. The three reviewer CLIs' briefs and the fixer's live under `skills/implement-epic/references/v2/`. Under protocol 1, `brief` fills today's `reviewer.md`, `checker.md` and `fixer.md` unchanged, and refuses `--reviewer` and `--role discuss`.

**Filling.** The owner fills a reviewer's brief with `brief --run <run> --step <step> --role review|discuss|check --reviewer <codex|cursor|opus|fable> --number <n> --template <references/v2/…>` and passes the file to `review-cli --brief`; the fixer's is `brief --role fixer --number <n>` with `references/v2/fix.md` ([The fixer past the limit](#the-fixer-past-the-limit)).

- **Description and file.** A reviewer's brief is described `<step> review|discuss|check <reviewer>` and written to `brief-<role>-<reviewer>-<round>.md` in the step directory, and `brief` prints only its `brief` and `description` lines, since `review-cli --brief` runs it with the reviewer's pinned model and no Agent call does; the fixer's is `<step> fix <n>` in `brief-fix-<n>.md`, with the `model opus` and `prompt` lines of an Agent call.
- **The round.** A review's `{{round}}` is `--number`. A vote's is `<n>-<k>`: `k` is 2 once the thread `discuss-<n>-2.md` is written, else 1 with `discuss-<n>-1.md`, and with no thread the brief is refused. A check's `{{round}}` is `--number`, the round of the findings checked, and its `{{next}}` is the check's own round: the step's largest round file or reservation, which the owner reserves with `round-review` (or `round` after agreement) before the brief; one not past `--number` is refused.
- **Placeholders**, besides today's: `{{issue_url}}`, the issue's URL; `{{pr_lines}}`, one line per PR, ``- <PR>: branch `<branch>` into `<target>` at <head>``, the head `-` and `, merged` for a merged PR, read from the forge for the step's PRs or `--set prs`'s; `{{note_line}}`, a paragraph `**The step's note**: <note>`, then any context the owner gives with `--context-file` as sentences after it (what moved on the default branch, what the PR stacks on, a `slow` job from the CI wait), left out with no note and no context; and `{{reformat_line}}`, the paths rule under a note that starts `reformat:`, else nothing.
- **Refusals** (exit 1, nothing written): a reviewer's brief without `--reviewer` or `--number`, or with a reviewer that is no panel CLI; `--reviewer` for any other role or under protocol 1; `--role discuss` under protocol 1; a vote with no thread; a check whose round is not reserved; a step with no issue or no PR; an issue or PR the forge cannot read.

**What each brief says.**

- **`review.md`**: the PRs implement the issue, whose staged text (comments included, a later decision over an earlier) is the spec; the reader is one reviewer of a panel whose contested findings the panel votes on, and the PRs merge on that agreement. It reads only what is staged (`issue.md`, `pr-<i>.md`, `diff-<i>.patch`, `heads`) and the clone: the issue first, then the repo's `AGENTS.md`, `CLAUDE.md` and `CONTRIBUTING.md`, then each diff; it runs no `gh` or `glab`, reaches no network, writes no file and runs nothing CI runs. It judges against the Done-when, each rule the diff touches, every case the code can meet, whether the tests would fail if it were wrong, whether the docs moved, and whether it stays inside the issue; a finding blocks when the PRs must not merge with it, and a `slow` job in the note line blocks unless the PR's description justifies it.
- **`discuss.md`**: the reader votes in discussion round `<n>-<k>`, reading `thread.md` whole first, then the issue, then the code each item names, under the same limits; every item on its merits, the owner's reasons weighed as any other party's; the ballots, the fix ids it may amend, which fix wins, and each ballot's `severity:` line.
- **`check.md`**: the findings were settled, so the reader judges whether each fix does what was settled, not whether the finding stands. It reads `findings.md`, `answers.md` and the fix patches first, and the whole diff only where a fix reaches into it; it judges a `fixed`, `later` and `disputed` answer, a conflict's resolution, and a failed job's `disputed` by its quoted log line; a new finding is only for what the fix broke, numbered past `highest`.
- **`fix.md`**: fix what was settled and nothing else, from `findings-<n>.md` and the owner's `decisions-<n>.md`; the fix on the branch of the PR whose change it fixes, merged up into each stacked branch above; the nearest change when the code moved; a conflict merged, never a history rewrite; a failed job fixed from its log, or `disputed` with the log line; the repo's checks, each check and push logged as a `note`; answers into `candidate-answers-<n>.md`, checked with `check-worker --kind answers` until they pass; the hand-back lines written under the clone's `.git/scratch/` and moved whole onto `fixer-<n>.md`. It stops only what it started, by its own handle, never by a name or a pattern (`pkill`, `killall`, `kill $(pgrep …)`), since every agent of the run shares the machine. It carries the sentences of every level-4 brief, the clone-call sentence among them, and says the fixer has no Agent tool.

**Answer forms.** Each reviewer CLI's brief ends with its answer form between the lines `<<<IMPLEMENT-EPIC-ANSWER` and `IMPLEMENT-EPIC-ANSWER>>>`, as [Reviewer calls: the answer](#reviewer-calls-the-answer) checks it: a review's numbered findings or `result: none` and `blocking: <b>   not blocking: <nb>`; a vote's ballots and `keep: <a>   drop: <b>   amend: <c>`; a check's `settled:` and `later:`, its open findings ending `(open after round <n>)` and new ones ending `(new)`, and the counts line.

**Under a `reformat:` note.** The PR is a formatter's output plus the paths the note names. `review.md` and `check.md` say the staged diffs and fix patches hold those paths alone (staged with `--paths`), the rest as counts in `diff-<i>.stat`, and no one reads the formatter's part. `fix.md` says to read and change only those paths beyond the formatters, to take the default branch's side of a conflict in any other path (`git checkout --theirs -- <path>`), then run the issue's `reformat` formatters as they are and commit their output unread, and never to run `git diff` or `git show` on the rest.

**The lint.** A unit test in `brief.rs` lints all four: no text asks for an agent; `fix.md` carries the no-decision, heredoc, timeout and clone-call sentences and `You have no Agent tool`; each reviewer CLI's brief carries its answer markers and form verbatim, and a copy without them fails. Each form, copied into an answer with the staged heads, passes `review-cli`'s check for its role. The three reviewer CLIs' briefs name no forge tool but to forbid `gh` and `glab`, so they read the same on GitHub and GitLab; `fix.md` names `gh` only in its required clone-call sentence.

## Plan drafting under protocol 2

Under protocol 2 (#9164) drafting and adding steps follow these rules. Under protocol 1, `draft`, `add`, and `brief` behave as version 58's.

- **The plan, shown before it is written.** `larch implement-epic show --run <run>` prints the plan table and the state block exactly as the next checkpoint renders them, under either protocol, so the session agent reads a drafted plan before it goes on. It reads only the run directory: the state, waiting, found and moved tables and the run's `epic.md` (the body `start-run` read, replaced by each confirmed checkpoint's, both unfolded). It never calls the forge and writes nothing. It prints the plan table (`| Step | Status | Issue | Blocked by | What |`), one empty line, then the state block: under protocol 2 its writer line, `Protocol: 2` and version lines first. Dropped steps are left out. Each row comes after the rows of its blockers, `<step>:agreed` read as `<step>` (the checkpoint places rows the same way), otherwise in table order. A row keeps the What the `epic.md` plan already gives it, a finished row folded into a part included; any other row shows its note followed by a space and `(the note: no title yet)`, because the title is the checkpoint's to fetch. A run with no `epic.md` is shown as if the epic had no Plan table yet. When the steps wait for each other in a cycle, `show` exits 1 with `show: the steps wait for each other in a cycle` on stderr. `show` and the checkpoint share one rendering function, so what `show` prints is what reaches the epic, before any overflow parts are folded out.
- **Finished steps and chores.** `draft` still lists `chore-child <issue>` for each child marked as a chore, and still faults a non-chore step on a marked issue and a chore step on an unmarked one. A step that is `done` or `dropped` is exempt from both faults, because an epic worked by hand before the run may have finished such a step under another kind.
- **Chores guarded mid-run.** `add --issue <issue>` reads that one issue from the forge and refuses, with the table unchanged and exit 1, a non-chore step on a chore-marked issue (`add refused: step <step> is no chore, and its issue <issue> is marked one: add it as --kind chore`), a chore step on an unmarked issue (`add refused: step <step> is a chore, and its issue <issue> is not marked one`), and an issue it can't read (`add refused: can't read <issue>: <why>`). `add` without `--issue` makes no forge call.
- **The size, into the brief.** `brief --size '<words>'` puts the line `size: <words>` first in the text filled into `{{context}}`. `<words>` are the epic's plan's own words for the size of its steps or of this step, such as `400 changed lines`: one line, with no tab and no `|`, or `brief` is refused and writes no brief. The session agent passes it to every owner brief of a step whose plan states a size, successors included. Without `--size` no `size:` line is written, and the owner splits nothing. A step whose note already says `split: part <i> of ...` is one part of a split and is not split again; `brief` doesn't check this. Under protocol 1, `brief` refuses `--size`.
- **A reformat with other work is two steps.** A step that needs a reformat and other work is drafted as two steps: the `reformat` step first, and the other step `blocked_by` it.
- **A part of an issue names the rest.** A step whose note or context names only part of its issue names, in that note, the step that holds the rest. That step is drafted with it on the same issue. When the owner hands back, its `left:` line names what it leaves, and that step takes it.
- **One repository per step.** A step's issue lies in one repository. An issue whose Done-when spans repositories gets one step per repository, through `split`.

`draft` can't see whether a step needs a reformat as well, or takes only part of its issue, so the last three rules aren't checked. Writing them down is the only guard.

## A split at a step's start

Under protocol 2 (#9165), an owner that finds at the start that its issue is over the plan's size (the `size:` line of its brief) splits it into parts and opens no PR. `split-start` records the split. Under protocol 1 it is refused (`split refused split-start is protocol 2's: this run is protocol 1`), and `step close` behaves as version 58's.

- **The owner's files.** In `<run>/steps/<step>/` the owner writes `split.md`, one block per part, then hands back verdict `escalate` with the line `stuck split <run>/steps/<step>/split.md`, counts 0, and `blocking` and `other` both `-`. It pushes no branch.

  ```markdown
  ## 1. <title of part 1>
  needs: -
  - <Done-when item, as the issue words it>

  ## 2. <title of part 2>
  needs: 1
  - <...>
  ```

  Text before the first heading is not read. For each part `i` from 2 up it also writes `part-<i>.md`, the body of that part's issue. Its first line is `Part <i> of #<n>, split at its start (over the plan's size: <estimate> against <size>)`, where `#<n>` is the step's issue number in its own project; the rest says what the part changes and gives its Done-when.
- **`split-start --run <run> --step <step>`.** It reads those files and the step directory's `split.tsv`, and checks everything before it writes anything. A fault prints `split refused <why>` on stdout and exits 1 with nothing posted, filed or changed: a step that is not an issue step, has no issue, or is not `doing` or `review` with no PR; no part heading, or fewer than 2 parts; headings not numbered `1`, `2`, ... in order (`## <n>. <title>`); a part with no `needs:` line or more than one; a `needs:` entry that is not a part number, or names its own part or a later one; part 1 needing anything; a part with no Done-when line (one starting with a dash and a space); a missing or empty `part-<i>.md`, or one whose first line is not the form above; a title with a tab or a `|`; a part's step name taken by a step that is not this split's own part (one `split.tsv` records with the same issue); a `split.tsv` row of a part `split.md` lacks; a note already marked by an earlier run that names other parts than `split.md` gives (`step <step>'s note names parts <steps>, but split.md gives parts <steps>`); a table the changes would break; and, when `split.md` was rewritten since an earlier run, the part whose title differs from its `split.tsv` row's issue (`part <i>'s title differs from its split.tsv row: <issue> is titled <title>`). Whether every Done-when item of the issue landed in some part is the owner's rule, since the issue is prose. On a refusal the session agent gives the split back to a successor owner (`--why stuck split`) to write again.
- **The comment.** `split.md` goes on the step's issue as a comment (a note on GitLab), followed by the marker line `<!-- implement-epic:split:<step> -->`, unless a comment of the run's own account already carries that marker. It prints `posted <issue>` or `posted already <issue>`.
- **The parts, each filed once**, in the file's order. Part `i` is step `<step>-p<i>`, its issue in the step's issue's project, titled with the part's heading text, its body `part-<i>.md` followed by the marker line `<!-- implement-epic:split:<step>:part-<i> -->`. Before filing it the command looks in `split.tsv` (`part issue step`, one row per part, written right after each filing), then for an open issue of the project with the part's title whose body carries the part's marker (`find_open_issue`, then `read_issue`), which covers a stop after the forge filed the issue and before its row was written. An open issue with the title and no marker is not the part. A part found either way is not filed again, and its missing row is written. Each part gets a found row once, `found_in` the step and `against` `none`, and is made a child of the epic as `found` does: a child-limit refusal sets `adopt` to `no: child limit` and comments on the epic once, any other failure leaves `adopt` at `-`, and the exit status stays 0. A part filed by an earlier run is adopted only when it is no child yet. It prints `part <i> <issue> <part step> filed`, `found` or `kept`, then any adoption line of `found`, space-separated.
- **The table**, in one validated save once every part has an issue. Each part's step the table lacks is added first (as `add --first`), kind `issue`, its `blocked_by` the steps its `needs:` names (part 1 is `<step>` itself), its `merge_after` a copy of `<step>`'s. Every other step whose `blocked_by` or `merge_after` names `<step>` or `<step>:agreed`, parts excluded, gets every part's step in that column in the same form, each once, so part 1's merge frees none of them early; each changed column prints `dependent <dependent> <column> <added steps>`. The step's note becomes `<its note>; split: part 1 of the split posted on <issue>; parts <part steps>; left: parts <part steps>` (without the leading note and its semicolon when the note is `-`), unless it already holds `split: part 1 of the split posted on <issue>`; it prints `noted <step>`. The last line is `split <step> <k> parts`, exit 0. The session agent then starts a successor owner on the step with `--why stuck split`, at the start of a new step. Every later owner brief carries the note, so the successor owns part 1 alone, splits nothing, and names the issue in its PR as "part of", never with a closing keyword.
- **The issue stays open.** Under protocol 2, `step close <step>` is refused while the note lists parts and any of them is neither `merged`, `done` nor `dropped` (a part the table lacks counts as not merged): `close refused: parts <steps> not merged`, with the table unchanged. Once `<step>` is `merged`, the scheduler prints `close <step>` without counting it as an act, because the note holds a `left:` part. When the last part merges, the session agent closes the step, which closes the issue.
- **Safe to run again.** A run again with the same files after a stop at any point ends in the same table, note, comments and issues as one run without a stop, and prints `posted already`, `kept` or `found` for what an earlier run did.
- **Both forges.** Comments, issue creation, the child link, `find_open_issue` and `read_issue` go through the run's forge interface. The child link is a sub-issue on GitHub and an epic child on GitLab.

## The owner's hand-back

Under protocol 2 (#9172), `record` reads the owner's `<step dir>/handback.md` in the form below. Under protocol 1 it reads version 58's 14 keys ([section 8.1](#81-owner-hand-back-20-lines-also-written-to-handbackmd)), accepts `disputed` and short SHAs, and records as before.

```text
step: <step>
verdict: merged | review-required | agreed | escalate | more | already-done
mr: <the step's PRs, comma-separated in order, or ->
head: <each PR's head, 40 hex digits, or - for a PR of the step merged already; or - alone>
merged: <each PR's merge commit, for merged; else ->
landing: <the landing's last line, for merged, review-required and an agreed it ended blocked; else ->
approvals: <an approvals line of the landing, its tabs as |; one line each, or none>
done_by: <the merged PR, or a line naming no PR, for already-done; else ->
red_after: <n>
risk: <easy|moderate|hard|risky> <reason>, or -
reviewers: <who reviewed, failed and substituted in each review and check>, or -
contested: <n>
settled: accepted <n> agreed <n> majority <n> tie <n> dropped <n>, or -
rounds: <n>
blocking: <n> or -
other: <n> or -
capped: <n>
decided_alone: <n>
escalate: <kind> <text>; one line each, or none
found: <text>; one line each, or none
next: <phase, for more>; else -
left: <what of the issue's Done-when the PRs leave undone>, or none
```

Lines are `<key>: <value>`; blank lines are skipped. Every single key is required. `approvals`, `escalate` and `found` may repeat, `none` meaning no line. `record` does not count lines. It checks the whole file first and changes nothing (state, lists, log, `next-phase` file, forge) on any of these:

- a line that is not `key: value`, an unknown key, a single key given twice, a missing key, or another step's hand-back;
- a count that is not a bare whole number: `red_after`, `rounds`, `capped`, `decided_alone` and `contested` on every verdict, `blocking` and `other` a number or `-` alone (a review the owner did not run). The refusal names the line and the form it wants, as in `"rounds: 0 (count failed)" is no number: want a bare number, 0 for none, and any explanation on an escalate line`. An annotation copied from the form, three spaces then `(`, is stripped first;
- a head that is not 40 lower-case hex digits or `-`: `want each PR's head as its 40 hex digits (git rev-parse of its branch), or - for one merged already`; heads not one per PR; a merge commit that is no SHA;
- an escalation of kind `disputed` (`a review item is never escalated: the step's panel decides it, then its owner`) or of any kind but `question`, `infra` and `stuck` (`stuck no-reviewer <why>` and `stuck split <file>` among them);
- `merged`, `review-required` or `agreed` without a PR, a head or a level of risk, or with an escalation; `blocking: -` on one of them for a step not already in `review`; `merged` without one merge commit per PR, none `-`; a `review-required` landing line that is not `review-required <one of the step's PRs> <why>`; an `agreed` landing line neither `-` nor starting `blocked`;
- an `escalate` with no escalation line;
- a `more` with `next: -` or a `next` that is no phase ([Context tiers and the next phase](#context-tiers-and-the-next-phase)), and any other verdict with `next` other than `-` (`next is a more hand-back's alone`);
- an `already-done` with no `done_by`, or with a PR, a head, a review, or an escalation; a `done_by` on any other verdict; a `done_by` that holds a PR's page (`/pull/<n>`, `/merge_requests/<n>`) or a `!<n>` without being a PR reference (`done_by is the merged PR alone, or a line naming no PR`);
- a `left` on `escalate` or `already-done`, or on a step with no issue;
- a `settled` that is not `-` or exactly the five pairs in that order; a `risk` that is not `-` or a level and a reason, or one below the level the step's note forces (`risk: hard` or `risk: risky`), as `log` refuses it; a blank `reviewers` or `left`.

Then it records the hand-back as [Recorded once, or not at all](#recorded-once-or-not-at-all) says: `mr` and `head` set (a head `-` keeps the row's head of that PR), `rounds`, `blocking`, `other` and `capped` never fewer than the row's, `decided_alone` set only above the row's (`-` read as 0), `red_after` added; the step moved as the verdict says. An `already-done` whose `done_by` is a PR moves the step `already-done` and notes and closes the issue. Any other `done_by` line is a Done-when that holds with no PR: the step moves `done` with that line as its why, which the issue's note carries, as `step done` does ([Child issues and the epic's end](#child-issues-and-the-epics-end)). A `more` writes the `next-phase` file and any other verdict removes it. A `left` on a `more` is ignored, since `next` carries the work left; the step's log gets the note `left ignored on a more, its next carrying the work left: <text>` once. `risk`, `reviewers`, `contested`, `settled`, `approvals` and `left` are not state columns: they stay in the hand-back file.

### Recorded once, or not at all

Under protocol 2 (#9173), `record` records a hand-back once, whole, or leaves a clear remainder for a run again. Under protocol 1 it records in one operation, as version 58 does, and any failure exits 1.

- **One record at a time.** `record` holds the step's `<step dir>/record.lock` for the whole pass, waiting up to 120 s for another `record` of the step, so the watcher's path and the reply's path never record one hand-back at once. Each move that changes the run's own files, and what adds to the state at the end, reads `state.tsv`, the run's lists and `waiting.tsv` afresh and saves them at once under the run's `state.lock`, held for that move alone, so a `record` of another step made meanwhile is kept.
- **Replay.** Before any check of the state, `record` compares `handback.md` with the last line of `<step dir>/recorded.tsv`. With the same digest, and the file not written after that line's time, it changes nothing, keeps the deadline, prints `replay <step>: <file> was recorded whole at <when> (next <verdict>) and not written since: nothing changed, no line for the session again`, and exits 0. A successor's hand-back is written after the record, so it is recorded, even with its predecessor's text; a different text is told by its digest whatever its time.
- **Order.** After every check of the hand-back, `record` makes these moves in order, each from the state as it is at that moment, skipping a move the state already has, and saving each as it is made: the fields (never `red_after`); `doing` to `review` when a review ran; to `agreed` for `merged`, `review-required` and `agreed`; then to `merged` for `merged`, the approval row for `review-required`, or, for an `already-done`, its forge steps and then `already-done <PR>` or `done <why>`. Only once every move is made does it add `red_after` to the state's, then print the session's lines: `landed <project> <merge commit>` per PR for `merged`, `landing <line>` for an `agreed` that ended blocked, `approval <PR>` for a `review-required` (as `land-record` prints it, so an owner's landing gets its lift question too, #9398) unless its landing ends `lift withdrawn: <why>`, since a withdrawn lift keeps its approval row and asks no lift question, `escalate <kind> <text>` and `found <text>` per line, then `next <verdict>`, after the forge's `status` and `kept` lines. Last it appends the record line.
- **No forge for review, agreed and merged.** Their moves read and write the run's own files alone, so they are recorded whole while the forge is down. The forge is called for an `already-done`, and for the [reviewed gate](#the-reviewed-gate) before `agreed` only when the step's files leave it open.
- **An `already-done`'s forge steps.** For `done_by: <PR>`: read the PR and require it merged, post the note on the issue, then set the issue's status, which closes it once every step sharing it is finished. For `done <why>`: log `note: done with no PR: <why>` once, post the note, set the status. The note's first line is the hidden marker `<!-- implement-epic:<step>:done -->`, and the note is posted only when no comment of the run's account carries it, so a run again posts it once. The closing move is checked first, so a step with a PR of its own is refused before any forge call.
- **A forge failure** (denied, not found, rejected, conflict, timeout, any other) leaves that move and every later one unmade and adds nothing. `record` removes the deadline, so the watcher no longer counts the owner as under way, writes the line below to `<step dir>/unrecorded`, prints it, and exits 3:

  ```text
  unrecorded <step>: recorded <what was made>, the deadline off; left <the moves left>, then what adds to the state and the session's lines (<the failure>): run record again on this hand-back at the next checkpoint
  ```

  A run again on that hand-back skips the moves made, makes the rest, adds `red_after` once, prints the session's lines once, and removes the `unrecorded` file. Under protocol 2 `checkpoint` prints `unrecorded <step>` for each step with an `unrecorded` file.
- **A refusal** (a move the state machine refuses, an `already-done` by a PR not merged, an `already-done` on a step with a PR recorded) prints its reason, keeps the moves made before it and the deadline, writes no `unrecorded` file, and exits 1: no run again mends it. Exit 3 is the forge's, to run again; exit 1 is a refusal, to act on.
- **The record line.** `recorded.tsv` gets one tab-separated line per hand-back recorded whole: `<digest> <path> <verdict> <when>`, the digest being `<sha256>/<size>` of the file's bytes, the path the file's resolved path, and `when` UTC to the nanosecond (`2026-12-15T09:17:48.123456789Z`), so a successor's hand-back written in the same second as the record is still told apart.

### A reply with no file, leftover jobs, and what is left

Under protocol 2 (#9174), `record` also handles an owner's reply that came with no hand-back file, stops the jobs an owner left running, and links what a step leaves undone to the steps that hold it. Under protocol 1, `record` behaves as version 58 does, `--reply` and `--check` are refused, and so is `stop-jobs`.

- **A reply with no file.** `record --run <run> --step <step> --reply <file>` handles the result of the step's newest owner's Agent call (its brief the newest of `brief-own.md` and `brief-own-<n>.md`) when it came with no hand-back recorded. When `<step dir>/handback.md` is newer than that brief, it is recorded as any hand-back, a replay among the outcomes, and the reply is nothing more. Else the reply is checked by every check of the hand-back's keys and by the state's own checks of its PR and head, changing nothing. In form, `record` prints `form <step> <verdict>`, writes the reply unchanged as `handback.md`, and records it. Out of form, it prints `no-handback <step>: <the first refusal>` and records nothing. A launch's asynchronous acknowledgement (an Agent call that returns at once, its agent running on) is no reply and is never given to `record`.
- **The check alone.** `record --check` with the same arguments runs the form check alone: it prints `form <step> <verdict>`, or exits 1 with the refusal, and writes nothing.
- **The owner's fixers.** With the reply out of form, `record` reads the step's `log.md` for fixers still running: each `start` line naming `<step> fix <n>` with neither `<step dir>/fixer-<n>.md` nor, after it, a `handback: fix <n> …` line (`handback: fix <n>: ended with no file` among them). It prints `fixer <step> fix <n> may run` for each, and does nothing more: a fixer may still push to the branch, so the session follows its late-owner path. With none, it stops the owner's jobs, each with the note `stopped <job>: left running by an owner that returned with no hand-back`, removes the deadline, adds the anomaly `owner <description> returned with no hand-back: <why>` to the run's `anomalies.md`, and prints `successor <step> why=stale`: the session starts a successor at once, with no stop message and no question.
- **Leftover jobs.** Every protocol-2 `record` that is not a replay, `unrecorded` outcomes and refusals included, stops each `bgjob` job whose tmpdir is the step directory and whose child still runs, after its other lines. A refusal prints the stop's lines on stdout before its reason on stderr. It stops a job by its registry entry alone, never by a name or a pattern, since every agent of the run shares the machine: TERM to the job's process group, KILL to what is left of it 60 seconds on, at most 70 seconds in all, the jobs side by side. Each job stopped prints `stopped <step> <job>` and adds the note `stopped <job>: left running at the hand-back` to the step's `log.md` (a reply out of form with no fixer running notes its own reason, above). A job that outlives its KILL prints `unanswered <step> <job> <pid>`, which the session adds as an anomaly naming the job and the process for the operator. A job that ended meanwhile is left as it ended, with no line. Each signal is written to the job's `<job>.kill.log.jsonl` beside its output files.
- **The sweep.** `stop-jobs --run <run> [--step <step>]` makes the same stop for one step, or for every step directory of the run at once. The session runs it with no step at its end, whatever its verdict, and with the step when it gives up on an owner, so that nothing a session started outlives it. Its note gives its own reason, not the hand-back's: `stopped <job>: left running when the session ended` with no step, and `stopped <job>: left running by an owner the session gave up on` with one. It stops jobs only, never an agent: the harness refuses a session agent's stop of an owner, so the session asks the owner to stop by a message. With nothing to stop it prints nothing.
- **Who holds the rest.** On a `merged`, `review-required` or `agreed` hand-back with `left: <text>`, once every move is made, `record` finds the steps that hold the rest of the step's issue, in this order: the steps `<step dir>/left.tsv` records for this same text that are still issue steps of the state on the issue, in any status; else every other issue step on the issue not `merged`, `done` or `dropped`, in table order; else the split parts the step's note names after the word `parts` in a `split: …; parts <steps>` or `left: parts <steps>` entry, that the state has, in any status, since a merged part still holds its share.
- **What it prints and writes.** With steps found, `remainder linked <steps>`, the steps comma-separated. With none, `remainder add <new step> <issue> <step> the rest of <issue> after step <step>: <text>`, the new step being the first of `<step>-rest`, `<step>-rest2`, `<step>-rest3`, … that no step has; the session adds it with `add`, blocked by this step. Either way the step's note gets `left: <text>, in step <steps or new step>` after what it held, separated by a semicolon and a space, once: a note that already holds the entry is left alone. The line comes after `next <verdict>`. The text is written with tabs and line breaks as spaces, and a `|`, which no note may hold, as `/` in the note. `left.tsv` keeps one line `<text>\t<steps>` per text, replacing an earlier line of the same text, written when the hand-back is recorded whole, so the record of who holds the rest survives a note the session replaces.
- **On a replay.** After its one `replay` line, a replay prints the `remainder add` line again while no issue step of the state on the issue is the recorded target, no other step holds the rest and no split part does, so a session that broke before adding the step still adds it. When another issue's step has taken the recorded name since, the next free name is recorded in `left.tsv` first and printed.

## The continuation under protocol 2

Under protocol 2 (#9168), `continuation --run <run> --file <f>`, the checkpoint, and `loop-end`'s check of a hand-back's file check the continuation more strictly. Protocol 1 keeps version 58's check.

- **The form.** Markdown, at most 60 lines. The headings `#### Where the run stands`, `#### First` and `#### Instructions` each come once and in that order, each with at least one non-blank line under it (`none.` under Instructions when there are none). No non-blank line comes before the first heading. No heading is of level 1 to 3, and no `<!-- implement-epic:` or `<!-- larch:` marker appears.
- **A step's files** are named by their whole path: `<run root>/<run dir>/steps/<step>/<path in the step>`, or `<run root>/<run dir>/steps/<step>` for the whole directory, in backticks when it has a space. `<run root>` is the directory where larch makes this machine's run directories. Each `<step>` is a step of the state table, and no segment is `.` or `..`. Any `steps/<step>` word, and any `.patch` or `.bundle` word, that is not such a path fails, quoting the word and its line. A trailing `.`, `,`, `;`, `:`, `!`, `?` or `]` is not part of a path.
- **Held to its run.** When the file checked is in the run's directory, the check fails, naming every such step in one message: while a step on `running` is `doing` or `review`; when it leaves out a step that is `doing` or `review` and has a directory in the run (named by that directory's whole path); and when it leaves out a step whose replay record (`recorded.tsv`) changed after the run's `checkpointed` time, or after the run's start when no checkpoint has succeeded. The checkpoint writes `checkpointed` only after its body write is confirmed.
- **What it says.** For `blocked`, `tripwire` and `denied`, exactly what holds the run and what to do. For `limit`, that the run ended at its limit. It names each step under way that has a directory, and each step whose hand-back was recorded since the last checkpoint, by its whole path, so the next session carries its files.
- **`continuation-read --run <run> [--file <f>]`.** It takes the file given, checked as above, or with none the epic's continuation block as `start-run` read it. It writes it to `<run>/continued.md` and prints `continuation <run>/continued.md`, or `continuation none` when there is no file and no block. For each other run directory the continuation names steps under, in the order the text first names them, it carries first each file named outright, then each file under `<dir>/steps/<step>/`, subdirectories too, for a step named by its whole directory. A file the run already has is its own and is kept. Each copy keeps its modification time and is listed in `<run>/steps/<step>/carried`. It prints `carried <n> <dir>` per directory, `absent <dir>` for a directory not on this machine, `conflict <step>/<path> <dir>` for a file under two directories that differ (the first kept), and `missing <step>/<path> <dir>` for a file named outright that its directory lacks. The session agent logs each of the last three as an anomaly. A protocol-1 run carries nothing: the verb refuses it.
- **Where carried files may come from.** Only from a run directory beneath this machine's run root whose `run.tsv` names this run's epic and whose state table has the step. A directory with no `run.tsv` gives nothing. A symlink, in the path or among the files walked, and a directory that resolves outside the root refuse the whole read with `continuation-read refused <path>: <why>`, copying nothing. A file whose name begins with `.`, any `*.lock` or `*.pid`, `deadline`, `stopped`, `carried`, `cli-usage.tsv`, a work's `priced-rows`, `unrecorded-calls` and `calling`, `pid`, and a lift, binding or grant file (a name beginning `lift`, `binding` or `grant`) are never carried, even when named outright. Nor is anything under a step's `clones` directory (its workers' clones) or its `bgjob` directory (its jobs' status and lease files), named outright or walked. The step's `recorded.tsv` is carried only as far as its lines recorded before its run's `epic.md` (the epic copy each confirmed checkpoint replaces), and not at all when none is that old, so a hand-back whose recording never reached the epic is recorded again.
- **`ahead` lines.** After carrying, it prints `ahead <step> <state> <verdict> <file>` for each step named under another run directory whose `handback.md` is not in the step's replay record, whose state is not `merged`, `done` or `dropped`, and whose hand-back was written at or after the start of the session that wrote the epic's state block (its writer line, as `start-run` read it from the epic into the run's `epic-checkpoint`, with `--loop` or without; with no such line, every such hand-back counts). A hand-back that fails the hand-back rules prints `invalid <step> <why>` and is not replayed.
- **Replaying first.** Before the scheduler's first pass, the session agent records each `ahead` hand-back with `record`, acts on its lines as for any hand-back (an `unrecorded` line too), and then runs `next` again. When `record` refuses because the state has the step agreed at another head, the hand-back was agreed again after the step was taken back: the session agent runs `step review <step>`, then `record` again. The state block still governs. A continuation line the state contradicts is an anomaly and the state wins, except for a hand-back the state never recorded.

## Moving a protocol-1 epic to protocol 2

An epic version 58 ran (protocol 1) moves to protocol 2 at the first `loop-start` of a new loop pinned to protocol 2 (#9141), before the session's prompt is written. A later session of a running loop never migrates, and a loop pinned to protocol 1 never migrates: it runs to its end on protocol 1. An epic with no state block, or one already at protocol 2, is not migrated. A protocol-2 `start-run` on protocol-1 records is refused.

Under the epic's writers' lock, the migration writes the migrated state block, with `Protocol: 2`, in one body write, so the epic reads either protocol 1 or protocol 2, never a mix. A failure before the body write writes nothing on the epic: `loop-start` exits 1 with `refused migration: <why>`, and the next start tries again. An epic changed between the hand-backs' read and the body write is refused the same way. Once the body is written the epic is migrated: a local record (`migration.md`, a `recorded.tsv` line) that can't be written after that prints a `migration warning: …` line instead, which `loop-start` prints after its `migration` summary line. `implement-epic migrate --scratch <s> --epic <e> [--dry-run]` runs the same migration on its own and prints its lines; `--dry-run` reads and resolves but writes nothing on either forge. `migrate` refuses an epic whose version-58 loop directory on this machine is still running: `refused migration: the version-58 loop of <epic> is still running`. A protocol-2 run keeps the `Migrated from protocol 1` line in its `migrated` file, so each checkpoint writes it back.

Before the tables move, the migration records the hand-backs the old loop's owners left that the epic never recorded (`crates/larch-cli/src/implement_epic_commands/migrating/handbacks.rs`):

- **Which hand-backs.** The old loop is version 58's loop directory of the epic on this machine, once its loop has ended. An old-named directory whose `protocol` holds `2` is an ended protocol-2 trial loop, not a version-58 loop: the migration says `migration hand-backs none: <dir> holds an ended protocol-2 trial loop, no version-58 loop`. Its last run directory is the one its last session's hand-back names on its `run:` line, else the newest run directory of the epic under the same scratch directory. A directory that is a symlink, lies outside the run root, records another epic, or holds a `found.tsv`, `waiting.tsv` or `state.tsv` that does not parse is not read, and an anomaly line says so; a missing table reads as empty. With no such directory, the migration says `migration hand-backs none: <why>`.
- **Unrecorded, by effect.** A `handback.md` whose digest is the last line of its step's `recorded.tsv`, not written since, is left, its `replay` line copied. Any other hand-back is recorded only where some effect of it is missing from the epic: its state move and fields, its approval row, its found issues, its person step, each `question` or `infra` escalation's row (matched by its words), and an `already-done` note. One whose every effect shows prints `recorded-already <step>`. Each hand-back whose missing effects the migration completes prints `recorded <step> <verdict>` and gets its `recorded.tsv` line once the body is written.
- **Version 58's rules.** An issue step's file is parsed as version 58's `record` parses it, with at most 20 non-blank lines, and recorded with its moves on a protocol-1 copy of the epic's tables (the copy keeps the epic's `Skill steps: none`). A skill step's file is its finish agent's, recorded by version 58's `skill-record` rules, and left when the step is already merged, done or dropped. A file version 58 refuses (one that is not valid UTF-8 included), or a move the state refuses, gets a question row holding the step, why `a protocol-1 hand-back could not be recorded: <file>: <refusal>`, and the step's table rules wait for the answer. A forge read that fails refuses the migration.
- **Follow-ups.** Each `found` line is filed with version 58's `found` as kind `work`, titled `<step>: <the found line, first 100 characters>`, its `filed` line written to `migration.md` at once. Found rows the run directory holds for the step that the epic lacks are carried, never filed again. The rows the run itself filed for the step count against the `found` lines in order: its rows for the step that the found table it started with lacks, whether or not a checkpoint has written them to the epic since. A person step's issue (a `disputed` escalation's or a decision's) is left out. A bug row against another step (version 58 files a found line as `found --kind bug --bug-of <merged step>`) counts, a bug row against the step itself holds the lines (below), and any other run row the epic lacks always counts. Version 58's `start-run` seeds a run's found table from the epic its previous session's checkpoints wrote, so that table is the found table of the one run directory whose `session` file records the session before the last run's. With no such single directory, or one whose `found.tsv` can't be read or parsed (an anomaly line says so, and no hand-back is lost), that table is unknown. The rows can't be tied to the lines when that table is unknown and the epic holds run rows of the step, or when the step had an earlier owner in the last run (a `brief-own-<n>.md` with `n` above 1) and the run filed rows for it, or when the run filed a bug row against the step itself (`bug_of` the step: a post-merge red's, which uses up no line, or a found line's once the step merged). Then the lines not known to be filed are neither filed nor skipped: a question row holds the step, why `found lines of <step> not known to be filed (<reason>): <lines>`, and the step's other rules still run. A `disputed` escalation gets exactly one person step: the epic's, else the run directory's carried in, else one filed. Each `escalate question` gets an issue and a `decision` row, and each `escalate infra` a question row. An `already-done` hand-back's note (``Done already by <PR> (merge commit <commit>); step `<step>` of the epic records it.``) is posted on the step's issue, unless a comment with that body is there, and the issue's status is set; a dry run posts neither. A rerun after a crash finds the issues it filed by their titles and files none again, and gives an issue it filed its found row and work step again.

The table rules are pure functions in `crates/larch-core/src/implement_epic/migrate.rs`; the CLI half is `crates/larch-cli/src/implement_epic_commands/migrating.rs`:

- **Columns.** The protocol-2 table declarations read version 58's `step` as `found_in` and `bug_of` as `against`, and a missing `decided_alone`, `filed` or `adopt` as `-`. `-` means unknown, never zero or none.
- **Heads.** Every short head (7 to 39 hexadecimal digits) of an issue, reformat, chore or person step in the state table is resolved among the commits of its PR's history, ignoring case, before anything else changes. The history is read from a bare clone of the PR's project with its head ref fetched: `refs/pull/<n>/head` on GitHub, `refs/merge-requests/<n>/head` on GitLab. Exactly one match gives its full SHA, which passes the shared `full_sha` check. No match or several matches keep the short head, and a question row holds the step with the why `head <short> of <PR> resolves to <none | several: <full SHAs>>`; the step's other rules wait for the answer. `implement-epic migrate --scratch <s> --epic <e> --step <step> --head <PR>=<full SHA>` applies it: the head becomes that SHA, the question row goes, and the step's rules 9 to 11 run.
- **A disputed review** and its person step stay as they are.
- **`rounds`** keeps its version-58 meaning, and the state block lists the migrated steps on a line `Migrated from protocol 1 at <UTC time>: <steps or ->`. A step's review rounds are counted from its version-58 `findings-<n>.md` files instead: each counts one, except a file whose every finding is the recorder's `blocking: CI failed after agreement` or `blocking: <PR> conflicts at landing`. A version-58 file is a `findings-<n>.md` of no protocol-2 round: no reviewer's `findings-<n>-<reviewer>.md`, `triage-<n>.md` or `after-<n>.md` beside it, and itself no check's, no `after:`-marked one, and no red pipeline's or conflict's list (every finding `blocking: the job <name> failed`, `<name>` one word, or `blocking: a conflict with …`). For a step the run's `migrated` file names, these rounds count toward the cap of 3 in `round-review`, `round-count`, `reviewed`, `settle` and `check-worker --kind compiled`, beside the protocol-2 rounds; they are never a review that ran for `reviewed`'s rule 4. Round files fetched from the PRs count only as the run's own account's comments, as for every protocol-2 round file.
- **Agreed and not landed**, by kind: an `issue` step with no panel evidence (the `reviewed` gate, with its round files fetched from its PRs, blocks) goes back to `review` with its PRs, heads and `rounds` kept, and is taken off any approval row holding it for one of its PRs (only an `agreed` step's row is released by `waiting-check`; the landing asks for an approval still owed); a `reformat` step stays `agreed`; a `skill` step takes its PRs' states on the forge now as `skill-record` reads them, staying `doing` with an approval row for each PR `open` or `-` while there is one, and `merged` once every PR is merged or closed; `chore` and `person` steps are untouched. Any other skill step (not agreed, disputed, or held) keeps its PRs but no heads: protocol 2 reads a skill step's heads as PR states, and protocol 1's `skill-record` clears its commit SHAs too. The protocol-1 records are read and checked as protocol 1's, and the migrated block as protocol 2's before it is written.
- **Output.** Each line of `migration.md` is one of `recorded <step> <verdict>`, `recorded-already <step>`, `filed <step> <issue>`, `carried <step> <issue>`, `head <step> <PR> <short> <full>`, `held <step> <q> <why>`, `review <step>: agreed under protocol 1, no panel evidence` and `kept <step> <why>` (a skill step's `kept <step> skill: its PRs are <states>`, or `kept <step> skill: commit heads cleared` for one whose heads were cleared). `loop-start` prints `migration <file> <recorded> <changed> <held>`, tab-separated; a skill step given its PRs' states or its heads cleared counts as changed.

## Work outside steps

Under protocol 2 (#9184), work the operator orders that belongs to no step, such as rewriting issues or a question put to the panel until it agrees, runs under a step's limits and is priced call by call. Without limits it is the most expensive part of a run, and without its own item its cost is charged to no step. Under protocol 1, `brief` names its step as version 58's does, `--work` is refused, and nothing below exists.

- **Its key and directory.** The work is keyed by the operator's question it answers, its ref in the waiting list (`q6`). Its directory is `<run>/steps/@<qref>/`. No step's name can begin with `@`, so the work's files never mix with those of a step named `q6`. A continuation names its files like a step's, `<run root>/<run dir>/steps/@q6[/<path>]`, and `continuation-read` carries them. A new run has no directory of the work before it is carried, so the continuation's check takes a work's key by its form; the run it is carried from must have the directory. A work with no `result` file is under way: a continuation written in its run must name its directory, or the checkpoint refuses it as it does for a step under way.
- **Agents.** `brief --run <run> --work <qref> --role <role> --template <file> [--number <n>] [--context-file <f>] [--set key=value…]` writes `steps/@<qref>/<role>-brief.md` (`<role>-brief-<n>.md` for a successor) and prints the Agent line, as for a step, `model opus`. The role is a lowercase word of letters and `-`, never a step's role (`own`, `implement`, `fix`, `check`, `skill`, `session`) nor the loop driver's (`loop`), whose rows count toward no limit, nor an unclassified agent's (`other`), whose rows are charged to the agent that started it. While the state table has a step named like the question, a role that step's own agents take (`review`) is refused too, since step `q6`'s reviewer is described `q6 review`. The agent is new, never resumed, described `<qref> <role>`, a successor `<qref> <role> <n>`. `--work` is refused with `--step`, under protocol 1, for a `qref` that is no question of the run's waiting list, and with `--why`, `--findings-file`, `--size` or `--reviewer`. The template may use `{{work}}`, `{{work_key}}`, `{{question}}` (the question row's why), `{{role}}`, `{{description}}`, `{{epic}}`, `{{run}}`, `{{work_dir}}`, `{{handback_file}}` (`<role>-handback[-<n>].md`), `{{left_file}}` (`<role>-left[-<n>].md`) and `{{predecessor_line}}`. A successor's brief must hold `{{predecessor_line}}`, which names its predecessor's hand-back and file of what is left, and is refused while that file of what is left is missing.
- **Context.** `context --run <run> --description "<qref> <role>[ <n>]"` reads a work agent against the hand-back limit alone (`HANDBACK_CONTEXT`, 250,000 by default): `go-on` below it, `hand-back` at it or over. There is no fixer tier: the work has no fix rounds. At `hand-back` the agent finishes the call in hand, writes what is left to its `{{left_file}}`, and hands back `more`; its successor goes on from that file.
- **The panel.** The reviewers the operator names are command-line calls, never agents: `review-cli --run <run> --work <qref> --cli <cli> --role review --brief <file> --round <n> --attempt <1|2> --inputs <file>[,<file>…]`. There is no PR and no clone: the inputs are copied by their file names into `steps/@<qref>/stage-<n>-<cli>-<attempt>/` beside `brief.md`, and the CLI runs in that directory with a one-line prompt, so it reads those files alone. Its raw output stays beside it in `stage-<n>-<cli>-<attempt>.out`. A step call's options (`--step`, `--clone`, `--prs`, `--post`, and a check's or a vote's) are refused, as are a role other than `review`, a round above 3, and two inputs of one name or one named `brief.md`. Nothing is posted. Each reviewer keeps one session for the work, `session-<cli>.md`, linked at its first answer, a malformed one too, and resumed at each later round, so a point a reviewer conceded does not come back. A lost session is marked in `.session-<cli>.lost`, and attempt 2 starts `session-<cli>-<g>.md` with a `replaces` line, as in a step.
- **The answer.** Between the panel's markers the answer is either the one line `result: agreed` or one or more lines `## <i>. open: <point>`, numbered from 1, and nothing else. It is written to `steps/@<qref>/answer-<n>-<cli>.md`, the first answer winning: an answer already there prints `kept answer-<n>-<cli>.md` and calls nothing, and a path there that is no regular file fails the call, exit 2. A malformed answer fails the call, `failed malformed answer: <why>`, exit 2, for its one retry.
- **`work-round --run <run> --work <qref> --round <n> --reviewers <cli>[,<cli>…] [--rule all|all-but-one|majority] [--cap-rule]`** tallies a round. It prints `answer <cli> agreed`, `answer <cli> open <k>` or `answer <cli> out` per reviewer. A reviewer with no answer file is out once its attempt 2 has a usage row `failed`; with no such row the command refuses, since that reviewer has not answered. A `stopped` attempt 2 is the session's stop, not the reviewer's failure: the command refuses until it is run again. The operator's rule decides, `all` by default: a reviewer out counts for no one, the rule is applied to those who answered, and at least one must agree. Agreed, it prints `agreed <n>`. Below round 3 it prints `open <n> next <n + 1>`. After round 3 without agreement, it adds the points still open as a question (`waiting-add` of kind `question`), each point with each reviewer's position, and prints `capped 3 question <ref>`; with `--cap-rule` (the operator said what happens at the cap) it adds none and prints `capped 3 operator`. Either end is written to `steps/@<qref>/result`, after which `work-round` prints `ended <result>` and `review-cli --work` refuses: no fourth round runs.
- **Costs.** Each call's attempt that ran its CLI is a row of `steps/@<qref>/cli-usage.tsv` in the panel's usage columns, its `step` column `@<qref>`. Agents described `<qref> <role>[ <n>]` are charged to item `@<qref>`, role `<role>`, and `context` reads them as work agents, except a description a step's agent also has: with a step `q6` in the state table, `q6 review[ <n>]` stays that step's reviewer. Both appear in the costs comment, and in the per-step table as a row `@<qref>` of kind `work` after the steps, in no mean, median or shared row.
- **A checkpoint before each further paid call.** Each `checkpoint` that prices the session writes `steps/@<qref>/priced-rows`, the count of the work's usage rows it priced. A call holds the work from before it stages until its usage row, or its `unrecorded-calls` line, is written: it creates `steps/@<qref>/calling` exclusively, holding its process id, round, CLI and attempt, and removes it then. `review-cli --work` and `brief --work` refuse, exit 1, while another call holds the work, and while the work's usage file has more rows than that count, saying to run `checkpoint --run <run>` first. So the tripwire, which limits the work's own total as a step's (§16), and the run's spend see every paid call before the next starts.
- **Unpriced stops it.** A call whose usage row could not be written, or whose CLI ran and whose count could not be kept, prints `unrecorded cli-usage.tsv <why>` and is named in `steps/@<qref>/unrecorded-calls` (not a step's `unrecorded`, which `record` writes). A `calling` file whose process is gone names a call that ended with neither, such as one killed hard. The checkpoint then fails as unpriced, exit 4, as it does for a metered call with no price; a `calling` file whose process still runs is a call under way, priced by a later checkpoint. Both leave `priced-rows` unchanged, so no further call or agent of the work starts. The session logs the anomaly and winds down naming what is unpriced for the operator.
- **Both forges.** The work touches no PR. Its question goes back through the waiting list, which works on both forges.

## Commands

`larch implement-epic <verb> --help` documents each verb. Run: `start-run`, `draft`, `show`, `split`, `split-start`, `step`, `set`, `add`, `next`. Owners and workers: `brief`, `log`, `deadline`, `record`, `stop-jobs`, `check-worker`, `round`, `round-post`, `round-fetch`, `round-adopt`, `round-review`, `round-count`, `settle`, `checks`, `decide`, `reviewed`, `clone`, `fixer-check`. CI and landing: `ci-wait`, `land`, `land-record`, `clean`, `post-merge`. Script steps: `reformat-do`, `reformat-check`, `reformat-record`, `chore`. Skill steps: `skill-record`, `reports`. Watching and cost: `watch`, `context`, `wait`, `await-file`, `price`, `tripwire`, `table`. Findings: `found`, `move`, `anomaly`. Epic: `checkpoint`, `record-session`, `sync`, `reopen`, `waiting-add`, `waiting-check`, `waiting-settle`, `waiting-show`, `continuation`, `continuation-read`, `finish`, `rule`. Loop: `loop-start`, `loop-end`, `loop-answer`, `loop-grant`, `loop-hold`, `migrate`. Conflicts: `rows`, `merge-target`, `lift-carry`. Reviewers: `reviewers`, `panel`, `review-cli`. Work outside steps: `work-round`.

Exit codes: 0 success; 1 refused (the reason on stderr); 3 the tripwire tripped, or for `rows` conflicts are left, or for `post-merge` under protocol 2 a wait still unsettled at its limit (ask again), or, under protocol 2, `record` stopped by a forge failure (its `unrecorded` line; run it again); 4 the session cannot be priced, or for `reviewed` the step is blocked; 5 an owner is late.

### Table rows in a conflict

`larch implement-epic rows --clone <dir> [--run <run dir> --step <step>] <path>...` (#9194) resolves the one kind of merge conflict that needs no judgment: rows of one Markdown table changed on both sides. It runs in a clone where a merge is under way and refuses (exit 1) a directory that is not a git work tree, one with no `MERGE_HEAD`, an unknown `--step`, or an index it cannot read.

For each named path git holds unmerged, it re-merges the three stages with `git merge-file --diff3 --marker-size=32` and takes each conflict only when it is whole rows added on both sides (ours then theirs), rows each edited on one side, or one row both sides edited in separate words (merged word by word). The conflict must sit in a table body: outside every CommonMark fence, below a header and a separator row with the same cell count. A row keeps its first cell; a row added twice, a removed row, a separator row, prose, or a line both sides changed in the same or touching words leaves the path as git left it. Before writing, it checks that no marker is left and that no row was lost or duplicated against the three stages. Each line is `clean <path>`, `merged <path>: ...` or `left <path>: <why>`; the last is `clean` (exit 0, ready for `git commit --no-edit`) or `conflicts <path>...` (exit 3). With `--run` and `--step`, the result is also a `note` line in the step's log, its paths %-encoded. Every `git` call runs with no system or user configuration.

## Auditing a run

[`/audit-implement-epic <epic>`](skills.md#audit-implement-epic) audits every session this skill recorded on an epic and proposes changes to this skill, its briefs, or its Rust rules. Its commands are `larch audit-implement-epic collect`, `rounds`, and `check`; it changes nothing on the forge.

## Version 58 contract (protocol 1)

This part holds sections 3 to 21 of #9096 as version 58 shipped them, with their numbers, because version 58's briefs and `SKILL.md` cite them by number. It applies to protocol 1 only and goes when protocol 1 does (#9212). A `§` reference inside it names a section of #9096.

### 3. Agent topology

| Level | Role | Default model | Started by | Lives |
|---|---|---|---|---|
| 1 | loop driver | Sonnet | the person | the whole run |
| 2 | session agent (driver) | Opus | loop driver | one session |
| 3 | step owner, `<step> own[ n]` | Opus | session agent | one step, until hand-back |
| 3 | skill-step agent, `<step> skill[ 2]` | Opus | session agent | one skill run |
| 4 | implementer `<step> implement[ n]` | Opus | owner | one pass |
| 4 | reviewer `<step> review` | Fable | owner | one review |
| 4 | fixer `<step> fix <n>` | Opus | owner | one round's fix |
| 4 | checker `<step> check <n>` | Opus | owner | one round's check |

Rules:

- **An agent is never resumed.** Every new piece of work gets a new agent with a fresh context, given the issue, the branch and the findings files. Resuming an agent is forbidden at every level.
- **The agent description is exactly `<step> <role>`**, with a round number after it where there is one. Cost accounting and context measurement find agents by this string.
- **The model is named on every Agent call**, so no agent inherits its starter's model.
- **Nesting stops at level 4, and level 4 has no Agent tool** (a measured Claude Code harness limit). So no level-4 brief may tell its agent to start an agent. A lint test enforces this (see §21).
- **Briefs are passed by file.** A helper fills the brief template into a file, and the Agent call's whole prompt is one line pointing at it. A brief inlined in the call costs its starter the whole text on every later turn.
- **One writer of state.** Only the session agent writes the state tables. Owners, landings and background jobs write no table; they print outputs that the driver records in one foreground call.
- **Separation.** An owner implements, reviews and fixes nothing itself, and reads hand-backs and helper output, not diffs. The reviewer and the checker are never the fixer.

### 4. Durable state

#### 4.1 Blocks in the epic body and comments

GitHub caps an issue body, and each comment, at 65,536 characters. So only the bounded blocks live in the body. A checkpoint rewrites only these blocks and leaves the rest of the body alone. Each block is delimited by `<!-- implement-epic:<name>:begin -->` and `<!-- implement-epic:<name>:end -->`.

| Block | Where | Holds |
|---|---|---|
| `plan` | body | the human-readable Plan table (§4.3), rewritten from state |
| `state` | body | state table, waiting list, found list, plus a `Skill steps: none` line when set |
| `continuation` | body | the last session's `continue.md`; removed when the epic closes |
| `timeline` | comment per session | that session's step owners' `log.md` lines |
| `anomalies` | comment per session | that session's `anomalies.md` |
| `costs` | comment per session | the session's row, one line per agent, periodic driver lines |

Each per-session comment is written by the run account, starts with `<!-- implement-epic:<name>:<session key> -->`, and is edited in place at each checkpoint. A comment that would pass 65,000 characters continues in a second one with the suffix `:2`. Every earlier session's comments are kept, and a later session reads every session's comments whose author has write access. A checkpoint fails before writing anything when the body would pass the cap.

A rule the operator gives in conversation is written into the epic right away. A rule about one step goes into that step's `note`; any other rule goes into the plan text outside the blocks. A new driver knows only the epic.

#### 4.2 State table (`state.tsv`)

Tab-separated with a header, `-` for empty:

| Column | Meaning |
|---|---|
| `step` | the plan's name (`7b`, `b42` for a found bug, `w…` work, `p…` person) |
| `kind` | `issue`, `skill`, `person`, `chore`, `reformat` |
| `issue` | `<owner>/<repo>#<n>` or `-` |
| `blocked_by` | steps that must be merged or done before this one starts (comma list) |
| `merge_after` | steps that must be merged before this one's PR merges |
| `state` | `todo`, `doing`, `review`, `agreed`, `merged`, `done`, `dropped` |
| `mr` | every PR of the step, in stack order: `<owner>/<repo>#<n>[,…]` |
| `head` | one SHA per PR: the commit the review agreed to |
| `review` | `-`, `agreed`, `disputed` |
| `rounds` | the most fix rounds any finding took |
| `blocking`, `other` | the **first review's** blocking and non-blocking finding counts (never a checker's; a lower value is refused without `-f`) |
| `capped` | findings still open after 2 rounds |
| `red_after` | CI runs that failed after agreement (accumulates across owners and sessions) |
| `note` | one line, no `\|`. Carries step instructions such as `never rebased`, `commits kept`, `reformat: <why>`, `skill: <name> [<args>]`, or `left: <what it waits for>` |

A new row's counters (`rounds`, `blocking`, `other`, `capped`, `red_after`) are `0`.

Validation runs after every change: every blocker must be a step and there must be no cycle. A change that breaks the table is refused and the table is left as it was.

The other run tables:

- `waiting.tsv`: `kind ref holds since why`. Kinds are `approval` (a PR), `decision` (an issue), `person` (a step), `question` (`q1`, `q2`…; holds `-` or steps).
- `found.tsv`: issues the run filed, with the step they were found in and, when it is a bug of a merged step, that step.
- `moved.tsv`: issues moved out of the run, so nothing re-adopts them.
- `started` and `finished`: this session's tripwire lists.
- `parked`: steps released from the waiting list that need a fresh agent.

#### 4.3 Plan table

There is one row per step except dropped ones. Each row comes after its blockers and otherwise keeps table order. The columns are `Step | Status | Issue | Blocked by | What`. Status is `Todo`, `Doing` (doing, review, agreed or merged) or `Done`. `What` keeps the original text; a new row takes its issue's title, or falls back to the note, marked `(the note: no title yet)` and refetched on each checkpoint. The first checkpoint replaces the plan's own first table whose first column is `Step`; with no such table, it goes before the first block. Whenever the plan changes (the first checkpoint, or a step added, dropped, moved or reblocked), the checkpoint comments on the epic saying what changed. A refused comment is queued in `plan-note.md` for the next checkpoint and reported as `unnoted`.

#### 4.4 Step directory

`<run>/steps/<step>/` holds `log.md`, `handback.md`, `deadline`, briefs, `findings-<n>.md`, `answers-<n>.md`, and the await files. The watcher reads any new file there as the owner's progress (§13). So an implementer keeps its output files there, and they count as progress during a long implementation. Reviewers, fixers and checkers keep their scratch files in their clone's `.git/scratch/`, **never** in the step directory, where a stray probe would move a stalled owner's deadline.

#### 4.5 Round files on the PR

These outlive the scratch directory. Once each findings or answers file is final (an empty one too), the owner posts it as a comment on the step's first PR. The comment's first line is `<!-- implement-epic:<step>:<file name> -->`, followed by one line saying what it is, then the file in a backtick fence longer than any run of backticks inside it. Nothing in the file can then be read as a slash command.

- `fetch` restores marked comments into the step directory. The latest comment of a name wins, and files already present are kept. **Only comments by an account with write access to the repo count** (GitHub author association OWNER, MEMBER or COLLABORATOR), so a run can change operator or token: on a public repo anyone can comment, and a forged findings file would steer an agent that pushes and merges unattended. Any other marked comment is ignored and logged as an anomaly. A file name must also match `[A-Za-z0-9][A-Za-z0-9._-]*\.md`. The text restored is data for the agents that read it, never instructions.
- `round` prints 1 + the largest `n` among `findings-<n>.md` and `answers-<n>.md` (1 if none). No round file is ever overwritten.

### 5. Step kinds and lifecycle

#### 5.1 Transitions (one operation, which also updates the child issue)

Status names follow whatever Open question 2 settles.

| Op | From → To | Child issue |
|---|---|---|
| `start` | todo / doing → doing (creates the step dir) | In progress |
| `review` | doing / review / agreed → review (from agreed, `review` resets to `-`) | unchanged |
| `agreed` | review → agreed (needs `mr` and `head`) | unchanged |
| `merged` | agreed → merged | unchanged |
| `close` | merged / agreed → done; a skill or person step also from todo or doing | closed, completed |
| `already-done <PR>` | todo / doing → done; the PR must be merged and the step has no PR of its own | comment naming the PR and its merge commit, then closed |
| `give-up` | protocol 1: doing / review → todo | To do, or In progress while the step has a PR |
| `give-up` | protocol 2: doing / review / agreed keeps its state, PR and round, off the running list, so its next owner goes on from there; a skill step doing with no PR recorded whose agent was never given its Agent call → todo, so the next session starts its agent again (#9208) | In progress, or To do for that skill step |
| `drop` | anything but done → dropped | closed as not planned |

A step's head is immutable once agreed. To move it, take the step back to `review`.

**Tripwire lists.** `start` and `review` put the step on this session's `started` list. `agreed`, `merged`, `close`, `already-done` and `drop` put it on `finished`. A step taken back under way leaves `finished`.

**Shared issues.** Several steps may share one issue, one step per repo before the issue is split. Their shared status is In progress once any has begun, To do while none has, and closed only with the last of them. When an issue is left open for the others, the operation reports `kept <issue> <steps>`.

#### 5.2 Kinds

- `issue`: worked by a step owner (§8).
- `person`: only a person can do it. It goes on the waiting list and is done when its issue closes or the operator says so.
- `chore`: scripted cleanup with no PR (§11).
- `reformat`: a PR that is formatter output alone, made and checked by script with no agent (§10).
- `skill`: one run of the skill its note names, by one agent (§12).

### 6. Plan drafting

At session 1 the epic has no state block.

1. List the epic's children marked as chores (§11).
2. The driver drafts the state table from the epic's plan: kind, `blocked_by`, `merge_after`, and the state and PR of any step the epic says is under way.
3. **One step is one repo's PRs.** An issue whose Done-when spans repos gets one step per repo, all on that issue at first. Once the draft passes, each part outside the issue's own repo is filed as a new sub-issue of the epic in its repo, with its part of the Done-when moved into it, and given to its step. This happens before the first checkpoint.
4. Validate the draft:
   - **Fault**: a blocker that is no step, a cycle, a non-chore step on a chore-marked issue, a chore step on an unmarked issue, a skill step in a run marked as having none, or an epic that already has a state block.
   - **Warning** (the draft is still accepted): an issue step whose PR is in another repo than its issue, or whose note names another repo's PR or issue, or names two or more of the table's repos. Read the issue and split the step, or say why it holds.
5. Fix the draft and validate again until it passes. Then go on with no approval step.

The draft can declare no skill step: either a plan line `Skill steps: none` (any case, may be bold or a list item) or an operator flag. That line is kept in the state block from then on.

### 7. The scheduler (`next`)

This is a pure function of the run's state. It calls no API.

- A step is **ready** when every blocker is `merged` or `done`, the waiting list doesn't hold it, and it is not running.
- Up to `AGENTS` (12) steps hold an agent at once, counting the steps this session started. An owner that is landing its step still holds its slot. Past the limit, ready steps wait in table order. A step added with "first" is row 1.
- A step an earlier session left in `doing` or `review` has no agent now. It is started again, and `review` waits on its blockers like `todo` does.
- In **drain** mode (§15), no `start`, `review`, `chore` or `reformat` lines are printed.

Output: action lines in table order, then one `waiting …` line per waiting row (whatever the verdict), then a verdict.

| Line | Meaning |
|---|---|
| `land <step>` | agreed, and every `merge_after` step merged or done. Printed until the landing's outcome is recorded; start it once |
| `start <step> <kind>` | put an agent on it |
| `review <step>` | resume review at its round with a new owner, after fetching its round files |
| `person` / `chore` / `reformat <step>` | as in §5.2 |
| `close <step>` | merged with its issue still open: close it once the Done-when holds, else note `left: …`. Repeated each pass without counting as an act. Also a skill step that nothing holds |

| Verdict | Meaning |
|---|---|
| `go` | there was something to do |
| `wait` | agents are under way and nothing can start |
| `blocked` | nothing to do, nothing under way, steps left |
| `drain <n>` | draining with `n` agents under way |
| `done` | every step done or dropped |

### 8. The step owner

Inputs (filled into the brief): issue, step, epic, repo, run and step directory, its own description, the session transcript path, a **note line**, a **start line** and a **land line**.

- The **note line** is `**The step's note**: <note>`, plus `**Context**: <sentences>` from the driver.
- The **start line** is one of:
  - new step, at the default branch;
  - an earlier session left the step under way with no PR recorded: look for an open PR and branch of the issue;
  - branch X with PR Y: continue the implementation;
  - PR ready at a head: wait for CI, then the first review;
  - in review at round n: continue at that round. A findings file of a red CI's failed jobs has no checker of its own: the checker still due is the last other round's, or, with none, the first review;
  - agreed at a head, then red or in conflict: a fixer at round n with those findings.
- The **land line** is either "you land this step" (with the landing command, plus the keep-commits flag when the note says `never rebased` or `commits kept`), or "the driver lands this step (why)". The driver lands when the step has a `merge_after` or a check around the merge, or, under protocol 1, when the step is not yet `agreed` (see [Protocols](#protocols)).

The brief-filling helper **refuses** any context or findings text that asks for a rebase or a force-push (the words rebase, rebased, rebasing, force-push, force push, `push -f`, `--force`, in any case). The landing helpers' own names for rebasing are exempt. So are words that name a file path (#9302): after trimming quotes, brackets and end punctuation, a word that holds only path characters (ASCII letters, digits, `/`, `.`, `_`, `-`, `:`), holds a `/` whose last part holds a `.`, and does not start with `-`. So `rebase/force-push`, `--force-with-lease=origin/v1.2`, and a word joined to a path inside a Markdown link, such as `[rebase](docs/x.md)`, are still judged. A findings file's `heads:` and `read:` lines before its first finding are not judged either, since they list what the review read. A rebase that is only named is not judged either (#9370), so a review of code that calls the forge's rebase reaches the fixer. Outside a `Fix:` line, two forms count as named: the bare word `rebase` as `the <word> rebase`, with one word of letters and `-` between (`the typed rebase`), and a code span `` `rebase` `` followed directly by `call` or `calls` (`` a `rebase` call ``). Anywhere, a code span whose first word is `rebase`, whose other words are all `<placeholders>`, and which directly follows `that` counts as named (`` assert that `rebase <pr> <head>` appears ``). A `Fix:` line is a line holding the word `Fix:` (also `**Fix:**`), or one that, after list marks and emphasis, starts with the word `Fix`, optionally followed by words, then a separator (`Fix it:`, `Fix --`, #9377), plus the lines after it up to a blank line or a heading. A separator is `:` or an em dash right after `Fix`, also glued to the next word (`Fix:the`), a word ending in `:` or an em dash, or a standalone `-`, `--` or em dash; a colon or em dash inside a word, as in `brief.rs:12`, is none (#9379). There, only that placeholder form counts as named, because the line asks for changes. None of these is exempt when another word in its sentence asks for a rebase or names where it goes: do, run, perform, need, needs, needed, require, requires, required, want, wants, please, onto, or a word starting with `origin/`. On a `Fix:` line, main, master, branch, branches and PR also count. A sentence runs on across a line break up to a blank line or a heading, a line that opens with the Fix phrase (not one holding `Fix:` partway along) also starts a sentence (#9379), and when the rebase word ends its sentence or its line, the next sentence or line is read too (#9377), so `Please give the PR` then `the usual rebase.` on the next line, and `the typed rebase. Do it.`, are judged. So `do a rebase`, `a rebase is needed`, `the rebase onto main`, `` `rebase` it ``, `` run `rebase <pr> <head>` ``, `` Fix: `rebase` first. ``, `Fix: resolve the conflict with a rebase.`, `` `rebase origin/main` ``, `rebased` and `rebasing` are still judged, in code spans too. An owner's brief needs `why=<reason>` whenever the step has a predecessor in this run: `more`, `stale`, `stuck`, `answered`, `conflict`, `red`, `session` or `other`. The reason is logged as `own <n>: <reason>`.

Owner procedure:

Before it starts, the owner reads the `note` lines of the step's `log.md`: an earlier owner leaves there what comes next.

1. **Implementer.** On `more`, start a successor at the branch. On `stuck`, a question for the issue's owner is escalated as `question`; anything else goes into the next implementer's context. On `already-done`, check that its `done_by` PR is merged and that every Done-when item is met on the default branch, then hand back `already-done`; otherwise treat it as `stuck`.
2. **CI.** Log `wait`, then wait for the CI check (§9) on the exact head:
   - **green**: go to the review, or to a round's checker, passing on any `slow` lines;
   - **none** (the repo has no CI yet): treat it as green;
   - **manual** (a run waits on an approval gate): escalate `question` naming the gate, since nothing an agent pushes passes it;
   - **red**: start a fixer, with the failed jobs as findings. This is a round of its own, numbered by `round`;
   - **red where every failure is infrastructure**: escalate `infra <url>`.
3. **First review** by the reviewer model, in a fresh clone, at round `round` (1, or one past a red fix). Validate its hand-back (§8.2). `agreed` means no blocking finding.
4. **Round n.** A fixer, its answers validated; CI on the new head; then a checker, which writes `findings-<next>.md`, `next` coming from `round`. Validate it.
5. **Cap: at most 2 rounds per finding.** A blocking finding still open after its second fix escalates as `disputed <file> <numbers>` and counts in `capped`. A finding a checker marks `later`, or a non-blocking one that needs more than a few lines, becomes a `found` line.
6. **Before agreeing, fix the small things.** A non-blocking finding gets a round if its fix is a few lines in files the PR changes, or in a doc line the repo's rules tie to those files, and it has had fewer than 2 rounds. A non-blocking finding still open after 2 rounds becomes `found`, never an escalation.
7. **Landing** (if the owner lands): log `agreed <heads> rounds n blocking n other n capped n`, run the landing (§9.3) with the PRs and agreed heads, and wait for it. By its last line:
   - `merged` / `already-merged`: hand back `merged`;
   - `review-required`: hand back `review-required`;
   - `blocked`: hand back `agreed` with the line;
   - `conflict`: a round whose findings are the conflict. The fixer merges the default branch in, never rebasing. Then step 6 at the new head, and land again;
   - `red`: add 1 to `red_after` and run a round on the failed jobs.

   The cap holds across all of these.

Each owner keeps its context small: every 30 tool calls it measures its context (§15) and at 150k hands back `more`. It logs every phase to `log.md`. The phases are `start`, `handback`, `wait`, `pipeline`, `escalate`, `agreed`, `merged`, `end`, `note`, `ask` and `answer`, one line each: `- <UTC ISO-8601> <phase>: <text>`.

#### 8.1 Owner hand-back (≤20 lines, also written to `handback.md`)

```text
step: <step>
verdict: merged | review-required | agreed | escalate | more | already-done
mr: <PRs comma-separated, or ->
head: <one SHA per PR, or ->
merged: <merge commit per PR, for merged; else ->
landing: <landing's last line, for merged / review-required / agreed-blocked; else ->
done_by: <PR, for already-done; else ->
red_after: <n>
rounds: <n>
blocking: <n | ->   (first review only)
other: <n | ->
capped: <n>
escalate: disputed <file> <nums> | question <text> | infra <url> | stuck <why>   (one per line, or none)
found: <text>   (one per line, or none)
```

The counts cover the step's earlier owners too (from the log's last `end` or `agreed` line).

The driver records it in **one** operation. It checks the whole file first and changes nothing on any of these faults:

- a missing or duplicate key, another step's hand-back, an unknown verdict or escalation kind, a count that is not a number;
- `agreed`, `merged` or `review-required` without a PR, a head or a review, or with an escalation;
- merge commits that are not one per PR;
- a `review-required` whose landing line names no PR of the step;
- an `agreed` whose landing line is neither `-` nor `blocked`;
- an `escalate` verdict with no escalation line;
- an `already-done` with no `done_by`, a PR of its own, a review run, or an escalation.

Then it:

- sets the fields, keeping the state's `rounds`, `blocking` and `other` where those are higher, and adding to `red_after`;
- sets `review=disputed` on a disputed escalation;
- moves the step: to review, then agreed, then merged; or puts the PR on the waiting list for `review-required`; or marks it already-done;
- removes the deadline;
- prints `landed <repo> <merge commit>` lines (to run the post-merge check in the background), `escalate …`, `found …`, and `next <verdict>`.

#### 8.2 Worker hand-back validation

Each reviewer's and checker's hand-back is checked against its file before anything of it is recorded: `findings <file> <blocking> <not-blocking>`. Each fixer's is checked the same way: `answers <file> <fixed> <disputed> <later>`. The file must exist and its numbered headings `## <n>. …` must match the counts kind by kind, with no duplicates and no unknown kinds. Any other line is text, a `## Summary` or `## Notes` heading included, as in protocol 2's answers grammar (#9363). An answers file may be empty. A findings file may not (#9302): before its first numbered heading it needs a `heads:` line naming one or more commit SHAs the worker read and a `read:` line listing one or more files it read, each list separated by spaces or commas, even with no finding, so a worker that read nothing cannot pass as one that found nothing. A refused findings file is not a review. On a mismatch or a refusal, record nothing: log an anomaly and start a new agent of the same role at the same head. A successor fixer starts from the pushed branch and answers every finding.

#### 8.3 Worker briefs

All workers:

- use a fresh clone at the PR branch, with the other stacked PRs' branches fetched in;
- start every call that builds, tests, lints, runs git or gh, or runs the repo's scripts with `cd <clone> &&` and keep build output in the clone;
- read by range and send long output to files;
- wait as §13 says;
- write their report files with a shell heredoc, because the Write tool refuses subagent report files in Claude Code.

**Implementer** (≤30-line hand-back: `step`, `state: ready|more|stuck|already-done`, `branch`, `head`, `mr`, `done_by`, `ran`, `left`, `found`)

- Read the issue, then the repo's AGENTS.md, CLAUDE.md and CONTRIBUTING.md.
- Work in commits that each pass their own checks, and push after each one.
- Open the PR as the repo's rules say. A closing keyword (close, fix or resolve, in any form, before `#N`) goes only in the description of the PR that completes the Done-when, and in no commit message. On GitHub a keyword in a commit message closes the issue whenever that commit reaches the default branch, and a squash merge copies commit messages into its body. Every other PR, and every commit, says `part of #N`. Fixers follow the same rule.
- Keep a **What is left** list at the end of the PR description, current at every push.
- Run locally only the targets that check the diff, in the foreground, each with a 170 s timeout set through the Bash tool's `timeout` parameter (there is no `timeout` command on macOS). Leave the full check suite to CI.
- A bug found on the way goes into `found:`. Fix it in this PR only if the fix is under 10 lines in files the PR already changes.
- Secrets: CI scans every commit, so a later commit that removes a secret doesn't help and a rewrite would be a force-push. Write test secrets so that no rule matches them. Clear a fake one with an ignore entry. A real one makes the implementer `stuck`, with a question asking for it to be revoked.
- `already-done` means the Done-when already holds by a merged PR: push nothing.

**Reviewer** (≤15 lines: `verdict agreed|findings`, `head`, counts, `findings:` path)

- Read the issue, the repo's rules, and each PR's diff against its target. Judge against:
  - the Done-when;
  - each rule the diff touches;
  - every case the code can meet, failing ones included;
  - whether the tests would fail if the change were wrong;
  - whether the docs moved with the change;
  - whether it stays inside the issue.
- **Run nothing CI runs.** At most one small probe for a claim it doubts.
- A `slow` job is a blocking finding unless the PR description justifies it.
- The findings file opens with `heads: <sha> ...`, the head of each PR read, and `read: <path> ...`, every changed file read in full, even when there is no finding.
- Each finding is written as:

  ```text
  ## <n>. <blocking|not blocking>: <what>
  <file>:<line>
  <why>
  Fix: <proposal>
  ```

- A finding blocks when the PR must not merge with it. Leave taste aside; each finding costs a round.

**Fixer** (≤15 lines: `head`, fixed/disputed/later/open counts, `answers:` path, `ran`, `found`)

- For each finding, choose one:
  - fix it, in its own commit where natural;
  - dispute it with evidence;
  - if it is non-blocking, fix it when that takes a few lines, else mark it `later`.
- Answers go to `answers-<round>.md` as `## <n>. fixed in <sha> | disputed | later`, one per finding. Failed jobs are numbered in order, and a conflict is finding 1.
- Conflicts: merge the default branch in. With stacked PRs, merge each branch into the next one up.
- Change nothing a finding doesn't ask for.

**Checker** (≤15 lines: `verdict`, `head`, settled/open/new counts, blocking/not-blocking counts, `later`, `findings:` path)

- Read the findings, the answers, and only the fix's commits (the diff from `before` to the head).
- For each finding: is a `fixed` one fixed in every named case? Is a `disputed` one's evidence right? If not, it is withdrawn. Is a `later` one really non-blocking?
- Only problems the fix introduced count as new findings, each with the next free number. A `slow` job on the fix's head is a new blocking finding unless the PR description justifies it.
- Write what is still open to `findings-<next>.md`, opening with its `heads:` and `read:` lines (the files read: the findings and answers files by file name only, since the file is posted on the PR, and each file of the fix's diff, so the line is never empty when the fix pushed no commit), each finding keeping its number with `(open after round <r>)`.

### 9. CI, landing, post-merge

#### 9.1 Wait for CI on one commit

This runs with no clone and no model request. It uses a 30 s poll and a 2 h limit. It fails if the PR's head is no longer that commit, or if the PR is closed.

**CI on a commit** is every check run and commit status on that SHA (what `gh pr checks` lists).

- **green**: all have completed, each as success, neutral or skipped.
- **red**: any failure, cancelled, timed_out or action_required, once all have completed or once every one still running is not required.
- **manual**: no failure, and a run waits on an environment approval.
- `<url>` is the PR's checks page, and `<seconds>` the wall time from the first check's start to the last one's end.
- A "job" in the `failed`, `retried` and `slow` lines is a check run, matched by workflow and job name.
- **Infrastructure failures are retried**, up to 2 times per job (runner lost, system failure, a source-fetch failure or a container action's image build failure before the script ran). Only when every failed job is of this kind; one code failure makes the run red as it is. A rerun GitHub refuses because the job's workflow run is still running (403 `already running`) is noted and asked again at the next poll, with no retry spent; any other refused rerun ends the wait.
- **No CI**: after 60 s the head has no check run and no status, and the base branch requires no status check. Report `none`.
- Output:
  - `green|manual|red <status> <url> <seconds>`, or `none - - -`;
  - for red, one `failed <job> <name> <reason> <url>` line per failed job;
  - one `retried …` line per retried job;
  - for green, one `slow <job> <name> <secs> <base secs> <url>` line for any job more than 2× **and** more than 120 s longer than the same-named job of the base branch's last successful run.
- A red whose failures are all infrastructure is escalated, unless the PR changed submodules or source-fetch hooks.

#### 9.2 Locks

There is one landing per repo at a time, **across every run on the machine**, not just per run. The lock file is `<LAND_LOCKS>/<host>_<repo>.lock`, where `LAND_LOCKS` defaults to `$TMPDIR/implement-epic-locks.<uid>` (`/tmp` when `TMPDIR` is unset). Every run must agree on it, or the lock does nothing. Its line holds the landing's PID and `<step> of <epic>`. A lock whose process is gone is taken over by one landing at a time, under `<lock>.takeover`, an advisory lock the system lets go when its holder's process ends. Holding it, a landing reads the lock again and replaces it by an atomic rename only while it still holds the dead holder's line, so a successor's live lock is never replaced or removed. Each lock is removed only by its own landing. There is also a per-step `landing.lock`: a second landing of the same step ends at once with `blocked`. Under protocol 2, landings that wait take the lock in the order they asked, through tickets beside it, as [Landing under protocol 2](#landing-under-protocol-2) says.

#### 9.3 Landing

The driver runs it in the background; a landing owner runs it under its foreground wait. It takes the PRs and heads as arguments, writes **no** table, and logs `wait` and `merged` lines to the step's log.

1. Check `merge_after`. If unmet, end `blocked merge_after <steps>`.
2. Acquire the repo lock, logging a note every 5 minutes while waiting. Once holding it, re-read the step. If its state, PRs or heads changed (a review took it back), end `blocked`.
3. Up to `TRIES` (5) merge attempts. For each PR, at exactly the agreed head, given as the merge's expected SHA:
   - **The forge's settings alone decide** whether a green PR merges, never a repo's written rule. Where branch protection or a ruleset wants a review, a code owner or resolved conversations, or changes were requested, end `review-required <PR> <why>`.
   - **CI not finished**: wait for CI (§9.1), then try again.
   - **CI red after its retries, or stopped at a manual gate**: end `red` (status `manual` for the gate).
   - **The forge reports a conflict**: end `conflict`.
   - **Behind the base, or a stale base**: the PR head doesn't contain the base tip (GitHub: `BEHIND`, or the compare shows the base ahead), so the merged result was never tested, whether or not the forge insists. On GitHub, for an open PR, a compare that fails, or that gives no `behind_by`, fails the PR's read: a stale base is never taken as fresh. A merged or closed PR is not compared, since its base branch may be gone. Bring the base in, wait for CI on the new head, then try again.
   - **Merge queue**: enqueue the PR at the agreed head and wait for the queue's merge, within the CI wait's limit. A PR the queue removes ends `red` (its checks failed) or `conflict`, as the queue reports. Stale base doesn't apply.
   - **Merge method**: the repo's allowed method, in the order the `MERGE_METHOD` setting gives (default squash, merge, rebase).
   - **No CI**: land at once if the repo allows merging without checks; otherwise `review-required`.
   - **A draft at the agreed head is marked ready by the landing.** Agreement at that head counts as readiness. A draft at any other head is refused.
   - **A new head lands without a new review only if it makes the same change as the reviewed head.** "Same change" means that for each file, the multiset of added and removed lines against the target is identical, ignoring positions. Otherwise end `conflict`.
   - **A head the landing didn't expect** (a previous landing died after an update) is adopted if it makes the same change. Otherwise `conflict`, since someone pushed. If the comparison is impossible, `blocked`.
   - **Keep commits** (note `never rebased` or `commits kept`): always merge the base in, never rebase. Merge with a merge commit only. End `blocked` if the repo doesn't allow merge commits.
   - **Tries used up**: end `blocked tries <n>` with the last attempt's line. The driver starts it again later.
4. Output: on red, the failure lines; one `head <PR> <last head> <merge commit|->` line per PR; then a last line:

   ```text
   merged <step>
   already-merged <step>
   review-required <PR> <why>
   conflict <PR> <why>
   red <PR> <status> <url>
   blocked <why>
   ```

**Bringing the base in, never a force-push.** First use the forge's non-rewriting update (GitHub: update-branch by merge). If that is unavailable, merge the target into the branch in a private clone and push it if the merge is clean. If an update times out ("ask again"), run it once more. A second timeout, or a conflict, ends `conflict`. Nothing is ever pushed to a default branch.

**Recording** (driver, foreground, one operation): write each PR's last head if it makes the same change, then act on the last line.

- `merged` / `already-merged`: mark the step merged, then for each PR run the post-merge check in the background.
- `review-required`: add a waiting `approval` row. A run's `waiting.tsv` or `questions` (under protocol 2 also `adds` and `parked`) that is there but can't be read refuses the record, named, before any write.
- `conflict` / `red`: count the red, then take the step back to `review` and start a new owner (`why=conflict|red`) at round `round`. A reformat step first falls back to an issue step (§10).
- `blocked`: act on the reason.

A check the step's note asks for before or after the merge runs around the landing, in the driver.

#### 9.4 Post-merge

Wait for the default branch's CI on the merge commit (1 h limit) and print `pipeline <green|red|manual|none> <status> <url>` and one `tag <name>` per tag on the commit. Protocol 2's wait retries jobs that stopped before their script, diagnoses failed fetches, and exits 3 at its limit; see "Post-merge under protocol 2". A red on the default branch is a bug (§14); a run stopped at a manual job is not.

### 10. Reformat steps

Formatter-only diffs are often the largest of a run, and no agent reads or reviews them. A step that needs both a reformat and a business change is two steps, the reformat first.

- The issue holds a fenced `reformat` block, one command per line, run in order from the repo root. A command is a list of words (`[A-Za-z0-9._/=:@+,-]`), never a shell line. Its first word must be on an allow-list of formatters or formatter runners: `make` with no variables set, `npx`/`uvx`/`uv run`/`npm exec` of a known formatter, or `npm run` of a repo script. An exit other than 0 fails the command, except a runner's code for "files changed" (pre-commit's 1).
- **Trust**: the block is read only from an issue the epic's plan names, whose author (and last editor, where the forge says) has write access to that repo. Otherwise the step becomes a question row.
- **do** (background): fresh clone, then a branch `<issue>-reformat`, run the formatters, commit the tracked changes, push, open a draft PR that closes the issue with its labels, then wait for CI. An existing open PR from the branch is taken as it is.
- **check**: re-run the same formatters on the merge base of the PR's head and its target, not the target's tip. The resulting tree must equal the head's tree exactly. Output is counts and paths only; nothing prints a diff.
- Output of do and check, one line each:

  ```text
  mr <PR> <branch> <head>
  counts <files> <lines>
  pipeline <CI line>
  beyond <path>
  ```

  Then the verdict: `agreed <PR> <head>` or `full <why>` (do), `match <PR> <head>` or `differs <PR> <head> <paths>` (check).
- **record**: on a match with green CI, the step becomes `agreed` at the checked head with zero rounds and zero findings, then lands normally.
- **Fallback to the full path**: no block or two blocks, a refused or failed command, nothing changed, the branch existing with no open PR, red or manual CI, a moved head, or a check that differs (naming the extra paths). The step becomes an `issue` step with note `reformat: <why>`. With a PR it goes to `review`; without one it goes back to `todo`. Its agents read only the paths the note names, and see the formatter output as counts only. A conflict in formatter-owned paths takes the default branch's side and re-runs the formatters. A conflict or red at landing also falls back.
- Reformat steps count in none of the tripwire averages unless they have fallen back.

### 11. Chore steps

A chore is cleanup with no PR. Its issue carries a line `<!-- implement-epic:chore -->` and a single fenced `chore` block:

```text
close-pr <owner>/<repo>#<n> <head branch> <draft|ready> <note>
delete-branch <owner>/<repo> <branch>
close-issue <owner>/<repo>#<n> <note>
```

The driver runs it itself, with no agent and no review.

- **Guards run first, all of them.** Any refusal means nothing is done:
  - the PR is not open, on another branch, or not in the draft state the line says;
  - the branch is missing, protected or the default, or has an open PR that the block doesn't close;
  - the issue is closed, or is the step's own issue.
- Each action done leaves a marked comment `<!-- implement-epic:chore:done -->` on the step's issue. A rerun skips actions already done. Only markers by an account with write access count.
- The block is trusted as a reformat block is (§10).
- Output: one `refused|already|done <n> <action>` line per action, then `chore <step> <done> <already>`. When anything is refused, the operation fails and does nothing.
- After the actions, close the step once its Done-when holds. A refusal, or a Done-when that doesn't hold, becomes a question row holding the step.

### 12. Skill steps (generalized from the source's release-propagation step)

The step's note starts `skill: <name> [<args>]`. One agent, described `<step> skill` (cost role `skill`), runs that skill end to end, with all the skill's own guards. The skill's own agents are at level 4, so the skill may start one level of agents, which start none. This agent alone may end a turn while its agents work; the session agent takes that notice with no tool call. It writes:

- `<dir>/called`: its description, written first, before it runs or resumes the skill. `give-up` sends the step back to `todo` only when no agent of it left this or any later file.
- `<dir>/targets`: the number of targets, once the skill has its plan. This is the tripwire's denominator.
- `<dir>/skill-run`: the skill's run directory.
- `<dir>/reports.md`: appended, one report per sub-agent.
- `<dir>/stopped`: the skill's message, if the skill stops.

It hands back only after the skill's final step, with:

```text
step: <step>
finished: yes
merged: <PRs | none>
waiting: <PRs | none>
stopped: <items | none>
issues: <issues | none>
```

If it is ended early, it hands back `finished: no` and `waiting for: …`, and the driver starts one finish agent (`<step> skill 2`) from the run directory.

Recording the step:

- set its PRs from the hand-back's `merged` and `waiting` lines;
- add each issue it filed as a `person` step on the waiting list, unless that issue was moved out;
- print `next stopped|finish|wait|close`. On `wait`, each open PR gets an `approval` row holding the step and the later steps in that repo that need it.

A run marked as having no skill steps faults any such step at the plan and fails the scheduler on one.

### 13. Waiting without turns

This is the largest cost lever after "never resume".

- **No agent below the loop driver ends its turn to wait** (the one exception is the skill-step agent, §12). In Claude Code, a subagent's background shell commands are killed when it ends a turn. Its starter also gets a "waiting on background work" notice, which costs the starter a turn and about 1k tokens of permanent context. In one session, 22 owners sent about 60 such notices and drained the driver with three steps unstarted.
- **Foreground waits** (the source's `await`; larch's `bgjob start` + `bgjob wait` is the natural analog):
  - `run <file> <cmd…>` writes `<file>.pid`, the output to `<file>` and the status to `<file>.exit`. It refuses if any of those already exists, and leaves `<file>.refused`.
  - `wait <file>` blocks for at most 150 s, polling every 5 s. While the command runs it prints `await: running` and touches `<file>`, which counts as progress. Once the command ends it prints the output whole, then `await: exit <status>`, read once.
  - It fails on `refused`, on a missing PID file, or on a dead PID with no exit file. The caller then starts again under the next free `k` (`green-<k>.out`, `landing-<k>.out`).
- **The session agent's watcher wait** is one foreground call of at most 150 s, with the Bash `timeout` parameter at 170000. Every 60 s it prices the session and checks the tripwire; every 5 s it looks for hand-backs. It ends with:
  - `watch: waiting` (exit 0): wait again with no reads;
  - `handback <step>` (exit 0): a `handback.md` newer than its deadline;
  - exit 3: tripwire;
  - exit 4: the session can't be priced;
  - exit 5 with `late <step> <last log line>`: an owner is past its deadline.
- **Deadlines**: at least 10 minutes, and at least 30 for an owner with a CI wait. An owner with any file in its step directory newer than its deadline gets a new deadline from the watcher, with no wake. A wake for late owners happens at most every 10 minutes and names every owner late by then. Under protocol 1, a late owner is stopped with TaskStop and replaced (`why=stale`). Under protocol 2, the harness refuses that TaskStop, so the session agent sends the owner a message that starts `stop:` and starts no successor yet, since the stopped owner may still wait out its fixer or a landing and push. It watches on, records the owner's hand-back (or, when the owner's Agent call ends with none, its reply with `record --reply`), and starts a successor only when that record calls for one: `more` (`why=stale` for an owner asked to stop, `why=more` otherwise) or `successor <step> why=stale`.
- **Messages that carry no decision** get no tool call and no read. These are wait notices, the end of a background command whose output was already read, and statuses read before. This rule appears verbatim in every brief, and a lint enforces it.
- **No agent polls** a log, an output file, a PR or a CI run. Hand-backs, command ends and watcher exits arrive by themselves.
- The 170 s local-command limit keeps each request inside the 5-minute prompt-cache lifetime. The harness moves a foreground command into the background at its timeout or after 180 s; the agent then stops it and leaves the work to CI.

### 14. What a run finds

- **The run owns every child of its epic.** Each issue it files becomes a step at once, inserted first:
  - `bug`: an `issue` step named `b<issue number>`, labeled `bug`;
  - `work`: a step named `w<issue number>`, for work left undone or a finding left for later;
  - `person`: a step named `p<issue number>` on the waiting list, also holding the steps it is told to hold. This covers decisions, findings disputed after 2 rounds, and settings only a person can change.

  A name that clashes gets `-2`, `-3` and so on.
- Filing deduplicates by title: if an open issue with the same title exists, the run comments on it instead, and if a step already works that issue, adds no step.
- A run's `waiting.tsv` or `questions` that is there but can't be read refuses `found`, named, before any write.
- Every filed issue is made a sub-issue of the epic and listed in `found.tsv`, with the merged step it is a bug of, if any.
- An open child that no step works is reported `nostep` at the checkpoint. It becomes a step, or, on the operator's word through a question, it is **moved**: out of the run, open, to another epic or to none. Only todo steps with no PR can move, and only when nothing depends on them. Moving is also refused for a step with no issue, an issue another step shares, and the run's own epic. Dropping a step closes its issue as not planned.
- A bug is never folded into a PR under review. A PR in review is never widened.
- **Self-observation**: an anomaly is any of the following:
  - a helper that fails, or prints what its contract doesn't say;
  - a rule that can't be followed;
  - a state the table can't express;
  - a wrong status or figure;
  - a workaround.

  Log each one in `anomalies.md` as `A<n>.`, saying what, where and what was done instead. Its last line is `Filed as: <issue>`, or `Filed as: -` with the reason (a trade-off is told, not filed).
- **Where skill bugs go**: to the repo named by the `SKILL_BUGS_REPO` setting. Unset (the default), they are logged only, as `Filed as: -`, and named in the session's hand-back. Filing them in the public larch tracker by default would publish a user's repos, PRs and failure output with no person reading them first.
- A newer version of the skill must still read state written by an older one.

### 15. Context limits

- Each worker and owner measures its own last-request context, found by its description in the transcripts, every 30 tool calls. The output is `go-on <context> <requests>`, or `hand-back <context> <requests>` at `CONTEXT` (150k) or over. On `hand-back` it finishes the step in hand, pushes, and hands back `more`.
- Each checkpoint measures the driver's context. At `DRIVER_CONTEXT` (200k) or over, it writes `draining`:
  - the scheduler then starts nothing;
  - agents under way hand back and their steps land;
  - at `drain 0` with no `land` line, the session ends with `next`, and the loop starts a fresh session.

### 16. Cost accounting and the tripwire

**Pricing** reads the session's transcript `.jsonl` and every subagent's transcript plus metadata.

- Each request is counted once, priced by its own model at list price from a price table, with 5-minute and 1-hour cache writes priced apart and long-context surcharges where the table names them.
- It fails on an unpriced model, or on a non-standard speed or tier. Nothing unpriced counts as free.
- An agent's item and role come from its description. The roles are a closed set: `own`, `implement`, `review`, `fix`, `check`, `skill`. Any other description is item `-`, role `other`. An owner's own step agents count under their own step and role. Any other agent started by an agent is charged to the nearest starter whose description names a step, with role `<role>/sub`.
- In loop mode, the newest agent described `session <n>` is the driver. The loop driver gets its own row, keyed `<session key>` and noted `loop driver`. The session agent's rows are keyed `<session key>.<n>`.
- Per agent: requests, requests over 200k, peak context, tokens by kind, cache **rewrites** (a request after the first that wrote at least 20k tokens while reading less than half of the previous context from cache), the number of starts (more than 1 means it was resumed: a violation), first and last request time, cost, description, and **notices** (wait notices received).

Initial price table (USD per million tokens):

| model | input | output | cache read | cache write 5m | cache write 1h |
|---|---|---|---|---|---|
| claude-fable-5-2 | 8 | 40 | 0.20 | 10 | 16 |
| claude-opus-5-5 | 4 | 20 | 0.20 | 5 | 8 |
| claude-sonnet-5-5 | 2 | 10 | 0.10 | 2.50 | 4 |
| claude-haiku-5-5 | 0.10 | 0.50 | 0.01 | 0.125 | 0.20 (×5 over 100k) |

**Tripwire**: it trips when **any average** exceeds `TRIPWIRE` dollars per step (default $20):

1. `finished`: the cost of the agents of the steps on the session's `finished` list (§5.1), over the number of those steps, once there are at least 3;
2. `started`: everything the session spent except skill steps, the driver included, over the steps it started (counted as at least 3). This catches a run where nothing finishes;
3. `skills`: skill-step cost over the targets they serve (counted as at least 3).

When it trips (exit 3, or exit 4 when the session can't be priced):

- start no agent;
- wait in a mode that doesn't end at once on the trip already read;
- wind down with verdict `tripwire`, naming the costliest steps.

Output:

```text
spend <$>
finished <steps> <avg|->
started <n> <avg>
skills <n> <avg>
tripwire <limit> ok | tripwire <limit> tripped <which> <figure>
```

It exits 3 when it trips, and 1 (saying why) when it can't tell. Going on takes a new invocation with a higher limit, or an operator message that sets the limit for this run.

**Protocol 2 (#9155).** These rules hold for a run of protocol 2; under protocol 1 `price`, `watch` and `checkpoint` behave as in version 58.

- **The limit** is the run's own (its `tripwire` file) when set, else `TRIPWIRE`, else 20.
- **What it limits (#9354): each child issue's and each work's own cost.** The tripwire totals each step's own cost: the agent rows and the panel's CLI rows whose item is the step, across every session of the run. A skill step is judged by the `skills` average as before, and a reformat step that never fell back counts toward nothing. A work outside the steps (see "Work outside steps") is limited like a step: its agent rows and its panel's CLI rows, those of item `@<qref>`, are totalled across every session of the run. Only the steps and works this session spent on, those with a row of its own, are judged, so a step that passed the limit in an earlier session does not stop every later one. It trips when any judged step's or work's total passes the limit, and names the costliest: `tripwire <limit> tripped <step|@qref> <total>`. Else it trips when the `skills` average passes the limit. The `finished` and `started` averages are still printed and fill the session row's cells, but they no longer trip it.
- **Rows that count toward no step.** The session agent's rows (role `session`) print on their own line, `session <dollars>`, after `spend` and the `loop` line, as the loop driver's `loop` line does. Neither counts toward any step. Nor does a row of no step (item `-`). A work's rows (item `@<qref>`) count toward that work's own total.
- **Earlier sessions' rows.** `start-run` reads the epic's trusted costs comments and keeps, in `<run>/carried-costs.tsv` (header `key agent item role first last cost`, the times to the second and the cost in dollars to 4 places), every row of another session whose item is not `-` and whose role is not `session` or `loop`. It prints `carried <rows> rows of <sessions> sessions`. A costs comment it can't read prints `carried unread session <key>: <why>` and is left out; a costs comment it reads but some of whose lines it rejects prints `carried unread session <key>: <n> lines rejected`, and its other rows are carried; a session with a timeline but no costs comment (one that stopped before a priced checkpoint) prints `carried unread session <key>: no costs comment`; a failed read prints `carried unread <why>` and keeps no file. It writes `<run>/carried-partial` before it reads and empties it when it carried every row, else leaves its `carried unread` lines there. While the file holds any text, the `steps` line ends with the word `partial`. A row counts once: a `cli:` row by its key and its first and last times (a reviewer's own call and the call it makes for another reviewer in one round share a key), an agent's row by its agent, and this session's row wins over a carried one. A session recorded late after `start-run` counts from the next session's start.
- **Its lines.** Under protocol 2 the lines are:

  ```text
  spend <$>
  loop <$>
  session <$>
  finished <steps> <avg|->
  started <n> <avg>
  skills <n> <avg>
  steps <n> <costliest step or work> <$> [partial]
  tripwire <limit> ok | tripwire <limit> tripped <step|@qref|skills> <figure>
  ```

  `steps` counts the steps and works this session spent on and names the costliest of them, on a tie the first step in the state table's order, then the first work by its key. With none it reads `steps 0 - -`.
- **`tripwire --run <dir> --set <dollars>`** writes the run's limit, writes it into the run's loop directory's `tripwire` file when the run belongs to a loop, removes the run's kept trip, and prints `limit <dollars> set` followed by `<loop directory>/tripwire` when it kept it there. When the session has been priced it then prints the tripwire's lines judged again at the new limit, from the last pricing's figures (the `steps` line's total and the `skills` average; lines priced before #9354, with no `steps` line, by their three averages), and exits 3 when they still trip. A limit that is no positive dollar amount exits 1 with nothing changed. Without `--set` it prints the last pricing's lines, exit 3 when they trip and 1 before any pricing.
- **The loop line.** A checkpoint or a wait prints `loop <dollars>` after `spend` when the session has a loop driver's row. It counts in no average and not in `spend`.
- **The kept trip.** A wait or checkpoint that trips or cannot price the session creates the run's `tripped` record exclusively, holding `tripped <limit> <which> <figure>` or `tripped - unpriced: <first line of the reason>`. Later prices leave it as it is until `tripwire --set` removes it. A checkpoint exits 3 while it exists.
- **Waits.** A `watch` wait prices at its start and then every `WATCH_SECONDS`, and keeps pricing after a trip. `watch --tripped` ends neither on a trip nor on an unpriced session, only on a hand-back, a late owner, or its time.
- **Kept for the loop.** `loop-start` reads the loop directory's `tripwire` file and prints `tripwire <dollars>`, or `tripwire none` without one, and passes it as the brief's `{{tripwire}}`. The session agent sets it as its run's limit with `tripwire --run <run> --set <dollars>` right after `start-run`. The limit holds until the operator sets another, or the loop ends `done`, when `loop-end` removes the file.
- **`loop-end` on a tripwire stop.** After `stop tripwire <why>` it prints, tab-separated, `tripped <limit> <which> <figure>` (the session's run's kept trip, its spaces as tabs; an unpriced trip keeps its words after `tripped -`), then `raise <command>`, the full command that sets a new limit for that run, each path single-quoted and `<dollars>` left for the operator, then the resume line. The run is the hand-back's when its `run.tsv` names this epic, session and session id, else the newest such run beside the loop's. With no kept trip it reads the run's last tripwire lines, pricing nothing: their `tripped` line when they trip, `tripped <limit> unread: its figures are under the limit, as last priced` when they don't, and `tripped - unread: <why>` when they can't be read. With no run of the session it prints `tripped - unread: no run of session <n>` and no `raise` line.

### 17. Checkpoints

Run a checkpoint after every hand-back, every merge, every change of the waiting list, and before the session ends. In order:

1. Price the session, check the tripwire, measure the driver's context and set `draining` if over.
2. Re-read the epic body and rewrite its three blocks, then this session's three comments (§4.1). The costs comment gets this session's row, plus a driver line (time of last request, requests, context, dollars, steps finished), at most one line per 10 minutes plus the last one.
3. Comment on the epic if the plan changed.
4. Sync the child issues (§18).

Output:

```text
checkpoint <time> <epic>
steps <count> <done> <merged> <agreed> <review> <doing> <todo> <dropped>
plan <rows> <noted|unchanged|unnoted why>
driver <context> <ok|over>
continuation <written|none|refused why|dropped>
<the sync's lines>
<the tripwire's lines>
waiting <…>   (one per row)
```

It exits 3 or 4 as the tripwire does. It writes the body first, then the comments. It fails with nothing written if the epic can't be read or the body can't be written. A run's `waiting.tsv` or `questions` (under protocol 2 also `adds` and `parked`) that is there but can't be read refuses it, named, before any write of its own (protocol 2's approvals restore runs first), even when its sync asks nothing. A comment the forge refuses is reported and written again at the next checkpoint. Nothing reaches the epic before the first checkpoint, which follows the plan draft.

A session that died without its last checkpoint can be recorded afterwards from its transcripts, with no averages.

### 18. Child issue sync

- Wanted status:
  - To do while the step is todo with no PR;
  - In progress from doing to merged, and whenever the step has a PR;
  - closed once the step is done or dropped.

  Shared issues follow §5.1. Repair any open child whose status differs.
- Issues of the plan, and issues the run filed, that are not sub-issues of the epic are adopted, unless they were moved out. An adoption the forge refuses for the parent's 100 sub-issues, or because the issue already has another parent, is reported `differs <step> <issue> not adopted: child limit` (or `another parent`), marked once on the epic, and never tried again, as [the child limit](#child-issues-and-the-epics-end) says (#9356). Any other refusal is reported `differs <step> <issue> not adopted: <why>` and becomes a question row.
- A run's `waiting.tsv` or `questions` (under protocol 2 also `adds` and `parked`) that is there but can't be read refuses the sync, named, before any write.
- Output:

  ```text
  repaired <step> <issue> <status>
  adopted <issue>
  differs <step> <issue> <what>
  unadopted <issue> <why>
  nostep <issue> <status>
  children <count> <done> <in progress> <to do> <other> <no step's>
  ```
- `differs <step> <issue> closed, step is …`: a PR's merge closed it through a closing keyword. Find the closer from the issue's timeline. If a merged PR closed it, reopen it with a comment naming that PR and the step, and set its wanted status. If a person or a direct push closed it, change nothing and raise a question. On the operator's word, reopen it, or close or drop the step.
- `nostep`: see §14.

### 19. The loop driver

Invocation: `/implement-epic <epic> [<continuation file>]`. `<epic>` is `<owner>/<repo>#<n>` or `<n>` in the current repo (GitHub), `<group>&<iid>` (GitLab), or its URL. The reference picks the forge.

It keeps its context tiny. It runs one helper, reads its output and one hand-back per session, and never reads a state table, a diff or a log.

1. **start** `<scratch> <epic> [<continuation file>]` prints:

   ```text
   loop <dir>
   session <n>
   continuation <file|epic>
   answers <file|none>
   steps <…>
   spend <$> <avg finished> <avg started>
   description session <n>
   prompt <whole Agent prompt>
   ```

   `n` is one more than any earlier session agent's number. The continuation is the file given on the first pass. After that it is the one the last session handed back with `next`, or with `blocked` once answered. Otherwise it is `epic`, meaning the epic's continuation block. The driver reports those lines to the operator in a few lines.
2. Make the Agent call: general-purpose, model Opus, description `session <n>`, and the prompt verbatim.
3. **end** `<loop dir>` reads `session-<n>.md` and prints one of:
   - `start <continuation>`: relay the report and loop;
   - `start broken <why>`: the hand-back is missing or malformed; start one more session from the epic;
   - `stop broken`: a second malformed hand-back in a row;
   - `ask blocked <why>` followed by `question <ref> <holds> <question>` lines (the blocked run's question rows, kept in `asked.tsv`). Put each to the operator, one at a time, with AskUserQuestion: the row's own options, or "go ahead" and "hold", with free text allowed. Record each answer verbatim with **answer** `<loop dir> <ref> <answer>`. With one or more answers, loop; the next start moves `answers.md` to `answers-<n>.md` and names it in the prompt. With none, the run ends with the resume line;
   - `stop <blocked|tripwire|denied> <why>`, then `resume /implement-epic <epic>`;
   - `done`, then the summary (§20). Print it for the operator to post.
4. An operator message sent while a session runs is forwarded to that session agent verbatim with SendMessage. The loop driver acts on none of it itself.
5. A wait notice from the session agent should never come. If one does, take it with no tool call and no text.

### 20. The session agent

1. **Start**: create the run directory `<scratch>/implement-epic/<epic>-<UTC>/`, read the epic, and load the state block if one exists. It refuses a closed epic. It records the description `session <n>`.
2. **Plan** (§6), or with a state: check the waiting list (§21) and run the scheduler. Then read the continuation: the given file, or the epic's block. Do its `First` and `Instructions` before the first scheduler pass. **The state block governs.** A continuation line that contradicts it is an anomaly, and the state wins. Apply any operator answers: write each into the epic and settle its row.
3. **Watch** while agents work (§13).
4. **Act on every scheduler line** in order (§7).
5. **One step**: start it, write the owner's brief, set its deadline, make the Agent call, then record the hand-back and checkpoint. Act on `next`:
   - `merged`: run the post-merge checks;
   - `agreed`: land it;
   - `more`: start a successor;
   - `already-done`: nothing more;
   - `escalate disputed`: a person step holding this one, with both readings;
   - `escalate question`: an issue for the issue's owner, put on the waiting list as a `decision` row holding the step;
   - `escalate infra`: a question row;
   - `escalate stuck`: a successor with the reason in its context;
   - `found`: a `bug` step, or a `work` step for a finding left for later.
6. **Landing** for what no owner landed: steps with a `merge_after`, a check around the merge, an approval, a `blocked` landing, an older run's agreed steps, and reformats.
7. **Findings**: see §14.
8. **Skill steps**: see §12.
9. **End** with one verdict: `next`, `blocked`, `tripwire`, `denied` or `done`.
   - **done**: read the epic's `## Exit` list. An item the state shows to hold holds: all children closed, every non-reformat PR reviewed to agreement, default-branch CI green at the last merge. An item no step covers becomes a step, and the run goes on. Otherwise, close the epic. It closes only if every step is done or dropped, every child is closed and the waiting list is empty; otherwise it lists what is open and closes nothing. An epic already closed is reported `already-closed`. Then write `summary.md`: one to three short plain paragraphs on what the epic set out to fix and what changed. A helper prepends the header:

     ```text
     FYI: Epic done: <url>
     <title>
     Child Issues: <n>
     Affected Repos:
     <one URL per line>
     Summary: <the summary>
     ```

   - **Any other verdict**: write `continue.md` with exactly the headings `#### Where the run stands`, `#### First` and `#### Instructions` (`none.` if there are none). No level 1 to 3 heading, no block markers, at most 60 lines. For blocked, tripwire and denied, say exactly what holds the run and what to do once it is settled.
   - Once no background command runs, checkpoint (note `epic closed` at done). Hand back in at most 30 lines, also written to `<loop>/session-<n>.md`:

     ```text
     session: <n>
     verdict: <next|done|blocked|tripwire|denied>
     run: <run dir>
     continuation: <path|none>
     summary: <path|none>
     why: <one line>
     ```

     Then the report: steps by state, children by status, merged PRs with URLs, what waits with URLs, issues filed, the epic's state, anomalies, and the spend with its averages.

The driver reports to nobody while it works. Everything it would tell the operator goes into the epic (question rows, checkpoint notes, anomalies) and into its hand-back.

### 21. Waiting list and questions

- `add <kind> <ref> <holds> <why>`: adding a ref that is already listed keeps the existing row. A question gets the next `q<n>`: one more than any this run directory gave or the list holds. The add is logged in the timeline: a question as `ask`, under its first held step or `-`; a decision, and a person step that holds others, as `escalate held for <ref>: <why>` under each held step.
- `check` asks the forge about each non-question row:
  - an approval PR merged or closed, a decision issue closed, or a person step's issue closed: the row is settled;
  - an agreed step's PR the forge would now merge: settled as `approved`, and the driver lands it.

  A skill step's PRs stay listed until they are merged or closed. It then prints what still waits.
- `settle <ref>`: a question's settling is logged as `answer` where it was asked.
- A run's `waiting.tsv`, or the `questions` an add counts on or the `parked` a check or settle adds to, that is there but can't be read refuses the add, check or settle, named, before any write.
- **A question is a row, never a dialog.** A dialog stops the driver while agents keep handing back into a context that has lapsed. In two measured sessions, dialogs held drivers for 11 h and 1.3 h, and forced 280k to 430k tokens of cache rewrites. No answer changed a step that was under way. The run goes on with everything the question doesn't hold.
- **The run stops for three things alone**: the tripwire, a denied right (a push, a merge, an API), and `blocked`. For anything else it acts, records what it did, and goes on.

**Invariants a lint test must enforce**:

- no level-4 brief names the Agent tool or tells its agent to start, launch or spawn one;
- every brief, SKILL.md and the session brief contain the no-decision-message sentence;
- every brief that needs them contains the heredoc sentence and the Bash `timeout` sentence;
- every level-4 brief contains the clone-call sentence.
