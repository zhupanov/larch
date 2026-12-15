# /implement-epic

`/implement-epic <epic> [<continuation file>]` drives one epic's plan of steps to done across a chain of fresh sessions. The epic is an `[EPIC]` GitHub issue (a legacy `[UMBRELLA]` one is also accepted) or a GitLab group epic; its children may sit in several repositories. The full behavior is specified in issue #9096; this page is the skill's interface: its configuration, the blocks it writes, and the commands behind it.

`<epic>` is a full reference (`owner/repo#N`, `group&IID`, or a GitHub or GitLab URL) or a bare `N`, `#N`, or `&IID`. A bare argument resolves through the checkout's `[larch-epics]` table in `tools-config.toml` when it is set, and otherwise in the checkout's own GitHub repository; `&IID` needs `epic_group_url`. See [Where epics live](configuration-and-permissions.md#where-epics-live).

The skill's prompts hold only the judgment calls. Every deterministic operation is a `larch implement-epic <verb>` command behind `scripts/larch.sh`, and every forge operation goes through larch's forge layer (`larch_core::implement_epic::forge::RunForge`, bound to GitHub or GitLab by the epic's reference), never through `gh` or `glab`.

## Agents

| Level | Role | Model | Description |
|---|---|---|---|
| 1 | loop driver (`SKILL.md`) | the operator's session | - |
| 2 | session agent (`references/session.md`) | Opus | `session <n>` |
| 3 | step owner (`references/owner.md`) | Opus | `<step> own[ n]` |
| 3 | skill-step agent (`references/skill-step.md`) | Opus | `<step> skill[ 2]` |
| 4 | implementer, reviewer, fixer, checker | Opus | `<step> implement[ n]`, `<step> review`, `<step> fix <n>`, `<step> check <n>` |

An agent is never resumed. Briefs are filled into files by `brief`, and an Agent call's prompt is one line pointing at the file. Level-4 briefs never ask for an agent; a unit test in `crates/larch-core/src/implement_epic/brief.rs` lints the shipped briefs for that and for the required sentences.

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
| `TRIPWIRE` | 20 | USD per step, for any average |
| `TRIPWIRE_STEPS` | 3 | minimum count for each average |
| `DRIVER_CONTEXT` | 200000 | tokens before the session drains |
| `CONTEXT` | 150000 | tokens before an agent hands back `more` |
| `AWAIT_SECONDS` / `AWAIT_POLL` | 150 / 5 | one watcher wait / its poll |
| `WATCH_SECONDS` | 60 | pricing interval inside a wait |
| `WAKE_SECONDS` | 600 | minimum gap between late-owner wakes |
| `MERGE_METHOD` | `squash,merge,rebase` | order of methods tried (GitHub; GitLab uses the project's method) |
| `LAND_LOCKS` | `$TMPDIR/implement-epic-locks.<uid>` | machine-wide landing locks and, under protocol 2, each epic's write and loop locks (`/tmp` when `TMPDIR` is unset) |
| `SKILL_BUGS_REPO` | unset (log only) | where the skill's own bugs are filed |
| `PROTOCOL` | 1 | the protocol a new loop takes: `1` or `2`; read only when a loop is created |
| `LOOP_PID` | unset (larch finds it) | the loop's process, a process id; read by `loop-start` and `loop-end` under protocol 2 |
| `PRICES` | unset (the shipped file) | protocol 2: a prices file read in place of `skills/implement-epic/prices.tsv`; a file that can't be read is named |
| `REVIEWERS` | unset (the shipped file) | a pins file read in place of `skills/implement-epic/reviewers.tsv`; a file that doesn't exist is refused |
| `PROBE_SECONDS` | 30 | each reviewer probe command's limit, in seconds; a fraction such as `0.5` is allowed |
| `GRACE_SECONDS` | 2 | seconds between a timed-out probe's TERM and its KILL; a fraction is allowed |

Fixed limits: owner deadline at least 10 minutes, 30 with a CI wait; local command timeout 170 s through the Bash `timeout` parameter; CI wait 30 s poll, 7200 s limit, 2 infrastructure retries per job, 60 s no-CI probe; a slow job is more than 2 times and 120 s over the base branch's same-named job; landing 5 tries, lock poll 10 s, lock note every 300 s; an epic's write lock (protocol 2) waited for at most 300 s at a 1 s poll, and a changed body read at most 5 times; post-merge wait 3600 s; continuation at most 60 lines; a comment continues past 65,000 characters.

Foreground waits use larch's `bgjob start` and `bgjob wait --max-wait-s 150` with the step directory as the job's tmpdir, so the job's files count as the owner's progress.

## Clones

As soon as a step merges, every clone and every build artifact made while implementing, reviewing, fixing, or checking it is deleted. The step's records stay: `log.md`, hand-backs, briefs, round files (`findings-*.md`, `answers-*.md`), and `bgjob` status files.

- `brief` makes each worker a new empty directory, `steps/<step>/clones/<role>-<n>` under the run directory, and fills its path into the brief as `{{clone}}`. `clone` makes its clones in the same `steps/<step>/clones/` directory. Workers clone there and nowhere else.
- `clean --run <run> --step <step>` deletes each entry of `steps/<step>/clones/` in this session's run directory and in every earlier session's run directory of the same epic beside it (the run's scratch roots). It prints `removed <path> <bytes>` for each entry and `freed <step> <bytes>` last. It follows no symlink: a symlink entry is removed as a link, and a `steps`, step, or `clones` directory that is a symlink or no directory is reported as `kept <path> not a directory of the run` and left alone. It refuses a step that is not `merged` or `done` unless every PR of the step reads merged on the forge, which covers an owner that lands its own step before its hand-back is recorded.
- A clone that a running process works in (its working directory is inside the clone, read from `/proc` or `lsof`) is kept and reported as `busy <path> process`; when the processes cannot be read, every clone is `busy <path> unknown`. Each `checkpoint` retries the cleanup for every `merged` or `done` step and prints its lines when it found something.
- The driver runs `clean` right after a `record` or `land-record` that leaves a step `merged` or `done` (a `merged` or `already-done` hand-back, a `merged` landing). An owner that lands its own step runs it after the landing merges.

## Protocols

A run has a protocol number. Protocol 1 is version 58's behavior; protocol 2 is the fuller behavior epic #9138 builds. Until that epic makes protocol 2 the default, `LARCH_IMPLEMENT_EPIC_PROTOCOL=2` is the only way to choose it.

- **The loop's pin.** `loop-start` decides the loop's protocol before it writes anything else into the loop directory. A `protocol` file (`1` or `2`, one line) pins it, and any other content is refused. A loop directory with a `sessions` file and no `protocol` file was made by version 58: it is protocol 1, and no `protocol` file is written into it. A new loop takes the setting and, once that protocol's session brief is found, writes it to `protocol` before taking a session number, so a `loop-start` refused for want of that brief leaves no pin. The pin never changes afterwards, whatever the setting or the installed larch says.
- **What `loop-start` prints.** Under protocol 1, the same eight lines as version 58. Under protocol 2, one more line first: `protocol`, a tab, and `2`; and `transcript <path>` before the `prompt` line (see [Transcripts](#transcripts)).
- **The session brief.** Protocol 1 fills `references/session.md`. Protocol 2 fills `references/v2/session.md`, with two more values, `{{protocol}}` and `{{transcript}}`; when the installed skill has no such file, `loop-start` refuses with `protocol 2 has no session brief in this larch` before taking a session number.
- **The run's protocol.** `start-run --protocol <1|2>` (default `1`) writes `<run>/protocol`. A run directory without that file is protocol 1. Version 58's brief never passes the flag, so a version-58 session is protocol 1 whatever larch is installed.

### One writer machine per epic

Neither forge offers a conditional write of an issue body or a group epic's description. Under protocol 2, three guards keep an epic's records from being overwritten (#9144). Under protocol 1, `checkpoint`, `loop-start` and `loop-end` behave as version 58's: no lock, one compare-before-write with no retry, no guard.

The boundary: one machine writes an epic's records at a time. The locks are local files on that machine. Across machines, the compare-before-write and the later-session guard narrow the window but cannot close it, since neither forge can refuse a stale write.

- **Where the locks live.** In the `LAND_LOCKS` directory, beside the landing locks. An epic's name there is `epic-<hex>`, the SHA-256 of `<forge> <host> <epic reference>` (`github` or `gitlab`, the host larch's forge binding talks to, the full reference), so `acme/x&1` and `acme-x&1` never share a lock. The write lock is `epic-<hex>.write`; the loop lock is `epic-<hex>.loop`.
- **The write lock.** `checkpoint`, with any flag, holds it from its read of the epic to the end of its body write. Its line is `<pid> <verb> of <epic> <session key>`, written aside and linked into place. A lock whose process is gone is taken over. A waiter polls every second for up to 300 seconds, then is refused with `the epic's lock <path> is held by <line>: the epic is left as it is`. So a command that can wait for it needs a Bash `timeout` above 300 s: the skill gives `loop-start` and `loop-end` 310000, and the protocol-2 session brief must give its `checkpoint` the same when it is written.
- **Read again, make again.** Inside the lock, each try reads the epic, runs the later-session guard, composes the body from that read, and writes it with the compare-before-write. A body that changed since the read (a person's edit, a writer on another machine) is made again on a new read. After 5 reads that each found it changed, the checkpoint is refused with `the epic's description changed between the read and the write, 5 times: the epic is left as it is; run it again`, writing nothing.
- **A write whose answer was lost.** When the write fails with a timeout or another failure that is neither a refusal nor a change since the read, the checkpoint reads the epic again. Its own body there means the write went through. Anything else is made again on that read, and the try counts.
- **The later-session guard.** The state block's first line is a hidden writer line, `<!-- implement-epic:writer <session key> <started> -->`, `<started>` being when the session's run started, `YYYY-MM-DDTHH:MM:SSZ`. Every protocol-2 checkpoint writes it. On every read, the checkpoint is refused, writing nothing, when the writer line or a trusted per-session comment whose key begins with a start time (`YYYYMMDDTHHMMSSZ`) names another session that started strictly later: `refused later session <key> started <time>: this session's state is behind it, so the epic is left as it is; end this session`. A session that sees it starts nothing and ends at once. Comment keys of another form are ignored, and a tie is not later.
- **One loop per epic.** `loop-start` takes the loop lock under the write lock before it writes anything into the loop directory or takes a session number. The loop's process is `LOOP_PID`, else the nearest ancestor of the larch process whose command name is none of `sh bash zsh dash ash ksh mksh busybox env nice nohup`. The lock's line is `<pid>`, `<start time or ->` as `ps` gives it, `<loop directory>`, and a mark of this start's own pid and a random token, tab-separated. A lock naming another loop's live process with that start time refuses the start: `a live loop of <epic> runs: process <pid>, loop <dir>, holds <path>. Go on in that session, or end it first: a loop whose process is gone is taken over`. No lock, the loop's own process, a gone process, or a pid now held by a process started later is taken. A start that fails, or is stopped by `TERM`, `INT` or `HUP`, before printing its prompt puts the lock back as it found it, under the write lock, and only while the lock still holds its own line. `loop-end` lets go of it, when it holds this loop's process, at every end but `start`.

### Transcripts

Pricing, the watcher, and context measurement read the Claude Code transcripts of the loop driver (the operator's own session) and of its subagents. An agent's transcript is `<transcript without .jsonl>/subagents/agent-<id>.jsonl`, with its description in `agent-<id>.meta.json` beside it. Under protocol 1, `price`, `watch`, `context`, and `checkpoint` take the newest directory under `~/.claude/projects/<current directory as a key>` that holds an agent described `session <n>`, as version 58 does. Under protocol 2 (#9150) nothing is guessed:

- **The loop driver's transcript.** `loop-start` and `start-run` take `--transcript <path to a .jsonl>`. Without it, when `CLAUDE_CODE_SESSION_ID` is set, they read `<config>/projects/*/<id>.jsonl`, `<config>` being `CLAUDE_CONFIG_DIR` when set and non-empty, else `$HOME/.claude`. No match fails naming the pattern; two matches fail naming both. With neither, the command fails with `no transcript named, and no CLAUDE_CODE_SESSION_ID to find it by: pass --transcript`. The current directory is never used.
- **Passed to the session.** `loop-start` prints `transcript <path>` before its `prompt` line and fills `{{transcript}}` in the session brief. `start-run` writes the path to `<run>/transcript`, and `price`, `watch`, `context`, and `checkpoint` read it from there. With no such file they use the session's binding, else they report the transcript unknown. Their `--transcripts <session directory>` flag stays an explicit local override for tests and repairs.
- **Path rules.** A transcript path from a run directory, a binding, or `--transcript` is accepted only when it is a regular file, not a symbolic link, named `<id>.jsonl`, and lies beneath `<config>/projects` once `..` and links in its directories are resolved. Anything else fails with the path and the rule it broke. Epic text and comments are never read for a path.
- **Session numbers.** A new session's number is one more than the greatest of the loop's `sessions` ledger and every `n` of a subagent of the loop driver's transcript described exactly `session <n>`, so `session <n>` names one agent even when two loops share a conversation.
- **Bindings.** A per-machine file records which transcript belongs to which session: `$XDG_STATE_HOME/larch/implement-epic/bindings/<session key>` when `XDG_STATE_HOME` is set and absolute, else under `$HOME/.local/state/`. It is written atomically, kept after the run, and holds tab-separated lines `epic`, `loop`, `session`, `number`, `transcript`, and `transcript_id` once each, then one `agent <id>` line per agent of the session. Each protocol-2 checkpoint adds the agents it priced that the binding doesn't list yet, in the order first seen, and writes nothing when the session has no binding. A binding naming another epic, or a session key other than its file name, reads as absent.
- **The record.** Each protocol-2 checkpoint writes `transcript <id>` (the loop driver's transcript's name without `.jsonl`, Claude Code's session id) into the session's costs comment, and `/audit-implement-epic` reads it. The id names no path.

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

## Agent cost rows

Under protocol 1 the costs comment, its row header, and its counts are exactly version 58's. Under protocol 2 (#9151) each agent's row says more, and the comment is read by name.

- **The comment's shape.** Its text is parts separated by one blank line. A table part is a line `table <name>`, then a tab-separated header, then its rows. Every other part is one tagged line whose first word says what it is: `driver`, `context`, `prices read`, `transcript`, and the price lines. A reader finds a table by its name and a column by its header name, and skips a table or column it doesn't know. A comment whose first line is version 58's row header is read as version 58's.
- **`table agents`.** One row per agent, with columns `key`, `agent`, `item`, `role`, `model`, `requests`, `over_200k`, `peak`, `input`, `output`, `cache_read`, `write_5m`, `write_1h`, `rewrites`, `rewritten`, `starts`, `notices`, `first`, `last`, `cost`, `description`, `to_150k`, `to_200k`, `to_250k`, `past_250k`, `opening`, `written_at`, `first_id`, `last_id`.
  - `agent` is the `<id>` of the agent's `agent-<id>.jsonl`, or `loop` for the loop driver. `model` lists the distinct models of its requests, sorted and comma-separated.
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
| `costs` | comment per session | the loop driver's row (key `<session key>`), the session's agent rows (key `<session key>.<n>`), driver lines, the session agent's `context <tokens> <ok\|over>` line, under protocol 2 the `prices read <YYYY-MM-DD>` line, and the price lines (`spend`, `finished`, `started`, `skills`, `tripwire`) when the checkpoint priced the tripwire; under protocol 2 the rows are `table agents` and every part is separated by a blank line (see [Agent cost rows](#agent-cost-rows)) |

Each per-session comment starts with `<!-- implement-epic:<name>:<session key> -->`, holds its text in a fence longer than any backtick run inside it, is edited in place at each checkpoint, and continues in `<!-- implement-epic:<name>:<session key>:2 -->` and so on. Round files on PRs are trusted from any account with write access, so a run can change operator or token (section 4.5). The per-session epic comments are matched by marker among comments by accounts with write access on GitHub; on GitLab, where larch reads no group membership, only the run account's epic notes count. Both rules fail closed. The first checkpoint replaces the plan's own first table whose first column is `Step`.

Under protocol 2 the state block's first line is the hidden writer line (see [One writer machine per epic](#one-writer-machine-per-epic)) and its next is `Protocol: 2`. A state block without that line is protocol 1, and `Protocol: 1` is never written. Every reader refuses a block naming another number with `this epic's records are protocol <n>, newer than this larch reads`. A protocol-1 session on protocol-2 records is refused, and so is a protocol-2 session on protocol-1 records until a later change migrates them. An epic with no state block may start under either protocol.

Under protocol 2 each body block's marks must pair: no marks, or one begin mark followed later by one end mark, outside code fences. Any other arrangement is refused with `the epic's <name> block is broken: its begin and end marks don't pair. Mend the description by hand`, and a checkpoint writes nothing. Every command that reads the state block (`start-run`, `loop-start`'s `steps` line, `draft`, the checkpoint, and `audit-implement-epic collect`) goes through one reader. `loop-start` prints `steps none` only when there is no state block; a block it can't read fails `loop-start` with the reader's message, and the audit reports it as a fault.

### Tables

`state.tsv` columns: `step kind issue blocked_by merge_after state mr head review rounds blocking other capped red_after note`, tab-separated with a header and `-` for empty. Kinds are `issue`, `skill`, `person`, `chore`, `reformat`; states `todo`, `doing`, `review`, `agreed`, `merged`, `done`, `dropped`. Every change is validated (every blocker a step, no cycle over `blocked_by` and `merge_after`) and a refused change leaves the table as it was. `waiting.tsv` is `kind ref holds since why` with kinds `approval`, `decision`, `person`, `question` (`q1`, `q2`, ...). `found.tsv` is `issue step bug_of`; `moved.tsv` is `issue to`.

Under protocol 1 every table has this fixed header in this order. Under protocol 2 each table is declared once as a list of columns, each with a name, optional older names, and an optional default, and is read by column name: the header's columns may come in any order, a column named twice, an unknown column, or a row with another number of cells than the header is refused, and a declared column the header lacks reads as its default (refused when it has none). A protocol-2 writer writes the declared names in declared order.

Protocol 2's tables record more. Protocol 1's tables, their validation, and every verb that reads or writes them stay as above.

- **`state.tsv`** is `step kind issue blocked_by merge_after state mr head review rounds blocking other capped red_after note decided_alone`. `decided_alone` counts the step's findings its owner settled alone after the review cap, or is `-`, unknown. A new step (`draft`, `add`, a found step) gets `0`. A version-58 table lacks the column and reads it as `-`, since a step version 58 worked may have had findings decided alone that nobody counted. `set <step> decided_alone=<n>` takes a count; `-` can't be set.
- **`found.tsv`** is `issue found_in against filed adopt`. `found_in` is the step the issue was found in, or `-` for none. `against` is the merged step it is a bug of, `none` for a bug of no merged step, or `-` for unknown. `filed` is the UTC date of filing, `YYYY-MM-DD`, or `-`. `adopt` is `-`, or exactly `no: child limit` when the forge refused to make the issue a child for its child limit. Version 58's `step` reads as `found_in` and its `bug_of` as `against` (a `bug_of` of `-` stays unknown, never `none`); its missing `filed` and `adopt` read as `-`. The reader checks form only, since a found row outlives a re-planned step; `found` names steps of the table.
- **`waiting.tsv`** also takes the kind `author`: an agreed step whose PR its author is to merge. Its `ref` is a PR reference (`owner/repo#<n>` on GitHub, `group/project!<n>` on GitLab) and `holds` names the steps whose PR it is. `waiting-add --kind author` refuses any other ref, including an issue the run knows (the epic, a step's issue, a found or moved row's issue), which on GitHub has a PR's form. Nothing settles an author row yet: `waiting-check` prints its `waiting author ...` line and keeps it, so the run never lands a step it holds.
- **References.** Each `blocked_by` and `merge_after` item is a step or `<step>:agreed`, never the row's own step. Anything else after a `:` is refused, and so is a step named both plain and with `:agreed` in one cell. Each step has two events, its agreement and its merge. Its agreement waits for each plain `blocked_by` step's merge and each `blocked_by` `<step>:agreed`'s agreement. Its merge waits for its own agreement, each plain `merge_after` step's merge, and each `merge_after` `<step>:agreed`'s agreement. An agreement is freed by `agreed`, `merged` or `done`; a merge by `merged` or `done`; a `dropped` step frees neither. The cycle check runs over these events and refuses a table whose steps wait for each other in a circle, naming one. So "A merges after B:agreed" with "B merges after A" is accepted, while two steps each blocked by the other, plain or `:agreed`, are refused. `next` starts or resumes a step only when its `blocked_by` items are freed, and prints `land <step>` only when its `merge_after` items are freed.

### Round files on a PR

A final findings or answers file is posted on the step's first PR as a comment whose first line is `<!-- implement-epic:<step>:<file> -->`, then one line saying what it is, then the file in a fence. `round-fetch` restores only comments by accounts with write access (GitHub author association `OWNER`, `MEMBER`, or `COLLABORATOR`; GitLab Developer or above), the latest of each name, and never overwrites a file.

### Reformat and chore blocks

A reformat step's issue holds one fenced `reformat` block of plain-word commands whose first word is an allowed formatter or runner (`make` with no variables, `npx`/`uvx`/`uv run`/`npm exec` of a known formatter, `npm run`, `pre-commit run`, `cargo fmt`, or a known formatter). A chore issue carries `<!-- implement-epic:chore -->` and one fenced `chore` block of `close-pr`, `delete-branch`, and `close-issue` lines. Both blocks are trusted only when the issue's author and last editor have write access; otherwise the step becomes a question row.

### Clones

`clone --run <run> --step <step> [--prs <PR>[,<PR>...]] [--branch <name>]` gives one agent a fresh clone of a step in `<run>/steps/<step>/clones/<step>-<n>`, `n` the first number whose directory does not exist. The directory is claimed by creating it exclusively, so concurrent calls never share one, and `clone` never reuses or removes a clone; `clean` deletes it once the step merges. The step's PRs are its `mr` column, or `--prs` (change references of the run's forge). Each unmerged PR's branch is read from its source project, the fork for a fork PR; an unmerged PR whose source project the forge cannot name, as for a deleted fork, is refused with exit 1 before anything is cloned. The clone is of the last unmerged PR's source project, else the last PR's project, else the issue's; a step with no issue is refused. It is checked out at the last unmerged PR's branch, or with none at the project's default branch or `--branch`. Every other unmerged PR's branch is a local branch: tracking `origin` when its source project is the cloned project, else fetched untracked from a remote `project-<n>`, `n` counting the other projects in order of appearance, since git refuses some project names, such as `<owner>/x.lock`, as remote names. One branch name in two projects is refused, since a clone holds one. A merged PR is never fetched, and a PR closed without merging counts as unmerged. The output is tab-separated: `cloned <dir> <commit>`, then `pr <PR> <branch> <target> <head>` per PR in order, the head the clone's own and `-` for a merged PR.

## Child issues and the epic's end

Under protocol 2 (#9167), `step`, `checkpoint`, `sync`, and `finish` change as below. Under protocol 1 they take, print, and decide what they did before, and `done` is an unknown operation.

- **`step --run <run> done <step> <why>`.** It moves a `todo` or `doing` step whose issue's Done-when holds with no PR to `done`. It is refused for a step with no issue (`close` is for those), a step with its own PR (it closes by `close` once that merges), and a blank or multi-line why. In order, it logs `note: done with no PR: <why>` in the step's log unless that text is there already, writes the state, sets the issue's status, posts `Step <step> is done with no PR or review of its own: its Done-when holds with no change to make. <why> (/implement-epic)` on the issue unless a comment with exactly that body is there, and closes the issue Done once every step sharing it is finished, else prints `kept <issue> <steps>`. A retry after a failure finds the step `done` and repeats nothing done already. No review is recorded: `mr`, `head`, and `review` stay `-`.
- **Status.** An issue is To do while its steps haven't begun, In progress once one has begun or has a PR, and closed once all are finished: Done when one of them is `done`, won't-do when all are `dropped`.
- **`reopen --run <run> --person <step>`.** It carries out the operator's answer to the checkpoint's question about an issue a person or a direct push closed while its step was unfinished. It is refused without `--person`, for a step with no issue, and for a `merged`, `done`, or `dropped` step. An open issue prints `open <issue>`. Otherwise it reopens the issue with `Reopened on the operator's word: step <step> of the epic is <state>; it was closed by <login or ->.`, sets the status its steps want, settles that question when it is on the waiting list, and prints `reopened <issue> <login or ->` and `status <issue> <status>`. `reopen` is a new command, so it works under either protocol.
- **Who closed it.** `RunForge::closed_by` gives a person's or a push's close with the closer's login when the forge names one: the actor of GitHub's last `closed` event, the `user.username` of GitLab's last closing state event.
- **Counts.** The child line stays `children <count> <done> <in progress> <to do> <other> <no step's>`. `done` is a child closed as completed or open with a Done status; `in progress` and `to do` go by status; `other` is a child closed as won't-do or a duplicate, or with any other status; `no step's` counts every child, open or closed, that no step works. An `Issue` carries how it ended: on GitHub a closed issue's `state_reason` (`completed` or none is done, `not_planned` and `duplicate` are other) and an open issue's Done title prefix; on GitLab the status widget (Done is done, Won't do and Duplicate are other), else the lifecycle label, and a closed issue with no status or label is done.
- **The child limit.** `RunForge::add_child` refuses an epic at the forge's limit of children with `FailureKind::ChildLimit`. GitHub allows 100 sub-issues: its binding reads the parent after a refused add and gives the child limit when its `sub_issues_summary.total` is 100 or more. GitLab has no such limit and never gives it. When a found row's issue is refused that way, the sync sets its `adopt` to `no: child limit`, posts `Filed during this run and not a child: the epic is at the forge's limit of children. <issue>` on the epic under the marker line `<!-- implement-epic:unadopted:<issue> -->` unless a comment of the run's account carries it, prints `differs <step> <issue> not adopted: child limit`, and asks nothing. Each later sync prints `unadopted <issue> child limit` and tries no add. Any other refusal, and a plan step's issue refused for the limit, keep `adopt` at `-` and ask as before, so the add is tried again.
- **`finish`.** With anything open it prints, one per line, `open step <step> <state>` for each step neither `done` nor `dropped`, `open child <issue> <status>` for each open child, and `open waiting <kind> <ref> <holds>` for each waiting row, then exits 1 and closes nothing, whether or not the epic is closed already. With nothing open it prints `closed <epic>`, or `already-closed <epic>` for an epic closed already, then writes the summary.
- **The continuation.** A checkpoint that reads the epic closed drops the continuation block and prints `continuation dropped`, with or without `--epic-closed`.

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
| a successor's reason | `own <n>: <reason>`, `<n>` the new owner's number, `<reason>` starting with `more`, `stale`, `stuck`, `answered`, `conflict`, `red`, `session` or `other` | `brief` when given a `why=` |
| a lock request | `landing: asks for the lock of <project> as <owner\|reformat\|driver>, asked <time>, process <pid>` | `land` |
| a lock wait | `landing: waits for the lock of <project>, held by <step> of <epic>`, and every 300 s `landing: still waits for the lock of <project>, held by <step> of <epic>, after <n>s` | `land` |
| a lock taken | `landing: takes the lock of <project> as <waiter>, asked <time>, process <pid>, after <n>s` | `land` |
| a lock given up | `landing: gives up the lock of <project> as <waiter>, asked <time>, process <pid>, after <n>s: <stopped by HUP\|INT\|TERM or exit <status>>` | `land` |
| a lock taken over | `landing: takes over the lock of <project> from <step> of <epic>, whose process <pid> is gone` | `land` |
| a conflict | `landing: ends conflict <PR>: <why>` | `land` |
| a rows merge | `rows: clean; merged <paths or ->` or `rows: conflicts <paths>; merged <paths or ->` | `rows` |

In a `rows:` note each path is percent-encoded (`%` as `%25`, space `%20`, tab `%09`, `;` `%3B`, a path that is `-` alone `%2D`) and paths are space-separated, so a path with blanks keeps its bounds. `<time>` is UTC to the second and `<n>` whole seconds. The ask, take and give-up notes of one request share `<project>`, `<waiter>`, `<time>` and `<pid>`, so a reader pairs them, and a retry in the same second is another request because its process differs; a wait note belongs to the request it follows.

**Today's writers under protocol 2.** `land` writes its CI wait as `wait: <PR> <head>` (protocol 1: `CI on <PR> <head>`) and its wait for a project's lock as the lock-wait notes (protocol 1: `wait: landing lock held by <pid> <step> of <epic>` every 300 s), so a `wait` line always means CI and a reader can time a pipeline from it. Its `merged` line is `<PR> <merge commit>` under both. The other writers of these forms use the module as they arrive.

**The timeline comment.** Each checkpoint copies the run's log under `### run` and every step's log under `### <step>`, without filtering: a line not of the line's form (one written by hand) is copied as is, and a reader reports it as a fault. A heading of more than one word (no step name holds a space) opens a section of another kind, such as `### skill steps` with its fenced tables; the timeline reader passes over its lines to the next heading, and the section's own reader reads it.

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
- **Patient reads.** A read that fails with anything but not-found, a bare 403 included, is asked again after the 30 s poll, cut to what is left of the limit, up to 5 tries in all, each failure said on stderr as `GET <what> failed, asked again in <n>s (<i> of 5): <error>`. The pauses count against the limit and toward the 60 s probe. The fifth failure, or one with no time left, fails the wait with the forge's error. Writes (`retry_job`, `start_ci`) are never sent again by this rule.
- **Full SHAs.** `--head` is 40 hexadecimal digits in either case, compared with the PR's head ignoring case. A shorter value that starts the PR's head fails with `<sha> is an abbreviated SHA, a prefix of <pr>'s head <head>: give the full SHA of the commit reviewed`, and any other value is refused. Protocol 1 still accepts a short SHA.

Exit codes are unchanged: 0 with the verdict lines, 1 with the reason on stderr.

## Forge calls for protocol 2's landing

These calls and rules exist for protocol 2's landing (#9138), which wires them in. Under protocol 1 nothing here changes what a command takes, prints, or decides: every existing merge sends `squash: None`, a failed GitLab rebase is still a conflict, and nothing is rechecked.

- **Squash policy.** Repository settings carry `squash`: `always`, `default_on`, `default_off`, or `never`. On GitLab it is the project's `squash_option`. On GitHub it is `never` without squash merging, `always` when squash is the only method, and otherwise `default_off`, since GitHub squashes only when the merge's method is squash. A GitLab MR carries its own `squash` and, where the version gives it, `squash_on_merge`.
- **Kept commits.** On GitLab a step that keeps its commits keeps the project's own merge method, and every bring-up of its base merges the target in. A project whose policy is `always` is refused once per project. An MR whose own squash is on is set off once and read again; one GitLab would still squash is refused. The merge is sent with `squash=false`, because GitLab applies the parameter only when it is true. A merge that comes back with a squash commit prints its `merged` line, then fails. On GitHub only the merge-commit method keeps commits, as before.
- **Typed GitLab rebase.** A head that already contains the target's tip is `current`, and nothing is sent. An MR whose head is no longer the one given is an error, and nothing is sent. Otherwise larch asks for the rebase and reads the MR every poll (10 s, up to 300 s under protocol 2). A new head is `rebased`; a new merge error is `failed`; at the limit, an error still there is `failed` and anything else is `timeout`. A failed rebase is no conflict: GitLab replays commits one by one and stops on a branch that once merged its target in, so the landing merges the target in instead. GitHub has no such rebase and keeps `update-branch`.
- **Merging the target in.** On either forge, the PR's branch is cloned from its source project (the fork, for a fork PR) at the reviewed head, or at the head the landing left. The target branch is fetched from the target project and merged with `git merge --no-ff`, then pushed without force. A default branch is never pushed to, and a conflict lists its paths. The landing then waits up to 300 s for the PR to show the new head and prints `merged-in <pr> <head>`. A merge keeps every commit, where a rebase replays them as new ones.
- **Review kinds.** A review the forge still wants is `approval`, `thread`, `changes`, or `other`; only an approval can ever be lifted. The printed reason is the same as before. GitLab maps `not_approved`, `discussions_not_resolved`, and `requested_changes`, and every other blocking status is `other`. GitHub maps `REVIEW_REQUIRED` (a `thread` while a review thread is unresolved) and `CHANGES_REQUESTED`.
- **Settling a status.** On GitLab, while the status is still being worked out, or is `not_approved` while the approvals say none is left, the MR is read again every 10 s up to 300 s, with a recheck each poll while none is left. Still `not_approved` at the end is an approval owed. Without the paid approvals endpoint, the status alone decides. An MR just marked ready is polled within the same wait and refused if still not ready.

## Decisions on the open questions

- **Infrastructure failures on GitHub Actions** (question 3): a failed job is infrastructure only when its messages say the runner received a shutdown signal, lost communication with the server, hit a hosted-runner error, or was not acquired; or it failed in `Set up job`; or it failed in a checkout step before any other step of its own ran. A `timed_out` job is a real failure. A head with workflow files but no run is `none` under the same rule as any other: after 60 s with no check run and no status, when the base requires no status check.
- **Commands from issue text** (question 4): reformat and chore blocks stay behind the write-access guard above.
- **A companion audit skill** (question 5): built as [`/audit-implement-epic`](skills.md#audit-implement-epic) (#9128). It reads every session's `timeline`, `anomalies`, and `costs` comments under the same trust rule, reports each session and the patterns across sessions, and proposes changes to this skill.

## Commands

`larch implement-epic <verb> --help` documents each verb. Run: `start-run`, `draft`, `split`, `step`, `set`, `add`, `next`. Owners and workers: `brief`, `log`, `deadline`, `record`, `check-worker`, `round`, `round-post`, `round-fetch`, `clone`. CI and landing: `ci-wait`, `land`, `land-record`, `clean`, `post-merge`. Script steps: `reformat-do`, `reformat-check`, `reformat-record`, `chore`, `skill-record`. Watching and cost: `watch`, `context`, `price`. Findings: `found`, `move`, `anomaly`. Epic: `checkpoint`, `sync`, `reopen`, `waiting-add`, `waiting-check`, `waiting-settle`, `continuation`, `finish`. Loop: `loop-start`, `loop-end`, `loop-answer`. Conflicts: `rows`. Reviewers: `reviewers`.

Exit codes: 0 success; 1 refused (the reason on stderr); 3 the tripwire tripped, or for `rows` conflicts are left; 4 the session cannot be priced; 5 an owner is late.

### Table rows in a conflict

`larch implement-epic rows --clone <dir> [--run <run dir> --step <step>] <path>...` (#9194) resolves the one kind of merge conflict that needs no judgment: rows of one Markdown table changed on both sides. It runs in a clone where a merge is under way and refuses (exit 1) a directory that is not a git work tree, one with no `MERGE_HEAD`, an unknown `--step`, or an index it cannot read.

For each named path git holds unmerged, it re-merges the three stages with `git merge-file --diff3 --marker-size=32` and takes each conflict only when it is whole rows added on both sides (ours then theirs), rows each edited on one side, or one row both sides edited in separate words (merged word by word). The conflict must sit in a table body: outside every CommonMark fence, below a header and a separator row with the same cell count. A row keeps its first cell; a row added twice, a removed row, a separator row, prose, or a line both sides changed in the same or touching words leaves the path as git left it. Before writing, it checks that no marker is left and that no row was lost or duplicated against the three stages. Each line is `clean <path>`, `merged <path>: ...` or `left <path>: <why>`; the last is `clean` (exit 0, ready for `git commit --no-edit`) or `conflicts <path>...` (exit 3). With `--run` and `--step`, the result is also a `note` line in the step's log, its paths %-encoded. Every `git` call runs with no system or user configuration.

## Auditing a run

[`/audit-implement-epic <epic>`](skills.md#audit-implement-epic) audits every session this skill recorded on an epic and proposes changes to this skill, its briefs, or its Rust rules. Its commands are `larch audit-implement-epic collect`, `rounds`, and `check`; it changes nothing on the forge.
