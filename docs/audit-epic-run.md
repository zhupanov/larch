# `/audit-epic-run`

`/audit-epic-run <epic> [--dry-run]` audits an epic's `/implement-epic` runs and proposes changes to the skills. Its ten commands are `start`, `read`, `rounds`, `figures`, `check`, `decisions`, `panel`, `thread`, `tally` and `file`, the only one that writes to a forge. The model writes the proposal, the merged list, the session's ballots and the person's dispositions; a command does everything else. This page gives each command's contract, then [why the audit works as it does](#why-it-works-this-way).

The deterministic half is `larch audit-epic-run`, called through `scripts/larch.sh`. The skill is [`skills/audit-epic-run/SKILL.md`](../skills/audit-epic-run/SKILL.md).

## `start`

```text
larch audit-epic-run start --epic <ref> --scratch <dir> [--dry-run]
```

`start` resolves the epic, checks that its forge can read it, claims a run directory, and records there what every later command needs. It writes nothing to a forge and nothing outside the run directory. `<dir>` must exist: the skill passes its session directory.

On success it exits 0 and prints these lines, in this order:

```text
run <dir>
audit <id>
epic <ref> <github|gitlab> <open|closed>
destination <ref|none>
set <key>
```

`set <key>` is printed only when there is no destination. Go by that line: `destination none` without it names a GitLab group called `none`. A refusal prints `refused <why>` on stderr, exits 1, and leaves no directory behind.

### The epic

`<ref>` is one of:

- `owner/repo#N` or a GitHub issue URL;
- `group/sub&N` or a GitLab group epic URL, `/groups/<group>/-/epics/<n>` or `/-/work_items/<n>`;
- a bare `N`, `#N`, or `&N`, resolved by [`[larch-epics]`](configuration-and-permissions.md#where-epics-live) with the same resolver, and the same refusals, as `/implement-epic`.

Anything else is refused with `'<text>' is not an epic reference: want owner/repo#N, group&N, an epic's URL, or N, #N, &N`.

`start` reads the epic through `/implement-epic`'s forge binding. A forge that is not logged in, or an epic it can't read, is refused with the forge's reason. A closed epic is accepted, because an audit usually comes after the epic is done.

### The run directory

The audit's id is its UTC start time and a random suffix, `YYYYMMDDTHHMMSSZ-<4 lowercase hex>`, such as `20261213T101500Z-9f3a`. It has the shape of an `/implement-epic` session id, so one parser reads both.

The run directory is `<dir>/audit-epic-run/<epic slug>-<audit id>`. The slug is the reference with every character outside `[A-Za-z0-9._-]` replaced by `_`: `acme/widgets#12` gives `acme_widgets_12`.

The directory is made with an exclusive create, so two audits never share one, even when they start in the same second and their slugs are the same. A taken name draws another suffix. After five taken names, `start` refuses with `cannot claim a run directory under <dir>/audit-epic-run`. A symlink at `<dir>/audit-epic-run` is refused, because it could lead out of `<dir>`.

### Where the audit would be filed

The destination depends on the audited epic's forge, and there is no fallback:

| The epic is on | Destination | Key in `[larch-epics]` |
|---|---|---|
| GitHub | the repository, `owner/repo` | `epic_repo` |
| GitLab | the group's path, on the epic's host | `epic_group_url` |

With the key unset, the destination is `none` and `start` names the key to set. A key for the other forge is never used. A GitLab group on another host than the epic's is refused.

`start` is the one place that resolves the destination. Later commands read it from `run.tsv` and never read `[larch-epics]` again, so an audit is filed where its earlier decisions were read from. `start` does not check that the destination exists or that the account may write there.

## `run.tsv`

`start` writes `run.tsv` last, whole and atomically. Each line is a key, a tab, and a value on one line:

| Key | Value |
|---|---|
| `audit` | the audit's id |
| `epic` | the resolved reference |
| `forge` | `github` or `gitlab` |
| `host` | the forge's host |
| `state` | `open` or `closed`, when the audit started |
| `url` | the epic's URL |
| `title` | the epic's title |
| `started` | the UTC start time, `YYYY-MM-DDTHH:MM:SSZ` |
| `larch` | the larch version that started the audit, or `-` when it can't be read |
| `dry-run` | `yes` or `no` |
| `destination` | the destination, or `none` when `destination-key` names a key |
| `destination-key` | the key to set when there is no destination, such as `[larch-epics] epic_repo`; else `-` |
| `read` | the UTC time `read` read the epic; `read` adds it once every table is written |

Every later command takes `--run <dir>` and reads the epic, the forge, and the audit's id from this file, never again from its own arguments. A directory without the file is refused with `<dir> has no run.tsv: run larch audit-epic-run start first`; `figures` has [its own message](#figures).

## `read`

```text
larch audit-epic-run read --run <dir>
```

`read` reads the epic's body and every comment on it, and writes what `/implement-epic` recorded there as tab-separated tables in the run directory. It then asks the forge [what became of it](#what-the-forge-knows), and larch's own repository [how the skill changed since](#the-skill-since-each-session). On the machine that ran the sessions it also reads the transcripts of [their drivers](#the-drivers-transcripts) and of [their owners and skill-step agents](#the-owners-and-skill-steps-transcripts). It writes nothing to a forge. It reads version 58's records (protocol 1) and protocol 2's, each session by the form of its own comments, so an epic that migrated between them reads whole.

One run directory holds one read. A second `read` is refused, and so is a forge failure, before anything is written: `read` can then run again. `read` and `rounds` are also refused, before they read anything, in a checkout whose forge or GitLab host is not the one in `run.tsv`, since another host may hold an epic of the same reference.

It prints these lines, in this order, and exits 0:

```text
epic <ref> <github|gitlab> <open|closed>
sessions <n>
protocols <1|2|1,2|none>
ignored <n>
faults <n>
agents <n>
checkpoints <n>
steps <n|none|?>
timeline <n|none>
anomalies <n|none>
skill-steps <n|none>
bindings <n> of <sessions>
transcripts <n read> of <n drivers bound>
owners <n read> of <n>
skill-agents <n read> of <n>
merges <n|none>
followups <n|none>
bugs <n|none>
asked <n>
skills <n|none|?>
evidence <path>
verdict <audit|nothing-to-audit|nothing-readable>
```

`none` means the epic holds no such record, and `steps ?` that its `state` block can't be read. `timeline` counts distinct steps, and `skill-steps` the hand-back rows. `bindings` counts the sessions with a binding on this machine, and `transcripts` the drivers those bindings name. `owners` and `skill-agents` count the rows of role `own` and `skill` in `agents.tsv`, and how many of their transcripts were read. `merges` counts repositories, `followups` and `bugs` rows, and `asked` the forge reads of [what the forge knows](#what-the-forge-knows). `skills` counts the rows of `skill-commits.tsv`: `none` means there is no session to start from, and `?` that upstream can't answer. The verdict is `audit` when at least one session is readable (any one record of it can be read, or a whole block with no fault), `nothing-to-audit` when the epic has no marked session comment at all, and `nothing-readable` when every one was ignored or faulty.

### What is trusted

A session comment counts only when the forge trusts its author: on GitHub an account with write access to the epic's repository, on GitLab the run account alone. GitHub calls an account with read access alone a member or a collaborator too, so `read` also asks GitHub for the author's permission on the repository. It ignores an author who can't write there, one with no login, and one GitHub doesn't know. Any other failed permission read refuses the command. Any other marked comment is listed in `ignored.tsv` and moves no figure. An overflow part of the body is read only by the id the body lists, and trusted by its hash, whoever wrote it.

All text is untrusted data. It is parsed against `/implement-epic`'s fixed grammars, written as one-line cells, and never followed.

### Faults

A missing block, a malformed block, or a line no writer produces is a row of `faults.tsv`, and stops nothing else. A block's fault quotes its first three bad lines, 80 characters each. `unreadable` is `yes` when the whole block is lost. A session with no costs comment or no timeline comment gets a fault for each. A session whose costs hold a checkpoint is the exception: a checkpoint skips an empty timeline comment, so that session logged nothing, and its timeline is empty without a fault. A table or tagged line of an unknown name in a protocol-2 costs comment is skipped without a fault.

A metered reviewer's call whose charge is incomplete keeps its row in `agents.tsv`, its cost `≥ <dollars>` or `?`, never zero; one on a subscription costs 0. Each call's row records its billing mode, `metered` or `subscription`, and the figures price it by that. A record of an earlier larch has none: there a call that used tokens for $0 is taken as a subscription's, and one that used none as metered. A key that ends `:lost` is a call whose process ended without a word: its CLI may have run, and it counts among the failed calls. A call whose usage could not be recorded is named in a `missing - the panel's calls: …` line of the session's costs, so the session's total is `≥` too. It has its row in `agents.tsv` all the same when the call's own record was read, and none when only its ended-call file tells of it.

A table that can't be read is a fault of its own, and the block's other tables and lines are still read:

- **Costs, protocol 2**: a missing `agents`, `session` or `checkpoints` table, and any known table with no header, a header without its key column, or a column named twice.
- **Skill steps**: a missing hand-backs or reports table, one that is never closed, or one with such a header.

A costs row is read only under a key its writer gives it: the session key or `<session>.<n>` in the session table, `<session>.<n>` in the checkpoints and drains tables, and either of them or a whole `cli:` key in the agents table. When the agents table has the session agent's own row, `<n>` must be that row's number everywhere in the comment. Any other row is a bad line.

An agents row under such a key, with an item and a role that can be read but another cell that can't, such as a cost of `-` outside the loop driver's row, is a bad line too. `agents.tsv` still has it, after the session's other rows, with its `agent`, `item` and `role` alone: its cost is unknown, not zero.

A `state` block is read as the protocol it records: 2 with the line `Protocol: 2`, 1 with no such line. A block that declares any other protocol, anywhere outside its tables, is unreadable.

An unreadable `state` block leaves `state.tsv`, `waiting.tsv`, `found.tsv` and `moved.tsv` out, since an empty table would say that the run had no steps. Every other table has its header even with no row.

### The tables

In every table `-` means "not recorded", never "none" or zero. `?` means a value that is there but not known yet.

Dollars are known (`12.30`), at least (`≥ 12.30`) or unknown (`?`), as [the costs' record](implement-epic.md#whether-a-cost-is-known) says. A sum over a part that isn't known, a `-` among recorded dollars included, is `≥` the rest, or `?` when nothing is left. A share, or a difference, of dollars that aren't known is `?`. Tables order such rows by their reliable part.

| File | Columns |
|---|---|
| `sessions.tsv` | `session protocol loop number started ended version projection source requests over200k rewrites driver agents total steps_finished average_finished steps_started average_started targets_counted average_targets note` |
| `agents.tsv` | `session agent item role model requests over200k peak input output read write5m write1h rewrites rewritten starts first last cost description notices to150k to200k to250k past250k opening written_at first_id last_id billing` |
| `checkpoints.tsv` | `session time requests context dollars finished` |
| `drains.tsv` | `session time context` |
| `timeline.tsv` | `session label time phase text` |
| `skill-steps.tsv` | `session step agent finished targets merged waiting stopped issues waiting_for follow_ups` |
| `skill-reports.tsv` | `session step target report fix follow_ups` |
| `anomalies.tsv` | `session anomaly what where instead filed state why` |
| `state.tsv` | `step kind issue blocked_by merge_after state mr head review rounds blocking other capped red_after note decided_alone` |
| `waiting.tsv` | `kind ref holds since why` |
| `found.tsv` | `issue found_in against filed adopt` |
| `moved.tsv` | `issue to` |
| `faults.tsv` | `session block unreadable why` |
| `ignored.tsv` | `comment author block` |
| `accounts.tsv` | `account`: who wrote the trusted session comments |
| `evidence.tsv` | `id session comments` |
| `followups.tsv`, `bugs.tsv` | `issue step kind state closed_as closed archived` |
| `merges.tsv` | `project branch commit time run` |
| `skills.tsv` | `session version projection source source_time main main_time` |
| `skill-commits.tsv` | `commit time title closes refers mark why` |
| `skill-issues.tsv` | `issue state` |
| `skill-marks.tsv` | `commit mark key session anomaly` |
| `contexts.tsv` | `session driver span from to end operator agents handbacks text calls results harness` |
| `compactions.tsv` | `session driver time trigger before after` |
| `drivers.tsv` | `session driver transcript opening drained context from` |
| `messages.tsv` | `session time what number` |
| `loop-turns.tsv` | `session turn time prompt purpose messages` |
| `loop-requests.tsv` | `session turn time model input output read write5m write1h` |
| `owner-contexts.tsv` | `session agent item description transcript kind name times characters reread` |
| `owner-gaps.tsv` | `session agent item description time gap written kind name` |
| `skill-handoffs.tsv` | `session agent item description transcript finished outstanding` |
| `notices.tsv` | `session agent item time child child_description operation` |

- **Sessions** are in start order. `started` to `note` come from the session's own row of protocol 2's session table. `requests`, `over200k`, `rewrites`, `driver` and `total` add the loop driver's row, when that row has figures.
- **A version-58 session** has no session row. `started` is its key's time, `ended` its agents' latest `last`, and `requests`, `driver`, `agents` and `total` are summed from its agent rows. Every other column is `-`.
- **Dollars** keep the places of the record: 4 under protocol 2, 2 under version 58.
- **`agent`** is the agent's id, `loop` for the loop driver, and the row's whole `cli:` key for a reviewer's command-line call. Version 58 recorded no ids, so its other rows have `-`.
- **`filed`** is the issue an anomaly was filed as, `-` when its record says why it was not filed, and `?` when no issue is named. `why` holds the reason. `state` is the filed issue's: `opened`, `closed`, or `unknown`.
- **The `state` block's four tables** have protocol 2's columns whichever version wrote them. Version 58's `step` in the found table is `found_in`, and its `bug_of` is `against`. It had no `filed`, `adopt` or `decided_alone`, so those are `-`. `adopt` is otherwise `-` or `no: child limit`. A skill step's `head` holds its PRs' states under protocol 2 and their commits under version 58.
- **`evidence.tsv`** lists every id a figure or a proposal may cite: `state`, `plan`, `<block>:<session>` and `anomalies:<session>#A<n>`, each with the ids of the comments it was joined from.

The joined text stays beside the tables, for what no table holds: `sessions/<session>/<block>.md`, `state.md`, `plan.md`, and `anomalies.md` with every session's entries.

### What the forge knows

After the records are read, `read` asks the forge what became of what they name. An answer the forge can't give is `unknown` or `?` in its row, and never stops `read`. A failed read is asked again as `/implement-epic`'s are, except one that was not found or refused as it stands, with at most 5 minutes of pauses while the forge answers nothing: each answer, those two refusals included, starts the 5 minutes anew. `asked` counts a read once, however often it is tried.

- **Anomalies' issues.** Each distinct issue in `anomalies.tsv` is read once. An issue whose URL is on another host than the audit's is `unknown` and is not asked for.
- **Found issues.** Each row of `found.tsv` is one row of `followups.tsv` when its `found_in` step is a skill step, else of `bugs.tsv`.
  - `kind` is the kind the skill-step records give that issue in their `follow_ups`, hand-backs before reports. It is `-` where they give none, and always in `bugs.tsv`.
  - `closed_as` is `done`, `not-planned`, `duplicate`, or `-`: GitHub's `state_reason`, or GitLab's status `Done`, `Won't do` or `Duplicate`. Any other value, or a project without statuses, is `-`.
  - `closed` is the UTC day the issue was closed, `-` while it is open, and `?` where the forge gives no time.
  - `archived` is `yes` or `no` for the issue's repository or project.
  - An issue the forge can't read is `<issue> <step> - unknown - - ?`.
- **Merges.** The repositories are those of the timelines' `merged` lines. For each, `merges.tsv` lists the first-parent commits of its default branch from the first of those lines' times to the last, inclusive, oldest first. `time` is the committer time. `run` is `yes` when a `merged` line of that repository names the commit, by a full or a short id, and else `no`. A repository with no commit in the span has one row `<project> <branch> - - -`, and one the forge can't answer for has `<project> ? ? ? ?`. A `merged` line is logged just after its merge, so the run's first merge into a repository is often just before the span.

The three tables have their header even with no row. With no readable `state` block, `followups` and `bugs` are `none`.

GitLab filters first parents itself. GitHub lists every commit a branch reaches, those of merged branches included, so larch follows first parents from the branch's head until a commit older than the span. It reads at most `LARCH_AUDIT_EPIC_RUN_COMMIT_PAGES` pages of 100 commits; a walk that needs more leaves that repository's row `? ? ? ?`.

### The skill since each session

An anomaly whose fix has merged since the session ran is no evidence that the skill is still wrong. So `read` last sets each session beside the history of the skill it ran, and marks the later commits that may have fixed something.

The history is upstream's: `zhupanov/larch` on GitHub, whatever forge the epic is on, because `/implement-epic` ships from there. `LARCH_AUDIT_EPIC_RUN_UPSTREAM` names a fork to read instead. It needs a GitHub login; without one, or where GitHub can't answer, the cells are `?` and `read` goes on. This part's reads are not in `asked`.

The reads are made one after another: one for each later commit, and two or three for each issue. On an epic whose first session was 8 days old, with 144 later commits, 127 of them the skill's, and 259 issues, `read` took 4 minutes 36 seconds, so give it more time than a short command.

- **`skills.tsv`** has one row a session, in start order.
  - `version`, `projection` and `source` are the release, projection commit and source commit the session recorded, `-` where it recorded none, as in version 58.
  - `source_time` is the source commit's committer time: `-` with no source commit, `?` for one upstream doesn't have, such as a local build's.
  - `main` and `main_time` are the default branch's newest first-parent commit at or before the session's start.
- **The baseline** is the earliest, over the sessions, of each one's `source_time`, or its start where that is no time.
- **`skill-commits.tsv`** lists the default branch's first-parent commits after the baseline that touch the skill, oldest first. The skill's paths are `skills/implement-epic/`, `crates/larch-core/src/implement_epic/`, `crates/larch-cli/src/implement_epic_commands` (the directory and the `.rs` file) and `docs/implement-epic.md`. The title of a PR's merge commit is the PR's.
- **`skill-issues.tsv`** has the state of each issue in `closes` or `refers`: `opened`, `closed`, or `unknown`. An `unknown` issue gives no evidence from its text.

`skill-commits.tsv` is one row of `?`, and the two tables after it have their header alone, when upstream can't be read, when the walk needs more pages than `LARCH_AUDIT_EPIC_RUN_COMMIT_PAGES`, or when a commit's files can't be told. GitHub lists at most 3000 files of a commit, and none of a very large one: such a commit is kept when a listed file is the skill's, and otherwise makes the list unknown.

**Closing and naming.** `closes` is what the commit message closes, as GitHub reads it: a keyword (`close`, `closes`, `closed`, `fix`, `fixes`, `fixed`, `resolve`, `resolves`, `resolved`, in any case, with an optional `:`), then one or more references on the same line, separated by spaces, commas or `and`. A reference is `#<n>`, `owner/repo#<n>`, or `https://github.com/owner/repo/issues/<n>`. `refers` is every other reference in the message. Upstream's own issues are written `#<n>`.

**Marks.** `mark` is one of:

- `explicit fix`: the commit closes the issue an anomaly was filed as, or closes an issue whose own title or body closes it.
- `worth a look`, short of that: the message, or the title or body of an issue it closes or names, names the audited epic or an anomaly's issue. The epic is named by its reference or by its URL on its own host. In GitHub's text a GitLab issue is named only by its URL, or by a path of more than two names, since `a/b#1` is GitHub's; a bare `&<n>` names no epic.
- `-`: neither.

`why` gives all the evidence, that of an explicit fix first, its pieces separated by a semicolon and a space, each as `<key>: <session> A<n>, <session> A<n>` with the anomalies it matches, or the key alone where the epic is named:

| Key | The evidence |
|---|---|
| `<anomaly's issue>` | the commit closes it |
| `<anomaly's issue> by <closed issue>` | the commit closes an issue whose text closes it |
| `the commit names <epic>` | the message names the epic |
| `<issue> names <epic>` | the text of an issue it closes or names does |
| `names <anomaly's issue>` | the message, or such a text, names it, and the commit is no explicit fix of it |

`skill-marks.tsv` has the same evidence, one row for each key and anomaly, with `- -` where the epic is named, so that a figure over some of the sessions needn't parse `why`. Its `mark` is the mark that piece alone gives: `explicit fix` for the first two keys, `worth a look` for the others. A commit that fixes one session's anomaly and names another's therefore has rows of both marks, and `explicit fix` in `skill-commits.tsv`.

### The drivers' transcripts

`contexts.tsv` to `loop-requests.tsv` come from the Claude Code transcripts of a session's two drivers: `loop`, the loop driver in the operator's own conversation, and `session`, the session agent. The costs comment says what each driver spent. The transcripts say why.

**Finding them.** A transcript is found only through the [binding](implement-epic.md#transcripts) `loop-start` wrote for the session in larch's state directory on this machine, never through anything the epic says. A binding counts only when its file is named for the session and it names that session and the audited epic. The loop driver's transcript is the binding's `transcript`, which must be an absolute path to a file named `<transcript_id>.jsonl`. The session agent's is `subagents/agent-<id>.jsonl` beside it, where `<id>` is the session agent's in `agents.tsv` and the binding lists it. Each must be a regular file, not a symbolic link, beneath `<config>/projects` once `..` and links in its directories are resolved. `<config>` is `CLAUDE_CONFIG_DIR`, or `$HOME/.claude` when that is unset or empty.

- **No binding**: a session run on another machine, a version-58 session, or a cleaned state directory. Its rows are `-`, except what `drivers.tsv` takes from the costs comment. That is no fault.
- **No file**: a missing root or file and an empty transcript read as no transcript, with no fault.
- **A malformed or unreadable binding**: read as no binding, with a `transcript` fault.
- **A refused or unreadable file**: its rows are `-` too, and a `transcript` fault names the rule it broke, without the path. When the loop driver's transcript is refused, the session agent's isn't read either.

**What is private.** The operator's words are theirs. The tables hold counts, times, models, ids and fixed words. No text of any message, call or result is copied into the run directory.

**What counts.** A line that is no JSON object is skipped, and so is one Claude Code wrote in the agent's place, an API error say. A `uuid` counts once. A request counts once, by the reader `/implement-epic` prices with, and a line of it written again later counts for nothing. The session agent's transcript counts whole. The loop driver's holds the operator's whole conversation, so only the interval its costs row priced counts: from the request `first_id` to the request `last_id`. For contexts and compactions, the interval begins at the operator's prompt before `first_id`, or, with no such prompt, right after the request before it. The interval is empty when an id is missing or not found, when the last comes before the first, or when their times lie outside the row's `first` and `last`. The loop driver's `contexts.tsv`, `compactions.tsv`, `loop-turns.tsv` and `loop-requests.tsv` rows and its `opening` are then `-`.

- **`contexts.tsv`** splits each transcript into spans at its first line at or after the session's first checkpoint, and at each compaction. `end` is `first checkpoint`, `compaction` or `end`. The columns from `operator` on are the characters the span added, by source. They are not tokens, which can't be told apart by source:

  | Column | What it counts |
  |---|---|
  | `operator` | the operator's messages |
  | `agents` | messages from other agents, and the session agent's own starting prompt |
  | `handbacks` | agents' hand-backs, and the answer of an agent call that ran in the foreground |
  | `text` | the driver's own text |
  | `calls` | its tool calls' input, as JSON |
  | `results` | every other tool result, an agent's launch acknowledgement included |
  | `harness` | reminders, notices, compaction summaries and other attachments |

  Thinking, system-prompt snapshots and deferred-tool records count for nothing.
- **`compactions.tsv`** has one row for each compaction: what triggered it, and the tokens before and after it.
- **`drivers.tsv`**: `transcript` is `yes` or `no`. `opening` is the first request's context, or the costs row's without a transcript. `drained` and `context` say when the session agent drained and at how many tokens, and `from` where that was found, the first of:
  1. `recorded`: the costs comment's drain.
  2. `transcript`: the first `checkpoint` result that says `driver <tokens> over` for the audited epic. When every one says `ok` and none is missing, `drained` is `none` and `from` is `-`.
  3. `checkpoint`: the first row of `checkpoints.tsv` at or over `LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT` (default 200000). It says only that the context had reached the limit by then. A value that is no whole number above 0 is refused.
- **`messages.tsv`** reads the loop driver's transcript whole. Each `operator` row is one operator message, by its time alone. Each `session` row is one session agent started for the audited epic, with its number.
- **`loop-turns.tsv`** covers the whole transcript. A turn is the requests from the input that began it to the next such input.
  - `prompt` is the first that applies of `operator`, `answer` (to the loop driver's question), `checkpoint` (a session agent's hand-back, or its result when it ran in the foreground), `relay` (another agent's message), `notice` (a background task's notice alone) and `other` (no input before it).
  - `purpose` is what the driver did for the run in the turn: `start`, `end`, `answer`, `grant` and `hold` for the `loop-*` commands it ran, `ask` for a question to the operator, and `relay` for a message to an agent. In a turn with priced requests, only their calls count.
  - `messages` lists the operator's messages and answers in the prompt, as `<prompt>@<UTC>`.
- **`loop-requests.tsv`** has each request of the interval once, with its turn and its usage.

### The owners' and skill steps' transcripts

The last four tables come from the transcripts of each session's step owners (the rows of role `own` in `agents.tsv`) and skill-step agents (role `skill`). They say what filled an owner's context, what it waited on, and where a skill run stalled.

An agent's transcript is found by its id, as the session agent's is: `subagents/agent-<id>.jsonl` beside the loop driver's, where the binding lists the id. It is found under the same rules, and read whole by the same reader. A version-58 row has no id, so nothing is found for it. An agent whose transcript isn't found has one row with `transcript` `no` and `-` after it in `owner-contexts.tsv` or `skill-handoffs.tsv`, and none in the other two tables. A refused or unreadable file is a `transcript` fault of that agent alone.

**What a call is named.** A tool result, and a call beside a gap or a notice, has the `kind` and `name` of what the call ran:

| Kind | Name | The call |
|---|---|---|
| `larch` | `<family> <verb>` | a Bash command that runs `larch` or `larch.sh`, after any path |
| `script` | `<name>.sh [<subcommand>]` | a Bash command that runs another script, with the next word when it is a lowercase subcommand |
| `command` | `<word>` | any other Bash command, by its first word past each leading `cd <dir>` that a `&&`, a `;` or a newline ends. A call that is only `cd <dir>` is `cd` |
| `file` | `<name>` | a `Read`, by the file's base name with each run of digits as `<n>`, so `findings-3.md` is `findings-<n>.md` |
| `tool` | `<name>` | any other tool |

A command is read as a shell reads it. Quotes and escapes are taken off, and parts are split at `;`, `&`, `|`, newlines and parentheses. The commands of a `$(…)`, of backticks and of a `<(…)` are parts of their own, and the command around them goes on after them. Comments, an array's elements, here-documents and the files of redirections are left out. A command that names `larch.sh` only inside a quoted string therefore runs no larch. Variable assignments, `sh`, `bash`, `exec` and the shell's own keywords may come before the program, and a variable the same command set before is read as its value; one set in a `(…)`, a `$(…)`, backticks or a `<(…)` has that value only until it ends. When a command runs several programs, the first `larch` names it, else the first script, else that first word. A word that could be no command's name is `-`.

- **`owner-contexts.tsv`** has one row for each source of an owner's context. `kind` is `operator`, `agents`, `handbacks`, `text`, `calls` or `harness`, which count what they count for the drivers, or a tool result's kind. `times` is how many blocks or messages it added, and `characters` how long they were; an image has no characters. `reread` is the characters read again: each addition's, times the requests sent after it up to the next compaction or the end.
- **`owner-gaps.tsv`** has one row for each request that was sent more than 300 seconds after the one before it, or that wrote its context again: at least 20,000 tokens written to the cache, with less read from it than half the context of the request before. That is the rule `rewrites` in `agents.tsv` counts by. `gap` is the seconds since the request before, `written` the tokens written again (`-` when it wrote none again), and `kind` and `name` the owner's last call before the request.
- **`skill-handoffs.tsv`** reads each agent's hand-off: its last `SubagentHandback` message, else its last text. `finished` is `yes` or `no` as its `finished:` line says, `stopped` when it has only a `stopped:` line that names something, and else `-`. `outstanding`, given only with `no`, joins what its `waiting:` and `waiting for:` lines name.
- **`notices.tsv`** has one row for each notice a skill-step agent got that an agent `is waiting on its own background work`. `child` and `child_description` are that agent's id and description. `operation` is the call it had last put in the background by then: one started with `run_in_background`, an agent launched there, or one the harness moved there, as the call's result says. A message with several notifications has a row for each that is such a notice. The call is found in the child's own transcript beside the others, by its id. `operation` is `unknown` when that transcript isn't found or holds no such call.

These tables hold no text of a message beyond the agents' descriptions and the values of a hand-off's `finished:`, `waiting:` and `waiting for:` lines.

## `rounds`

```text
larch audit-epic-run rounds --run <dir> --step <step>
```

`rounds` copies one step's round files from its PRs into `rounds/<step>/` of the run directory, after `read`. It never overwrites a file, even one that another call writes at the same time: that comment is ignored. It prints `round round:<step>:<file> <path>` for each file and `ignored <why>` for each of the step's marked comments it skipped: one by an account that doesn't count, one it can't read, one that another comment of the same name replaced, and one whose file is there already.

- **A protocol-2 step**: every PR of the step, and only comments by an account in `accounts.tsv`. Which comment of a file counts follows `/implement-epic`'s own rule: the first of its name for findings, answers, triage and sessions, the latest for a discussion thread. The audit so cites no file that `/implement-epic`'s own review gate would ignore.
- **A protocol-1 step**: the step's first PR, and the latest comment of each name by an account with write access to the PR's repository, checked as `read` checks it.

A step is protocol 2's when a protocol-2 session logged it, else protocol 1's when a version-58 session did, else what the `state` block says.

## `figures`

```text
larch audit-epic-run figures --run <dir> [--session <key>[,<key>...]] [--beside <other run directory>] [--path]
```

`figures` turns the tables `read` wrote into the numbers a proposal may quote. It reads the run directory and the prices file `/implement-epic` prices by, and calls no forge. It writes `figures.md` and `figures.tsv` there, both anew on every call, then prints `figures.md`.

| Option | What it does |
|---|---|
| `--session <key>[,<key>...]` | computes every table from these sessions alone |
| `--beside <dir>` | names another epic's audit run directory, to set its sessions beside this epic's |
| `--path` | prints the absolute path of `figures.md` alone, once both files are written |

`figures.md` opens with when `read` read the epic, how many sessions, cost rows and steps the figures cover, and which sessions those are. *steps* is `none` with no `state` block and `-` with one that can't be read.

Every refusal prints one line on stderr, exits 1, and writes nothing:

- `run.tsv`, `sessions.tsv` or `agents.tsv` is missing;
- the first line of a table is not `read`'s header for it, or a row has more or fewer cells than the header;
- a key in `sessions.tsv` is not in a session key's form;
- a `--session` key is empty or none of the epic's sessions;
- a directory is in the place of `figures.md` or `figures.tsv`;
- `LARCH_IMPLEMENT_EPIC_PRICES` names a prices file that can't be read or has a fault;
- `LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT`, read for [how a session ended](#how-each-session-ended), is not a whole number above 0;
- the command line has an unknown option, or an option without its value.

The first three rules also hold for the directory of `--beside`. Both files are staged before either is replaced, so a write that fails leaves the earlier pair.

### Unknown is `-`

| Cell | What it says |
|---|---|
| `-` | unknown: nothing was recorded to compute it from |
| `0` | it was counted, and there were none |
| `none` | the record was read and holds nothing of the kind |
| `?` | a forge was asked and couldn't answer, or, in [the owners' tables](#the-owners-tables), a timeline would tell and the epic has none |

A table that can't be computed at all is replaced by one fixed sentence that says what is missing. A sum adds the sessions that recorded the figure, and is `-` when none did.

### The evidence of a figure

Each table's last column, *Evidence*, holds the ids of `evidence.tsv` that the row was computed from, or `-`. `figures.tsv` holds one line for each other cell, for the proposal's check to look a quoted figure up:

| Column | What it holds |
|---|---|
| `table` | the heading the table stands under, without its `#` marks |
| `row` | the row's key cells, joined with ` / `, their tabs and line breaks as spaces; `summary` for a figure that a sentence gives. An anomaly's is its [normalized text](#recurring-anomalies). A row whose key an earlier row of its table has, as version-58 agents without an id or [a step's later owner in one session](#work-redone-after-a-drain-or-a-broken-session) or two lines of one phase in one second, has a space and `(2)`, `(3)` and so on after it, passing over a number that would make another row's key. [*Quality*](#quality) has one row, `-` |
| `column` | the column's name. The second *Its waiter*, *Asked* and *Waited* of [*Overtakes*](#overtakes) have `, the overtaker's` after it, and the second *Its time* of [*Skill since*](#skill-since) has `, upstream's`. In [*Owners' context by source*](#the-owners-tables) the two *Of all* columns are `Characters, of all` and `Read again, of all` |
| `value` | the cell's text, without backticks around it or escapes in it |
| `sessions` | the keys of the sessions the cell rests on, comma-separated, or `-` |
| `evidence` | the row's evidence ids, comma-separated, or `-`; in a session's own column, that session's alone |

A cell rests on the sessions of its row's evidence. A line of another epic's run (`--beside`) is cited as `<epic>:<id>`, and its session as `<epic>:<key>`. In a table with a column for each session, it rests on its column's session alone. A row of [*By state*](#by-state) and of the sessions' table of [*Skill since*](#skill-since) rests on the session it names too, so it keeps that session where its evidence is `-`. A figure that one session supports so never reads as a trend.

### `--session`

The tables are computed from a copy of the run directory's tables, cut to the named sessions. The copy keeps:

- those sessions' rows of every table with a `session` column;
- the `state.tsv` rows of the steps their agents were charged to. A driver's row charges no step;
- the timeline lines of those steps, whichever session wrote them, and the run's own lines. A step's rounds and phases are the step's, and cutting its lines at a session boundary would make up durations that never happened;
- the issues found in or against those steps;
- the skill's history whole, which [*Later commits to the skill*](#later-commits-to-the-skill) cuts itself.

[*Pipeline waits*](#pipeline-waits) reads every step's timeline lines instead and keeps those that fell in the named sessions, because a session can land a step none of its agents was charged to. [*The driver*](#the-driver) also reads every line, for the questions and for the steps held between sessions, and the messages and skill versions of the session before a named one.

The merges of [*Merges into the default branch*](#merges-into-the-default-branch) are those of the steps kept.

`--session` always picks this epic's sessions, never those of `--beside`.

### *Sessions*

One row for each session, and with more than one an `all` row: the earliest start, the latest end, and the sums. Its Skill, Recorded, average and target cells are `-`.

- ***Recorded***: `in a run` when a checkpoint wrote the costs comment, `recorded late` when `record-session` did, `protocol 1` for a version-58 record, and `-` with no costs comment.
- ***Over 200k*** is `-` for a version-58 session, which recorded no such count. The `all` row sets the recorded counts against every session's requests, so with a version-58 session among them the share is a lower bound.
- **Dollars** are shown to the cent. The `all` row, like the *Total* of [*Cost by step kind*](#cost-by-step-kind), adds what each session recorded, so a loop driver that protocol 1 priced whole at every checkpoint is in it once for each session. [The cost tables](#the-cost-tables) count it once.

### *Across sessions*

Six tables read the run as a sequence of sessions, protocol 1's and protocol 2's alike. With `--session` each is computed from the named sessions alone, but how a session ended never changes with what was named: *the last session* is the last of the epic's. A session's timeline here is every step line it wrote, whichever steps its agents were charged to.

#### How each session ended

One row for each session, with *Ended* and *Why*. The first rule that matches wins:

| Ended | When |
|---|---|
| `broken` | one of its comments is missing or unreadable, by its `unreadable` [faults](#faults) |
| `done` | it is the last session, and the epic is closed |
| `tripwire` | the last tripwire line of its costs comment is a tripped one |
| `drained` | the session agent went over its context limit |
| `limit` | it is the last session of an open epic, a `--limit <n>` run has started `<n>` different steps by the state block's `Limit:` line, and no step is `doing`, `review` or `agreed` |
| `blocked` | anything else: it stopped on questions, was denied, or is still running |

Protocol 2 records a drain in its drains table. For protocol 1 it is the `context <tokens> over` line or, in a record with no `context` line, a last driver line of at least `LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT` tokens (200,000 by default).

`limit` can be told for the last session alone, since the state block holds only the run's latest line. An earlier session that ended so is `blocked`.

#### Recurring anomalies

Anomalies are the same when their normalized texts are: lower case, each run of digits as one `#`, and single spaces. So the same failure logged with another step or PR number counts as the same.

An anomaly seen in two or more sessions is a row with its first text, the number of sessions, and the first of them. Those of one session alone stand in a second table, *Seen in a single session (not a trend)*, with how many times each was logged.

#### Work redone after a drain or a broken session

A row for each owner started in the session right after a `drained` or `broken` one, for a step that has a line in the first session and neither merged nor ended there. An owner start is protocol 1's `own <n>` line, or protocol 2's note `own <n>: <reason>`. A step can get several owners in one session. In `figures.tsv` the first start's `row` is `<step> / <session>`, and each later one's `<step> / <session> (<k>)`, `<k>` from 2. A line under the table says when the first session's timeline is missing or unreadable, so nothing can be told.

#### Steps seen in 3 or more sessions

Each step with a line in at least 3 sessions' timelines, with its state in the epic's state table; `-` when that table lacks the step.

#### Tripwire

`ok`, `tripped:` with the average (or the step's or work's own cost) that passed the limit, `can't tell:` with what the session's costs lacked, or `not recorded`, from the last tripwire line of each session's costs comment.

#### Cost by step kind

The dollars of the cost rows, a column for each session and a *Total*. `run` is the loop driver, the session agents and any row with no item. Any other row has the kind that the final state table gives its step, or `unknown step`. For a kind it has no row of, a session shows `0.00`, `?` when its costs name a gap that may be any step's (a `missing -` line), or `-` when `agents.tsv` has no row of it that records more than its `agent`, `item` and `role`. A cell adds the rows that recorded their dollars, and is `-` when the kind has rows there and none did: their cost is unknown, by a [fault](#faults) or a table with no such column. A row's evidence names the sessions that recorded dollars for its kind.

### The cost tables

They split the dollars of `agents.tsv`, as recorded. With no row there, each section says so in one sentence instead. The *drivers* are the loop driver and the session agents. A *CLI call* is a reviewer's command-line call.

- ***By role*** and ***By model***: a row for each role or model of a session, and with more than one session a row `all` for each over them all. *Agents* counts the cost rows, CLI calls among them. *Share of the session* is the share of the session's cost rows' sum, so a session's shares add up to 100%. *Dollars an agent* leaves out a row with no dollars recorded.
- ***By token kind***: each role's dollars priced again from its tokens, beside what was recorded. A large *Difference* means that the prices file and the records disagree, or that a line could not be priced. The table's own text gives the rules. Version 58 recorded no model, so none of its lines can be priced: they are *Not exact*, with all their dollars in *Difference*.
- ***The dearest agents***: the ten of most dollars, without drivers and CLI calls.
- ***The dearest paid CLI calls***: the ten of most dollars, then the count and dollars of every call not known to have cost $0. A call of unknown cost is one of them, and makes the sum `≥` or `?`. *Tokens* are the call's input, cache read and cache write tokens together.
- ***Charged to no step***: the rows with no item, or with one that is no step of the `state` block. *Question* is the operator's question the work answers: its item (`q2`, or `@q2` for a call), or with no item the first word of what it was started as.
- ***The drivers apart***: each driver's row as recorded, and the loop driver's spend.

**A session's gaps.** A `missing -` line in a session's costs names spending that may be any step's. Every figure over that session's step costs, and every total over it, then shows `≥`, or `?` with nothing known.

**What two sessions recorded is counted once.** A sum over sessions follows the rule in [Whether a cost is known](implement-epic.md#whether-a-cost-is-known), by the agent and its `first_id`. Each session's own rows still show what that session recorded. In the sum of the sessions' own totals, only what two of those totals both hold is taken off.

**The loop driver is counted once.** Under protocol 2 each session holds the loop driver's requests of its own interval, so its rows add up. Version 58 priced the driver's whole transcript at every checkpoint. Of its loop driver rows with the same first request time, a sum over sessions counts only the one with the latest last request. Each session's own rows still show what that session recorded. A loop driver row with no dollars recorded shows `-` and counts in no sum of dollars.

### The context tables

They stand under *Context* and read the same rows, and the timeline where a table needs it. With no row in `agents.tsv`, each section says so in one sentence instead. Their limits are `/implement-epic`'s defaults: 150,000 tokens, past which an owner calls in a fixer, and 250,000, past which it hands back. No record holds a run's own limits, so the tables are cut there whatever a run set.

- ***Context***: a row for each role over the sessions covered. *Over 200k*, the peaks and *Past 150,000* are `-` for a CLI call, which has no context of its own; its recorded peak is the tokens of a whole command. *Past 150,000* is `-` for the drivers too, which the fixer limit does not bind.
- ***Written again, by session***: the contexts written to the cache again after they lapsed, for each session and role that had one.
- ***Agents past the fixer limit (150,000)*** and ***Agents started more than once***: the agents themselves, without drivers. An agent started more than once was resumed, which `/implement-epic` forbids.
- ***Notice turns***: the notices that an agent's own background work still runs, each a turn that carries no decision. A session whose rows have no notices column has no row.
- ***Requests by context***: each role's requests by the size of the context they were sent with.
- ***Contexts written again, by the operation before***: what an owner waited on as its context lapsed: the phase of its own last timeline line, or `review` when its next line is a review's. `unknown` when no line or no time tells it.

**What a context written again costs.** *Their cost, estimated* prices the tokens written again at the write prices of the first model the agent names, in the agent's own mix of 5-minute and 1-hour writes. It is `-` for a role with an agent whose model has no price row. An agent that sent no request needs none.

**What waiting awake would have cost.** *Waits, priced* takes the time after the timeline's `wait` lines and assumes one request every 150 seconds, each reading the owners' mean peak from the cache. An owner waits in the foreground by a command that returns after about 150 seconds, before the harness moves it to the background, and each return is a request. The 150 seconds is the audit's model of that wait, not a recorded figure. Set beside *Their cost, estimated*, it tells whether waiting in the background, whose price is a lapsed cache, would cost more or less.

Version 58 recorded no model, no bands, no tokens written again and no times for them. Its rows show `-` there and are in no row of the last two tables. Its peaks, requests, contexts written again, starts and notices count as recorded, and its loop driver is counted once, as in the cost tables.

### The owners' tables

They stand under *Owners*. An owner is a cost row of role `own` with an item, named by its description: `<step> own` for a step's first, `<step> own <n>` for its nth. The tables show the owners of the sessions covered. A successor, an owner of a step that had an earlier one, has as its predecessor the step's owner that started last before it, in any session. With no row in `agents.tsv`, each section says so in one sentence instead.

- ***Owners' contexts***: how full each owner was, in tokens. A context reading is an owner's when it names the owner and is of the owner's session, since another session's owner can have the same name. *At its risk line* is its last context reading before its first `risk` line, where it chooses the panel, with that reading's verdict. *Its end* is the first word of its last `end` line. An owner with no opening context and no reading, as every version-58 owner is, isn't shown.
- ***Successors' start***: what a successor spent before its first `review` line or `pushed` note, by its first context reading at that time or after. One recorded before its bands is counted and not shown.
- ***Limit successors before the first review***: the successors started because their predecessor was past its context limit, before any review of the step. They show the steps that outgrew an owner before anyone reviewed them. *The predecessor's last note* is the last thing it logged as a `note` before the `end` line that says `more`, its context readings and the session agent's notes apart. A successor whose own start no `own <n>:` line explains is named after the table.
- ***Steps with more than one owner***: a row for each owner after the step's first, with why it was started and its own dollars. *Owners* counts every session's.
- ***Owners' context by source***: what filled the owners' contexts, in characters, from `owner-contexts.tsv`. *Read again* is each character times the requests its owner sent after it was added, up to its next compaction or its end. The first 20 sources have a row each, the others one row together.
- ***Owners' gaps, by the call before***: the owners' requests sent more than 300 seconds after the one before, and those that wrote their context again, by the tool call before them, from `owner-gaps.tsv`. A gap's time alone doesn't show that the cache lapsed; a context written again does.

**Why an owner was started.** The last reason logged between the previous owner's first request and its own decides, by its first word. A reason is a note `own <n>: <reason>`, or version 58's line of phase `own <n>`. The previous owner's own, a line of its session with its number, is passed over.

| First word | *Why* |
|---|---|
| `more` | `limit` |
| `stale` | `stall` |
| `stuck`, `answered` | `escalation: <reason>` |
| `conflict` | `conflict after agreed` |
| `red` | `red after agreed` |
| `session` | `earlier session` |
| `other <words>` | `unknown: <words>` |
| anything else | `unknown: <reason>` |

With no reason logged, the line before the owner's `start` line tells it, or with no `start` line of its own the step's last line before its first request. `note`, `answer`, `wait` and `merged` lines are walked past.

| That line | *Why* |
|---|---|
| `escalate` or `ask` | `escalation: <text>` |
| an `end` that starts `escalate` | `escalation: <text of the escalate line before it>` |
| `agreed`, or an `end` that starts `agreed`, with `conflict` in a note walked past or in the `start` line | `conflict after agreed` |
| an `end` that starts `more` | `limit` |
| any other | `unknown: <phase>: <text>` |
| none | `unknown: no line` |

**The last two tables are one machine's.** They have figures only where `read` ran on the machine that ran the sessions and found the owners' transcripts. Elsewhere an owner's figures are `-`, or one sentence says that no transcript was found. A transcript has no evidence id of its own: each figure rests on the costs comment of the owner's session, which recorded the agent id the transcript was found by.

### *Steps*

What the run's dollars got for them: the steps, their reviews, and the bugs filed against them. Every figure but the dollars, the agents and the risk is the `state` block's, the run's latest. With no `state` block, or with one that can't be read, *Steps* is one sentence that says so, and the tables below it are left out, but for the two [by reviewer](#by-reviewer), which don't need it.

One row for each step, in the state's order:

- ***Dollars*** and ***Agents*** come from the cost rows whose item is the step. A driver's row is never one, since a session agent's item is its number, which a step may have as its name.
- ***Risk*** is the level that the latest `risk` line of the step's timeline names. Version 58 logged none, so its steps show `-`.
- ***Rounds*** to ***Red after agreed*** are the state's, and `-` for a step that was not reviewed. *Decided alone* is also `-` in a state from version 58, which had no such column.

**A step counts as reviewed** when both hold:

- its `review` in the state isn't `-`, its `rounds` are above 0, or its state is `review`;
- some session of the epic, named by `--session` or not, charged a review to it: a review agent (`review`, or `review/sub` for one that it started) or a reviewer's CLI review call (`review-<reviewer>`).

The second rule leaves out a step that a session moved through review with no reviewer: the state has review figures for it, and nobody reviewed it.

#### *By kind*

The dollars of each kind of step. Below the table, *Charged to no step* adds the drivers' rows and the rows with no item. This is narrower than the section [*Charged to no step*](#the-cost-tables), which lists the rows of an item the state has no step for too, and no driver's. Here those items stand in a sentence of their own.

#### *Quality*

One row: the sums of the reviewed steps' figures, then the issues of the `state` block's found list. A bug filed against a step is one of two kinds:

| Kind | Found in | What it says of the step's review |
|---|---|---|
| left by its own review | the step it is against | the review saw it, and it was left for later |
| found afterwards | another step, or none | the review missed it |

*Against no step* counts the issues filed as no merged step's bug (`none`), and *Against unknown* those whose filing named nothing (`unknown` or `-`). A skill step files follow-ups of its own work, so its issues are counted in *A skill step's issues* and in neither of these. A state block with no found list leaves the six figures `-`.

With `--session`, *Quality* counts the issues found in the steps covered, and of the two kinds of bug those against a step covered.

#### *Bugs filed during the run*

One row for each issue of the found list but a skill step's follow-ups. *Worked by* names the steps of the whole state, covered or not, whose issue it is. *Issue state* is what [the forge said](#what-the-forge-knows) when `read` asked: `open`, `closed`, or `unknown` where it couldn't answer. It is `-` in a run directory with neither `bugs.tsv` nor `followups.tsv`, which `read` filled before it asked the forge.

#### *By risk*

*Steps* and *Quality* again by the level of [*Risk*](#steps): `easy`, `moderate`, `hard`, `risky`, any other level, then `-` for the steps with no risk line. A level with no step has no row.

#### *By reviewer*

What each reviewer of the panel found and what it cost, a row for each and a row `all`. A reviewer is named by its CLI: `codex`, `cursor`, `opus`, `fable`, then any other name a record gives, in the order first seen.

The findings come from the [round records](implement-epic.md#timeline) that `/implement-epic` logs in a step's timeline: the `findings`, `checked` and `panel` notes. They are read by the parser that writes them, and only from a protocol-2 session's lines: a protocol-1 session logged none, and its notes may say anything. Of the records of one form for a step and round, only the last counts, since a round's record is compiled again when its triage changes.

- ***Findings raised***: the findings that name the reviewer. A finding that three reviewers raised counts once for each of them, and once in `all`.
- ***Alone***: those that name no other reviewer.
- ***Kept***: those to be fixed, and those left for later. ***Blocking***: those kept that block.
- ***Dollars***: the reviewer's review, check and discuss calls. A call billed by a subscription is $0.

The counts are `-` when no round and no check was recorded, as in a run of version 58.

**A finding a check raised new** counts for the reviewer that raised it. The first later record of its step that settles it decides:

| Record | The finding is |
|---|---|
| a `checked` entry that is `settled`, answered `fixed` or `later` | kept |
| a `checked` entry that is `settled`, answered `disputed` | dropped |
| a `checked` entry that is `settled`, with no answer recorded | of unknown outcome: neither kept nor blocking |
| a `checked` entry that is `later` | kept, left for later |
| a `panel` entry | kept or dropped as the panel decided, at the severity it gave |

A `checked` entry that is `open` settles nothing. Each review round numbers its findings from 1. So once a later round has another finding of the same number, the records of the rounds after that one mean that finding.

A new finding that no record settles is kept, as left for later, when it doesn't block and its step was agreed or merged after the check that raised it. Otherwise it is still open, and neither kept nor blocking. A sentence below the table counts the findings of each such kind.

*Beside them* counts the review agents that name no reviewer, as every one did before the panel. They are in no reviewer's row.

A row cites the costs comments of the reviewer's dollars, then the timelines of the records that name it and of the lines that settled its findings. A reviewer that no record names raised nothing in any of them, so its row cites every record's timeline.

With `--session`, the findings are those of the records of the steps covered, whatever session logged them, and the dollars are the named sessions' alone.

#### *Calls by reviewer*

How each reviewer's command-line calls went, a row for each reviewer of the table above and a row `all`. The calls come from their `cli:<step>:<role>:<round>:<reviewer>:<attempt>:<status>` keys, a cost row for each attempt:

| Status | The attempt |
|---|---|
| `ok`, `kept` | ran. `kept`: another call wrote the same answer while this one ran |
| `failed`, `stopped` | failed |
| `late` | answered too late: it neither ran nor failed, and is counted apart |

- ***Reviews***: the rounds of a step that the reviewer reviewed, by a review call that ran.
- ***With no finding***: those whose round's last `findings` record names the reviewer in no finding. ***No record***: those whose round has no such record.
- ***Calls***: every attempt of a review, a check or a discussion.
- ***Seconds***: from a call's start to its end, over the calls that recorded both. ***Seconds a call*** is their mean. A sentence below the table counts the calls that recorded only one or neither.

A row cites the costs comments of the reviewer's calls, then the timelines of the records its reviews are looked up in. A reviewer that only the records name has no call: its counts are 0, its seconds are `-`, and its row cites the costs comment of every call read.

A cost row whose `cli:` key has another form is counted in neither table by reviewer, and a sentence names it. `read` lists such a line as a [fault](#faults) and leaves it out, so only a run directory changed after `read` has one.

### *Skill steps*

What the steps of kind `skill`, which run another larch skill, cost and left behind. The targets and the hand-offs come from [the two tables](implement-epic.md#skill-steps) that a protocol-2 checkpoint keeps in each session's timeline comment, so they outlive the run's scratch directory. With no `state` block, with one that can't be read, or with no skill step in it, one sentence says so. Every table lists every skill step, with `-` for what nothing recorded.

**What a skill can give to be counted here.** Each field is optional, and one that is not given shows `-`:

| Field | Where the skill gives it | What it fills |
|---|---|---|
| `targets: <n>` | the hand-back | *Targets given* |
| `follow-ups: <issue>=<kind>[,<issue>=<kind>...]` or `none` | the hand-back | *Kind* |
| `fix: yes` or `fix: no` | a target's report | *Fix made* |
| `follow-up: <issue> <kind>` | a target's report | *Kind* |

#### Targets

A row for each target a report row names, in byte order within its step. *Reports* counts the rows over the sessions covered, and *Last report* is the latest one's `report`: `gathered`, `relayed` or `none`. *Fix made* is `yes` where any report says so, `no` where they say only that, and `-` where none says.

A second table has a row for each step. *Agents*, *Starts* and *Dollars* are those of the agents the skill started (role `skill/sub`), without CLI calls. They are `0` for a step whose skill agent started none, with `?` dollars when a session covered lacks costs that may be any step's, and `-` for a step with no cost row of a skill. *Targets given* is the `targets` of the step's latest hand-back. No report says which agent worked its target, so no table splits an agent's dollars by target.

#### Hand-offs

A row for each agent that ran the skill (role `skill`), a successor included, by its first request.

- ***Finished*** is that of the hand-back recorded for the agent in its session, else what [its transcript](#the-owners-and-skill-steps-transcripts) says, else `-`.
- ***Outstanding*** joins the `waiting`, `waiting_for` and `stopped` cells of a hand-back that did not finish. A cell the skill did not give is left out, and one it gave empty is `none`. Without such a hand-back it is what the transcript says, else `-`.
- ***Notices*** is the cost row's count, `-` in a record from before that column.

#### Notices by child

The notices of `notices.tsv`, counted by the child that waits and the background call it had last made. The child's id stands after its description, since two children may have one description. An agent whose transcript was read and holds no notice has the row `none`, `-`, `0`. One whose transcript was not read has `unknown`, `unknown` and its cost row's count.

#### Follow-up issues

The rows of `followups.tsv` by the skill's own word for why it filed each issue, and `all` for each step.

- ***Kind*** is `-` where the skill gave none, and for an issue [the forge couldn't read](#what-the-forge-knows).
- ***Unknown*** counts the issues whose state or whose repository's archived flag the forge couldn't give. They count in no other column but *Issues*, so with any of them *Last closed* is a lower bound.
- ***Won't do*** is `closed_as` `not-planned`: GitHub's reason, or GitLab's status.
- ***Last closed*** is the latest closing day the forge gave, `-` when it gave none.

The columns are `-` in a run directory with no `followups.tsv`, which `read` filled before it asked the forge, and with a `state` block that has no found list.

A cell cites the costs comments of its agents and the timeline comments of its hand-back and report rows. What a transcript says rests on its agent's costs comment, and a follow-up row on `state`.

With `--session`, the agents and the recorded rows are the named sessions' alone, and the issues those found in the steps their agents were charged to. A step with a hand-back or a report recorded there, and no agent charged to it, is listed with `-` for its issues.

### *Timelines*

These tables show where the steps' time went and how they landed, from the step owners' logs. The run's own lines, and those of no step (`-`), are left out. With no step's line in the epic, or with `--session` none of the selected steps', one sentence stands instead, and [*Overtakes*](#overtakes) after it with `--beside`. Times are `H:MM:SS`, and a row's evidence is the `timeline:<key>` of each session whose lines it read.

**The time after a line** runs to the step's next line, whatever that is. So the time after `start` is an agent at work, and the time after `handback` is the owner deciding what comes next.

- A `wait` line is timed past the context readings logged as the wait begins (notes `context <verdict> <context> <requests>: ...`). They carry the wait's time and get none of their own. A wait with only readings after it has no time.
- A step's last line has no time.
- A gap between two sessions counts in the time.

#### By step

A row for each step: the state table's steps in its order, then any other by name.

- ***After*** and a phase: `<lines>, <the time after them>`, `<lines>, -` when none of them has a time, and `-` with no line of the phase. Version 58's `own <n>` line counts as `start`. A phase that isn't one of protocol 2's 17 is in *Each line* alone.
- ***Agreed to merged***: from the step's last agreement to its last `merged` line after it. An agreement is an `agreed` line, a note that starts with `agreed` and a space, or an `end` that starts `agreed`.
- ***all***, with more than one step: the sums over the steps, and in *Agreed to merged* `<steps with one>, <sum>`. The steps overlap, so the sums can exceed *Elapsed*.

#### Landings

A row for each step whose log has a note about its request for a project's [landing lock](implement-epic.md#landing-locks), and `all` with more than one. The notes are those of protocol 2's `land`: `landing: asks for the lock of ...`, `takes the lock of ...` and `gives up the lock of ...`.

- **A landing** runs from a `takes` note to the step's next line whose phase isn't `wait`, `pipeline`, `note` or `merged`, or to its next `takes` note. A wait after a landing's conflict counts as that landing's until the step is reviewed or agreed again.
- ***Before the last*** is the time after each of a landing's waits but its last: the pipelines run again because the default branch moved.
- ***Waited for the lock*** adds the seconds that the `takes` and `gives up` notes name. The next three columns split it by who waited: the step's owner (`owner`), the session agent landing a step itself (`driver`), and the session agent landing a reformat step (`reformat`).
- ***The owners', priced*** prices the owners' wait as [*Waits, priced*](#the-context-tables) does. Only an owner waits inside its own context, so nobody else's wait has a price.

#### Conflicts at landing

A row for each `landing: ends conflict <PR>: <why>` note. It covers the step's lines up to the next `wait` or `merged` line of the same PR, or the next such note. Another PR's line, in a stack, ends nothing.

*Paths* gives what the last `rows:` note there merged and left. With none, it gives the paths that the PR's `conflict <n> <PR>: ...` note names, all as left, and `unknown` with neither.

*Resolved by* is the first of these that holds:

| Shown | When | Dollars |
|---|---|---|
| `rows` | the `rows:` note left no path | `0.00` |
| `git` | there is no `rows:` note, and the `conflict` note says `clean` | `0.00` |
| `unknown: no wait or merge after it` | the step went on to no `wait` or `merged` line of the PR | the fixer's, or `unknown` |
| `fixer <description>` | a fixer was started before the check after agreement, and its hand-back says it fixed something | the fixer's |
| `unknown: fixer <description> ...` | that fixer `fixed none`, `ended with no file`, as a hand-back out of its form shows too, or `handed back nothing` | the fixer's |
| `the owner, in line` | a note left paths, and no fixer was started | `unknown` |
| `unknown` | nothing tells | `unknown` |

The check after agreement starts at a `review` line or a `checked <m>:` note. A fixer's dollars are the cost rows of its description, however it ended, and `unknown` with none.

A second table counts each path of the `rows:` notes over the conflicts, in the order the notes first name them. A sentence below them counts the owners started for a conflict (`own <n>: conflict`) in a step with no `ends conflict` note before that.

#### Overtakes

A row for each request for a landing lock that asked later than another for the same project, took the lock, and ended before the earlier one did. A request ends when its waiter takes the lock or gives up, by the seconds its note names. One with no such note is listed below the table and compared with none.

With `--beside`, the other run's requests join these, each step named `<epic>:<step>`: two epics that land in one project share its lock.

#### Merges into the default branch

A row for each project the run merged into, from its first to its last `merged` line. *Others'* counts the commits of [`merges.tsv`](#what-the-forge-knows) in that span that no `merged` line of the run names. *Branch* and *Others'* are `-` where the forge couldn't answer, and in a run directory with no `merges.tsv`.

- The two columns rest on slightly different spans at the first merge. A `merged` line is logged after its merge, so the run's first merge counts in *The run's* though its commit is usually just before the span. A commit of someone else between the two is in neither column.
- In a project whose merges fast-forward, each commit of a PR but its head counts as another's, the run's own among them.

#### Pipeline waits

A row for each project and session, with the median and the longest of the run's own waits (*Pipelines*, the `wait` lines) beside those of the CI's duration as the forge reported it (*Timed by the forge*, the `pipeline` lines). A long wait beside a short pipeline can be a slow reaction, but also the queue, which GitLab's duration leaves out, or a gap between two sessions.

A wait's project is that of the PR reference at the start of its text or right after `CI on` and a space, and `-` with neither. So a wait on the landing lock, whose text names the epic of the lock's holder, counts for no project. A `pipeline` line counts when a CI URL stands in it with whole seconds right after, and its project is read from the URL:

| Forge | URL | Duration |
|---|---|---|
| GitLab | `<scheme>://<host>/<project path>/-/pipelines/<n>` | the pipeline's own, without the queue |
| GitHub | `<scheme>://<host>/<owner>/<repo>/actions/runs/<n>`, a job's path after it allowed, or `.../<owner>/<repo>/pull/<n>`, which `ci-wait` prints there because a head's checks can come from several runs | from the first check's start to the last one's end |

The two durations measure differently, so compare them within one forge only.

A line falls in the session that started last at or before it, by the time in each session's key, and in `-` before any. `--session` places every step's lines first, those of steps its sessions' agents were not charged to included, and only then leaves out the lines that fell elsewhere. So a session's row is the same in the full figures and in its own. The median of an even count is the whole part of the mean of the two middle values.

#### Each line

Every step line in order, with the time until the next, so that a proposal can cite the line behind a figure.

### *The driver*

Fourteen tables show what the session agents spent around the owners, how long the run waited on the operator, what lies between one session and the next, and what filled the two drivers' contexts. The first seven read the epic's records, and two cells of theirs [the drivers' transcripts](#the-drivers-transcripts). From [*Context by source*](#context-by-source) on, the tables read the transcripts, the cost rows and [the skill since each session](#the-skill-since-each-session). None reads the forge, so GitHub and GitLab epics give the same tables. Times are UTC, durations `H:MM:SS`, and dollars to the cent. With no session in the epic, the sentence of [*Sessions*](#sessions) stands instead.

#### By interval

A row for each checkpoint line of each session: *From* is the time of the line before, or the session's start, and *Requests* and *Dollars* are what was added since. *Context at the end* and *Steps finished* are the line's own. *Dollars a request* is `-` with no request. A checkpoint keeps at most one line per 10 minutes, plus the last. A session with no checkpoint line, such as one recorded late that no checkpoint had recorded, is one row of `-`. A session with no costs comment rests here and in [*Both, a step*](#both-a-step) on its anomalies comment, else on its timeline.

#### Pauses over an hour

The intervals longer than 3,600 seconds. With no checkpoint in one, nothing was handed back, landed or put on the waiting list, and the session agent's one-hour cache lapsed unless it sent a request. With none it says `None.`, and with no checkpoint line at all `No checkpoint lines: the pauses are unknown.`

#### Questions

A row for each asking, from the timeline's `ask` and `answer` lines in time order. An answer settles the latest open `ask` of its ref.

- ***Answered*** and ***Open for*** are `-` while it is open, and *Holds* is `-` for no step.
- ***Answer*** is the operator's words. A PR whose approval the answer lifted follows them, as `(lifts <PR> at <head>)`. It is `-` while the question is open and where the line has no words, as under protocol 1.
- **`--session`** keeps the questions asked from a named session's start to its end, whichever step's log has them. A named session with an unknown start or end keeps them all.

With none it says `None asked.`, and with no timeline `No timeline in the epic: the questions to the operator are unknown.`

#### Between sessions

A row for each session with a costs comment but the first, against the one that started before it. A session with no known start keeps its place after the row before it in `sessions.tsv`. With `--session`, only the rows of the named sessions.

- ***Gap***: from the end of the one before to its start. It is `overlap` where it started first, and `-` where either time is unknown. *Held* and *Operator* are `-` for both.
- ***Held***: `<step> since <time>` for each step held at any moment of the gap, `-` for none, `unknown` with no timeline. A hold begins at an `escalate` line, at an `end` that starts `escalate`, or at an `ask` that holds the step. It ends at the answer of the last question that still holds the step, at a note `own <n>: ...`, or at any other line of the step but a note. This cell also rests on the timelines its holds began in.
- ***Operator***: the times of the operator's messages in the gap, from the transcripts of the two sessions' loop drivers. It is `none` where a transcript was read and holds none, `-` where neither was found, and `unknown` for a read made before `messages.tsv` existed. A time stands once for each message sent in that second. Messages of a transcript the two sessions share count once, and so do those of the same second where a costs comment names no transcript.
- ***No costs row***: the sessions of the next table that fall in this gap. This cell also rests on what shows them. *Evidence* lists the ids of both cells; the row's others rest on its two sessions alone.

With no row it says `None: fewer than two sessions ran the steps.` or, with `--session`, `None: these sessions are the first that ran the steps.`

#### Session numbers with no costs row

A session agent that died before its first checkpoint leaves no costs comment. This table shows it, in its loop's order of numbers.

| Known from | The session |
|---|---|
| `the transcript` | was started by the loop driver, as its transcript shows, and has no costs comment, whatever else records it |
| `the anomalies` | has an anomalies comment and no costs comment |
| `the timeline` | has a timeline comment and neither of the other two comments |
| `the numbering` | its number lies between two its loop recorded, and no record of any kind has it |

Sessions that name no loop, as every protocol-1 session, are taken as one loop. Protocol 1's numbers are those of its session agents. A loop can start past 1 when it resumed another driver's directory, so numbers below its lowest are not counted.

A session without a costs comment recorded neither its loop nor its number, so its start tells them: it takes the lowest free number between the numbered session before it and that loop's next one. Where there is none, its number is unknown and *Between* is `-`. A session whose costs comment has no number takes one the same way, of its own loop alone, and has no row here.

More than 100 missing numbers in a row are one row, `sessions <first> to <last>`: only a malformed record leaves so many.

A session the transcript shows has the number its call names. Its key is that of a session with no costs comment that began between the call before and its own, where there is one. A call made while a recorded session of its number ran is that session's. So is the last call right before a session whose key was issued a second past the clock, whether or not its end is known. From its key on, a session whose end is unknown has only the first call, and only when that call comes before the next recorded session's key. The conversation can hold several loops, so its loop is the one with room for the number then: that loop's recorded sessions before the call have lower numbers, and those after it higher ones. The loop of the recorded session nearest before the call is tried first. Where none has room, the row names no loop and comes after those that do.

*Started* is the time of that call, and `-` for a session known from elsewhere. *Between* is `before <session>` for the gap the session falls in. For one the transcript shows, it is the gap that contains *Started*. For the others it is the gap after the nearest lower recorded session of their loop, when the next session to start is a later one of that loop and both times show a gap. With `--session`, the table keeps the named sessions and those that fall right before one. With no row it says `None.`

#### By question

A row for each asking, under the session that started last at or before it by the time in its key, with the work the question caused. That is each cost row whose item names the question (`@q<n>`, or a `q<n>` that is no step's name), or whose item is `-` and whose description's first word is `q<n>`. A row counts under the latest asking of its ref at or before the row's first request. With no such asking, it counts under its own session, with *Asked* `-`.

- ***Agents*** counts the rows that are no CLI calls.
- ***Rounds*** counts the distinct rounds of the CLI calls, `<n>-<k>` as `<n>`, and is `-` with no call.
- ***Dollars*** sums all the rows.

With `--session`, it shows the askings in the named sessions and those with work charged in them, and counts the named sessions' cost rows alone. With no row it says `None asked, and no agent's work names a question.` or, with no timeline, `No timeline in the epic, and no agent's work names a question: the questions are unknown.`

#### Both, a step

What a finished step cost each session with the session agent counted in: *Driver* is the driver's dollars of `sessions.tsv`, *Own* the sum of its `own` cost rows (`-` with none), and *Both, a step* the two over the steps finished. It is `-` where either sum is unknown, as with no `own` row, or where the steps finished are no whole number above 0.

#### Context by source

What filled each session agent's context, a row for each of its spans in `contexts.tsv`. *Ends at* is `first checkpoint`, `compaction` or `end`. The seven sources from *Operator* to *Harness* are [the columns of that table](#the-drivers-transcripts), in characters, since tokens can't be split by source. *All* is their sum. Thinking, the system prompt and the tool definitions are in none: *Opening* below holds the last two. A session with no transcript is one row of `-`.

#### Compactions

A row for each compaction of the session agent: *Trigger* is `auto` or `manual`, and *Before* and *After* are tokens. Each is `-` where the transcript doesn't say. A transcript with no compaction is one row of `none`, and a session with no transcript one row of `-`.

#### Opening and drain

A row for each session, from the session agent's row of `drivers.tsv`. *Transcript* says whether it was found.

- ***Opening***: the context at the first request, from the transcript, else from the cost row.
- ***First checkpoint***: the context on the session's first checkpoint line, `-` with none.
- ***Drained*** and ***Its context***: when the session agent began to drain, and at how many tokens. *Drained* is `none`, and *Its context* `-`, where every checkpoint it ran said its context was under the limit.
- ***From***: `recorded`, `transcript` or `checkpoint`, as [`read` found it](#the-drivers-transcripts). `checkpoint` says only that the limit had been reached by then.

#### The loop driver's model

A row for each cost row of the loop driver. *The skill's* is `sonnet`, the model family `/implement-epic` names for its loop driver. *Same* compares each of the row's models with it by family: the model's name in lower case, without a leading `claude-`, up to its first `-`. It is `yes` where all match, `no` where none does, `mixed: <the matching models> of <n>` otherwise, and `unknown` with no model recorded. With no such row it says `None: no session ran under the loop driver.`

#### The loop driver's requests by prompt

The requests of the interval the loop driver's cost row priced for the session, by what began their turn. *Prompt* is the turn's `prompt` in [`loop-turns.tsv`](#the-drivers-transcripts). A session has a row for each prompt that has requests there, and an `all` row. The sessions' intervals don't overlap, so summing them counts the loop once.

- ***Dollars***: each request at the prices `/implement-epic` prices by, the whole request times its model's factor when its context is past the model's threshold. It is `-` where no request had a price.
- **A request whose model has no price** is counted in the requests and in no dollars. A line after the table lists them: ``With no price, counted in no dollars: `<session>`, <n>; … (<models>).``
- **A session with no transcript or an empty interval** is one row of `-`.

#### The operator's messages

A row for each turn of the loop driver's that the operator began, in the same interval, by time. *Time* and *Prompt* list each message of the turn, `operator` or `answer`, comma-separated. *Purpose* is the turn's `purpose`, `-` for none. *Requests* and *Dollars* count as in the table above.

**The operator's words are never shown.** A message can name a private project, so `read` copies none and the row has its time alone.

Turns outside the interval are counted alone: ``Outside the interval, left out: `<session>`, <n>; ….`` A session with no transcript or an empty interval is one row of `-`. One whose interval has no turn of the operator's has no row, and with no row at all the table says `None: no turn of the operator's in any loop driver's interval.`

#### Skill versions

A row for each session. *Loop* is its loop's id. *Recorded* and *Source commit* are the release version and the source commit, by its first 8 characters, of the session's `skill` line. Each is `-` where none was recorded.

*Changed* is `yes` where *Recorded* differs from that of the same loop's session before, and `no` where it is equal. It is `-` for a loop's first session and where either version or the loop is unknown. larch never updates itself, but the installed release can be refreshed between two sessions of one loop.

#### A read from before a table

A run directory that `read` filled before it wrote one of these tables has a sentence in that table's place:

| Table | What it says |
|---|---|
| *Context by source* | `No contexts table: read ran before it read the drivers' transcripts, so what filled the contexts is unknown.` |
| *Compactions* | `No compactions table: read ran before it read the drivers' transcripts, so the compactions are unknown.` |
| *Opening and drain* | `No drivers table: read ran before it read the drivers' transcripts, so the openings and drains are unknown.` |
| *The loop driver's requests by prompt* | `No table of the loop driver's turns or requests: read ran before it read the drivers' transcripts, so what they were spent on is unknown.` |
| *The operator's messages* | `No table of the loop driver's turns or requests: read ran before it read the drivers' transcripts, so the operator's messages are unknown.` |
| *Skill versions* | `No skills table: read ran before it read each session's skill version, so the versions are unknown.` |

### *Anomalies*

Every anomaly the session agents logged, with the issue it was filed as, so that the proposal can answer each. Sessions stand in the order of `sessions.tsv`, entries in the order they were logged.

- ***Anomaly*** is the entry's `A<n>`. What a session wrote before its first entry is `-1`, `-2` and so on: one row for each line, or for each list item with its indented lines and the deeper items under it. Those rows rest on the session's anomalies comment, the others on their own entry.
- ***Issue*** is what the `Filed as:` line names, a reference or a URL as it was written. It is `-` for an anomaly that was not filed, with the reason in *Why*, and `?` where no issue is named or there is no such line.
- ***State*** is `open`, `closed`, `unknown` where the forge could not say, or `-` with no issue. `read` asks for the issues of numbered entries alone, so an issue named in the words before them is `unknown`.

With no anomalies comment in the epic it says `No anomalies recorded in the epic: no session logged one, or the run predates the record. The anomalies are unknown.` With comments but no row for the sessions covered, it says `None in the sessions covered.` Covered sessions whose comment can't be read are named: `Unknown: the anomalies of <sessions>, whose anomalies comment can't be read.` With no `anomalies.tsv` in the run directory, [its sentence](#worth-a-look-their-issues) stands in place of all these.

#### By state

A row for each session, with its anomalies counted by state. *Not filed* counts the issues `-`, and *No issue named* the issues `?`. A session with no readable anomalies comment is a row of `-`, as every session is with no `anomalies.tsv`. The sessions with anomalies and no costs comment follow the others.

### *Skill since*

What each session ran, beside what [upstream had](#the-skill-since-each-session) when it started. A fix that merged since needs no proposal.

- ***Version*** and ***Source commit*** are the release the session recorded and the commit it was cut from, `-` where it recorded none. Commits are shown by their first 8 characters.
- ***Upstream at its start*** is the default branch's head then, `same` where it is the source commit, and `?` where upstream couldn't answer.
- ***Commits it lacked*** counts the later commits after its source commit's time and at or before its start. It is `-` where either time or the later commits are unknown.

#### Later commits to the skill

The commits of `skill-commits.tsv`, oldest first, after the earliest baseline of the sessions covered. *Closes* and *Names* are `none` for a commit that closes or names no issue. *Mark* and *Why* are [`read`'s](#the-skill-since-each-session). A row rests on the anomalies its mark rests on, so one that rests on the epic's name alone has the evidence `-`. Its *Why* rests on every anomaly it lists.

A line under the table counts the marks: `Explicit fix: <n>. Worth a look: <n>. Neither: <n>.` A fix that names its failure in words alone is no explicit fix, so read the commits worth a look for one.

With `--session`, the marks, *Why* and the counts are computed anew from `skill-marks.tsv`, from the named sessions' anomalies and the epic alone. In a run directory with no such table each mark is `?`, *Why* is `unknown for these sessions: no mark evidence, read the epic again`, and the counts are `Explicit fix: ?. Worth a look: ?. Neither: ?. Unknown: <n>.`

With no later commit it says `None.`, and where upstream couldn't answer `Unknown: the upstream repository couldn't answer for the skill's commits.`

#### Worth a look, their issues

Each issue that a commit marked `worth a look` closes or names, once, with those commits and its state: `open`, `closed`, or `unknown`. A commit whose issue is still open is likely a partial fix. The line `Open: <n>. Closed: <n>. Unknown: <n>.` counts them.

With no such issue it says `None: no commit marked worth a look closes or names an issue.` Where the later commits are unknown it says their sentence, and where their marks are `Unknown: the commits' marks are unknown for these sessions, read the epic again.`

An audit read before `read` wrote one of these tables has a sentence in its place:

| Table | The sentence |
|---|---|
| `anomalies.tsv` | `Unknown: the audit was read before the anomalies were.` |
| `skills.tsv` | `Unknown: the audit was read before the sessions' skills were.` |
| `skill-commits.tsv` | `Unknown: the audit was read before the skill's commits were.` |
| `skill-issues.tsv` | `Unknown: the audit was read before the issues' states were.` |

### *Session against session*

The last table: a row for each figure and a column for each session covered, so that two sessions can be compared cell by cell. With `--beside`, the other run's sessions follow this epic's, each named `<epic>:<session>`. The other epic may be on another forge. With only one column there is one sentence in place of the table.

**A cell rests on its column's session alone**: on that session's costs comment and, for a figure of the steps, on its epic's `state` block, which holds the found list too. The row's *Evidence* names every column's, and its `Figure` cell in `figures.tsv` every column's session, one with no evidence included. So a proposal that quotes one cell can cite only that session, and calling a pattern a trend takes cells of two or more columns.

A session with no cost row at all, as one whose costs comment or its agents table is missing, counts nothing: its agents, CLI calls, items and steps are `-`, not 0.

| Row | What it holds |
|---|---|
| `Skill`, `Recorded`, `Started`, `Requests`, `Over 200k`, `Written again` | the session's own, as in [*Sessions*](#sessions) |
| `Driver, dollars`, `Agents, dollars`, `Total, dollars` | the session row's; the agents' include the CLI calls |
| `Driver's share` | the driver's dollars of the total |
| `Agents, the driver apart` | its cost rows but the drivers' and the CLI calls' |
| `Dollars an agent`, `Mean peak of an agent` | the means of those agents that recorded one |
| `Agents past 150,000` | those whose peak passed the fixer limit |
| `Agents started more than once` | those with more than one start |
| `Paid CLI calls`, `Paid CLI calls, dollars` | the CLI calls that cost more than $0, and their sum |
| `Items its agents were charged to` | the distinct items of its agents and CLI calls. A session agent's number is no item. `-` for a session recorded late that charged none |
| `Steps finished`, `Average finished`, `Steps started`, `Average started` | the tripwire's, as the session recorded them |
| `Steps its agents worked` | the state's steps among those items. A step that spans sessions counts in each |
| `Of them reviewed` | those that [count as reviewed](#steps), whichever session of the epic was charged the review |
| `Mean rounds a step`, `Findings that block`, `Findings that don't`, `Reached the cap`, `Decided alone`, `Red after agreed` | over the reviewed steps, `-` with none. `Decided alone` is also `-` in a state from version 58 |
| `Bugs its own review left against them`, `Bugs found against them afterwards` | the two kinds of bug of [*Quality*](#quality) against the steps worked, `-` with no such step or no found list. An issue against no step, or against nothing named, is in neither |

The rows from `Steps its agents worked` down are the state's latest, the run's, for the steps the session's agents worked, not what they were during that session. They are `-` where the epic has no state table, or where the items are unknown.

## `check`

```text
larch audit-epic-run check --run <run> --proposal <run>/proposal.md
```

The model writes the proposal, `<run>/proposal.md`, from [`proposal-template.md`](../skills/audit-epic-run/references/proposal-template.md). `check` checks it against `evidence.tsv` and `figures.tsv` before anything else reads it. It reads only local files, so it works the same on GitHub and GitLab.

| Outcome | Output | Exit |
|---|---|---|
| every rule holds | `changes <n>`, then `check ok` | 0 |
| a rule is broken | `check invalid`, then a `fault <text>` line for every fault | 2 |
| the run directory, `evidence.tsv`, `figures.tsv` or the proposal is missing, or a table is not in the form its command writes | `refused <why>` on stderr | 1 |

Text in a code fence or an HTML comment is not checked. A comment's mark inside a code span is text.

### The proposal

It starts with the title `` # What the runs of `<epic>` say to change in the skills ``, the epic as `run.tsv` names it. Then come these headings, exactly and in this order: *What the runs show*, *Proposed changes*, *The anomalies*, *What the audit couldn't see*, *What the figures can't tell*, *What not to change*, and *For the next run*. A heading with nothing to say has the line `None.`. An empty one is a fault, since a reader can't tell "nothing" from "forgotten".

Each change is a section `### <n>. <the change, in a line>` under *Proposed changes*, numbered from 1 in turn. It has these bullets, each once and not empty:

| Bullet | What `check` asks of it |
|---|---|
| **The skill's text** | names a path under `/implement-epic`'s [paths](#the-skill-since-each-session) or the audit's own: `skills/audit-epic-run/`, `crates/larch-core/src/audit_epic_run/`, `crates/larch-cli/src/audit_epic_run_commands.rs`, `docs/audit-epic-run.md` |
| **The figures it rests on** | holds [sources](#sources) alone, with a comma between them |
| **What it would have saved** | quotes at least one figure |
| **What it would cost in quality** | is there |
| **How to tell, in the next run** | is there |
| **Scope** | is `single session` or `trend`, by [the sessions the sources rest on](#scope) |

The arithmetic of a saving is not worked out: the check pins the figures it rests on, and the panel reads the sums. Whether the dearest saving comes first is not checked either.

### Sources

A source is one of:

- an evidence id in backticks: a row of `evidence.tsv`, or `round:<step>:<file>` for a file that [`rounds`](#rounds) copied;
- a quoted figure: `` `<value>` (<table>; <row>; <column>) ``.

The three parts are the `table`, `row` and `column` of one line of [`figures.tsv`](#the-evidence-of-a-figure), and the value is that line's `value`, all exactly. For example, `` `35.50` (Session against session; Total, dollars; 20260102T030405Z-9f3a) ``. A figure that a sentence gives has the row `summary`. A place that no line has, or more than one, is a fault, and so is a value that differs.

Every quoted figure is looked up, in any section. A figure with only its table after it, as in `` `35.50` (Sessions) ``, is a fault, since it can't be looked up. So is one whose value is not in backticks. A table with no row is known by its heading in `figures.md`.

### Scope

The sources of a change rest on these sessions:

- an evidence id: its `session` in `evidence.tsv`. `state`, `plan` and a round file rest on none;
- a quoted figure: the `sessions` of its one line in `figures.tsv`, not those of its row or table.

A change that rests on no session is a fault. On one, its scope must be `single session`; on two or more, `trend`. So one session's figure never passes as a trend.

### The answers to the anomalies

*The anomalies* answers each row of the *Anomalies* figures table exactly once, one bullet each. `A<n>` is the row's *Anomaly*, which is `-1`, `-2` and so on for a session's words outside any entry:

```text
- `<session>` `A<n>`: fixed already: <why>
- `<session>` `A<n>`: proposed here (<n>.): <why>
- `<session>` `A<n>`: left: <why>
```

`fixed already` is a fault unless the row's *State* is `closed`, and `proposed here` must name a change of the proposal. `None.` is allowed only when the table has no row. When no session recorded an anomalies comment, the section must also have the sentence `The drivers' anomalies are unknown.`

## `decisions`

```text
larch audit-epic-run decisions --run <dir> [--count <n>]
```

`decisions` reads what the operator decided on earlier audits and writes it to `decisions.md` in the run directory. It writes nothing to a forge. On success it exits 0 and prints:

```text
wrote <path>
audits <n>: <ref> ...
not-counted <n>
destination <ref|none>
```

`audits` names the items with a counted section, newest first, or prints `audits 0: none`. A refusal prints `refused <why>` on stderr, exits 1, and writes no `decisions.md`. Once the arguments, the page setting, and `run.tsv` are accepted, a refusal also removes an earlier `decisions.md`; before that, an earlier one stays. The forge refusing to list the items, or an item's comments, is such a refusal.

### What it reads

It reads only the destination in `run.tsv`: a GitHub repository's issues, or a GitLab group's own epics, open and closed, newest first. Pull requests are skipped. An item is read only when its title starts with `/audit-epic-run:` and a space. The title selects what to read and proves nothing.

Reading stops when `--count` items (default 5) each gave a counted section, or after `LARCH_AUDIT_EPIC_RUN_DECISION_PAGES` pages. An item with no counted section takes no place in the count.

With no destination, nothing is read. `decisions.md` then says `None: no destination is configured for <forge>; set <key>.`

### The decisions section

The operator's decisions are a marked section in an audit item's body or in one of its comments:

```text
<!-- larch:audit-epic-run-decisions:start <audit id> -->
## The operator's decisions (<YYYY-MM-DD>)

1. taken: <the item, in a line>
   words: <the operator's words, one line, or ->
2. not taken: <the item>
   words: <...>
3. changed: <the item as voted>
   to: <the item as the operator changed it>
   words: <...>
4. taken: <the item>
   changes: <earlier audit id> <item number>
   words: <...>
<!-- larch:audit-epic-run-decisions:end <audit id> -->
```

- Both marks carry the same audit id. The date is the UTC day the section was written.
- An item has one disposition line, `taken:`, `not taken:`, or `changed:`, and ends with one `words:` line. `changed:` needs one `to:` line. `changes:` is optional. Item numbers are the voted list's, each used once.
- `words:` holds a line break as `\n`, a tab as `\t`, and a backslash as `\\`. The reader keeps them so. A raw tab or carriage return, or any other escape, makes the section malformed.
- Blank lines are allowed. Any other line makes the section malformed, as do a missing end mark, an end mark with another id, a second begin mark before the end, and a section with no items.
- A second begin mark starts a section of its own, so a lost end mark doesn't hide the next section.
- Marks inside a code fence are text.

### Which sections count

A section counts only when it is well formed, the author of its body or comment has write access at the destination, and so does every account that ever edited that body or comment. Write access is GitHub's `write` role or above, or GitLab's Developer role or above in the group, inherited membership included. An edit to a body voids every section in it, because the forge doesn't say which lines an edit touched.

GitLab keeps only the last editor of a comment, so an edited GitLab comment never counts. Where the author, an editor, or an access level can't be read, the section doesn't count.

### `decisions.md`

```text
# What the latest audits decided

## <item ref>: <title> (<open|closed>)

<item URL>

### Audit <audit id>, <body|comment <id>>, <YYYY-MM-DD>

1. taken: ...
   words: ...

## Not counted

- <item ref>, <body|comment <id>>: <why>
```

It says `None.` when nothing counts. `## Not counted` is there only when a section didn't count: the operator should be asked for that decision again. A `changes:` line adds `(changed by <audit id>, item <m>)` to the item it names, or, when no counted item has that id and number, `(names no counted decision)` to itself.

## `panel`

```text
larch audit-epic-run panel --run <dir> --reviewer <codex|cursor|opus|fable> --role review --round 1
larch audit-epic-run panel --run <dir> --reviewer <codex|cursor|opus|fable> --role vote --round <k>
```

`panel` makes one reviewer's call. Four models, Codex, Cursor, Claude Opus and Claude Fable, each review `/implement-epic` and `/audit-epic-run` for bugs, quality and cost, beside the audit's proposal, figures and earlier decisions. The figures show what the runs cost and how their quality held; the reviews look for what no run has hit yet. A review's round is always 1. With `--role vote` the same reviewer votes in one round, in [the session of its review](#a-reviewers-vote). All four calls may run at once.

The command makes no forge call, and tells the reviewers to make none, so it is the same on GitHub and GitLab. It prints one of these lines last:

| Line | Exit | Meaning |
|---|---|---|
| `wrote <file>` | 0 | the review, `<run>/review-<reviewer>.md`, or the vote, `<run>/vote-<k>-<reviewer>.md` |
| `kept <file>` | 0 | the file was there already, and no CLI was called: the first answer wins |
| `failed <why>` | 2 | the call failed, and `<why>` is a new line of `<run>/panel/<reviewer>/review-1.failed`, or `vote-<k>.failed` |

`unrecorded <why>` before it says that the call's usage could not be kept. The answer stands.

A refusal prints `refused <why>` on stderr and exits 1. These come before any CLI is called: a reviewer, role or round that is none of the above; a run directory with no `run.tsv`; for a review, a `proposal.md` or `decisions.md` that is missing or empty; for a vote, a `thread-<k>.md` or `list.md` that is missing or empty; a broken pins table, or one with no row for the reviewer; an effort given for Cursor, whose models take none; a malformed time limit; and a `<run>/panel` or `<run>/panel/<reviewer>` that is a symlink, which could lead a write or a removal out of the run directory.

### The reviewers

The models and efforts are the `review` rows, and for a vote the `discuss` rows, of `/implement-epic`'s [pins](implement-epic.md#reviewers), `skills/implement-epic/reviewers.tsv` or the file `LARCH_IMPLEMENT_EPIC_REVIEWERS` names, so the audit reviews with the models a step's review uses. The calls go through `/implement-epic`'s [reviewer transport](implement-epic.md#reviewer-calls-staging-a-step), which gives each CLI read-only tools.

Before a reviewer's first call, `/implement-epic`'s probe checks that its CLI is installed and logged in and lists the review's pinned model. One that is down is not called: the line is `failed unavailable <why>`.

A reviewer keeps one session for the whole audit, in `<run>/panel/session-<reviewer>`, so that a retry or a vote doesn't read both skills again. The session is kept as soon as the CLI answers, before the answer is checked. When the CLI says the session is gone, the file is removed and the next call starts a new one.

What the CLI printed, and `usage.tsv` with a row for each call's tokens, times, outcome and billing mode, are in `<run>/panel/<reviewer>/`. The next call first moves what the last one printed to `attempt-<n>/` there, so every attempt can be read. The audit runs outside `/implement-epic`, so its spend is in no epic's costs comment.

### The snapshot

All four review one snapshot of larch's source: the commit the installed release was cut from. The audit's first call takes it and records it in `<run>/panel/snapshot`; every other call waits for that record and reads it.

```text
snapshot commit <sha> <checkout|upstream>[ dirty]
snapshot shipped <version> <why>
```

- `checkout`: the commit came from a larch checkout, the one the audit runs in or the installed plugin itself. When the installed plugin is a development checkout, the commit is its `HEAD`. Uncommitted edits are never reviewed, and `dirty` says there were some. An installed development checkout is known by its commit, and when that can't be read or cloned the call is refused with the reason: its files are never read as `shipped`.
- `upstream`: the commit was fetched by its full id from the repository `LARCH_AUDIT_EPIC_RUN_UPSTREAM` names.
- `shipped`: no commit was to be had, for the reason given. The reviewers read a copy of the installed plugin's `skills/` and `docs/` instead. Each review then has the line `read: the shipped skill text; the Rust was not read` after its first.

Each reviewer has a clone of its own at `<run>/panel/<reviewer>/clone`, and every call checks that it is still at the snapshot. The snapshot is what is reviewed, not what the audited sessions ran: [*Skill since*](#skill-since) reports those.

What a call reads is staged in the clone's `.git/scratch/review-1/`, inside the CLI's workspace and outside the work tree: `brief.md` ([`skills/audit-epic-run/references/review.md`](../skills/audit-epic-run/references/review.md)), `head`, `proposal.md`, `decisions.md`, and `figures.md` when the run has one. `head` is the commit, or `shipped:<version>:<sha256 of the tree>`.

### The answer

The brief gives the form: a block between two marker lines, with the staged head first, findings numbered 1, 2 and so on, each of one kind (`bug`, `quality` or `cost`), and the line `findings: <n>` last. With no finding it has the line `result: none`. The last such block counts. The review file holds the head line with the head whole, the `read:` line in the shipped case, and the findings.

An answer that breaks the form is `failed malformed answer: <each fault>`.

### Retry

Each invocation is one attempt, and the command never retries by itself. A failed call is run once more. A call whose job is killed may have recorded its outcome first, so the skill looks for its review and for a new line in `review-1.failed`. With neither, it runs the call again, at most twice more, and then stops. A reviewer whose `review-1.failed` has two lines is out of the review. One review is enough to go on; with none, the audit stops and reports each reviewer's reasons.

### A reviewer's vote

`--role vote --round <k>` asks the reviewer for its ballots on the items of `thread-<k>.md`. It resumes the session the review kept, so the reviewer votes with both skills already read. Where none was kept, because the review timed out, it starts one and keeps it in the same way. Under [configured accounts](configuration-and-permissions.md#accounts) the reviewer's login is asked before each call, on a resume too. A session that isn't recorded as this account's and this user's is not resumed: a new one starts.

The call uses the review's snapshot and clone. Its files are staged in the clone's `.git/scratch/vote-<k>/`: `brief.md` ([`skills/audit-epic-run/references/vote.md`](../skills/audit-epic-run/references/vote.md)), `head`, `thread.md` (a copy of `thread-<k>.md`), `list.md`, and those of `proposal.md`, `decisions.md` and `figures.md` the run has, for a voter with no session to resume.

The answer has the staged head first, then [ballots](#the-ballots), then the counts of all items together, `for: <a>   against: <b>   amend: <c>`. An answer with a ballot's fault, or with counts that aren't the ballots', is `failed malformed answer: <each fault>`. The vote file holds the head line and the ballots, with no counts.

A failed vote is run once more, and one whose job is killed with no outcome recorded at most twice more. A vote file that is there is never replaced. Past either bound a voter with none is out of the round, and the session writes its file, `none: <why>`.

## The list

`list.md` in the run directory is what the vote decides on. The session writes it: it merges the proposal's changes and the reviews' findings, as a step's owner merges a step's findings, and removes duplicates.

```text
## <m>. <the item, in a line>
from: <id>, <id>, ...
prior: none | <ref>: <the decision it meets, quoted>
form a: <the item as it would be taken>
form b (<who>, round <k>): <an amended form>
```

- Items are numbered 1, 2, and so on, in turn. Each `from:`, `prior:`, and form is one line.
- `from:` names every source of the item. `proposal-<n>` is the `### <n>.` section under the proposal's `## Proposed changes`; one in a code fence or an HTML comment is no change, and a fence or comment marker inside either opens nothing. `<reviewer>-<i>` is the `## <i>.` finding of `review-<reviewer>.md`, for `codex`, `cursor`, `opus`, and `fable`.
- `prior:` is `none`, or starts with the reference of an audit item that [`decisions.md`](#decisionsmd) lists with a counted section, `owner/repo#<n>` or `group&<iid>`.
- The session writes `form a`. Later forms are lettered in turn and come from the tally, `form <letter> (<voter>[, <voter>...], round <k>): <text>`, or from the session when it combines some, `form <letter> (session, combining b and c, round <k>): <text>`. So nobody rewrites an item outside the vote.
- Any other line is ignored, except a level-2 heading that is no item, which is a fault.

Before the vote, the session checks each item against `decisions.md`. An item that a recorded decision rejects either says so on its `prior:` line, with what is new since, or is left out, with the reason given in the proposal. Whether `none` is right is for the session and the voters to judge; `thread` can't tell.

## `thread`

```text
larch audit-epic-run thread --run <dir> --round <k>
```

`thread` checks the list and writes `thread-<k>.md`, which every voter of round `k` reads. It reads only the run directory, so it works the same for either forge. On success it exits 0 and prints:

```text
wrote <run>/thread-<k>.md
items <n>
```

A refusal prints `refused <why>` on stderr, exits 1, and writes nothing.

### What it needs

- `proposal.md` with its `## Proposed changes` heading, and `decisions.md`.
- In round 1, every review done: `review-<reviewer>.md` is there, or `panel/<reviewer>/review-1.failed` has two lines. At least one review must be there. So a list made while a review still runs never reaches a vote.
- In a later round, the tally before it, `tally-<k-1>.md`, with an item still open.

### The check of the list

Every new thread is preceded by this check. Each fault is a line on stderr, before the refusal that counts them:

- an item, or a form, numbered or lettered out of turn;
- a form after `a` that is not `form <letter> (<who>, round <k>): <text>`, where `<who>` is voters, or `session, combining <letters>`;
- a level-2 heading that is no item, or no item at all;
- an item without exactly one `from:` and one `prior:` line, with an empty one, or with no `form a:`;
- a `from:` id that is no change and no finding;
- a change or a finding that is in two items, or in none;
- a `prior:` that names no audit item `decisions.md` lists as counted.

### The thread

Round 1 holds every item. A later round holds the items the last tally marks `open`.

```text
# Round <k> of the vote

## <m>. <the item>
prior: <as in list.md>
form a: <text>
form b (<who>, round <j>): <text>
ballots in round <j>:
- <voter>: <the ballot's heading, after its number>
  <each further line of its reason>
  fix: <an amend's fix line>
- <voter>: <why> (no vote)
```

After round 1, each item shows the ballots of every earlier round, in the order `codex`, `cursor`, `opus`, `fable`, `session`. `(no vote)` is a voter that was out, whose vote file is one `none: <why>` line.

### A thread is frozen once its vote begins

Until a `vote-<k>-<voter>.md` exists, `thread` writes the thread again from the list. After that it prints `kept <run>/thread-<k>.md` and `items <n>` and changes nothing, even when `list.md` was edited: the ballots are checked against the thread the voters read. With `list.md` gone or empty, it refuses.

### Nothing to vote on

When the proposal proposes no change, no review found anything, and the list has no item, round 1 needs no vote. `thread` writes `voted.md`, which says so, and no thread. It prints:

```text
wrote <run>/voted.md
items 0
done included 0 discarded 0 undecided 0
```

## The ballots

Each voter of round `k` has one file, `vote-<k>-<voter>.md`. The voters are `codex`, `cursor`, `opus`, `fable` and `session`, in that order everywhere. The audit's session writes its own file first, before it reads another ballot, so its vote is its own. Then the four reviewers [vote](#a-reviewers-vote).

```text
## <m>. for <form>: <reason, with the figure, line or decision that shows it>
## <m>. against: <reason>
## <m>. amend: <reason>
fix: <the item as amended, in a line>
```

There is one ballot for each item of the thread. It names one kind alone, and a form the thread gives the item. The forms are the thread's and not the list's, because the list may have gained or lost some since the voters read it. Only an `amend` has a `fix:` line, and it has exactly one. A `fix:` line with only blanks counts as none, and a carriage return is a blank. A level-2 heading that is no ballot is a fault, and any other line belongs to the reason above it.

A voter that is out has a file whose only non-blank line is `none: <why>`. That is no vote. The session's own file is never one.

`panel` checks a reviewer's answer and `tally` checks every file with the same code. It names each fault in a line of its own.

## `tally`

```text
larch audit-epic-run tally --run <dir> --round <k>
```

`tally` counts round `k`, adds its amendments to `list.md`, and writes `tally-<k>.md` and `voted.md`. The session never counts. The command makes no forge call, so it is the same for either forge.

### The rule

With `n` voters, those whose file is not `none:`, an item is:

- `included form <f>` when `n - 1` ballots or more, and at least 3, are for form `f`;
- otherwise `discarded` when 2 ballots or more are against;
- otherwise `open`, or `undecided` in the last round.

The thresholds have reasons:

- One dissent doesn't block an item, and two against sink it.
- With a voter out the bar drops with the number of voters, but never below 3. So an outage neither passes an item on fewer voices nor stalls the vote.
- A vote ends after 3 rounds (`LARCH_AUDIT_EPIC_RUN_VOTE_ROUNDS`), so two voters who hold out against each other can't keep it going for ever. What is still open then is for the person.

### What it prints

| Lines | Exit | Meaning |
|---|---|---|
| `<m> <outcome>` for each item of the thread, then `due vote <k+1>` | 0 | counted, and an item is open |
| `<m> <outcome>` for each item of the thread, then `done included <a> discarded <b> undecided <c>` | 0 | counted, and the vote is over; the counts are of the whole list |
| `due vote <k> <voter> ...` | 0 | these voters have no file yet; nothing is written |
| `no quorum <k> <n> voter(s): <voter> ...` | 3 | fewer than 3 voters, so the round can't be counted; nothing is written, and the list is reported as not voted |
| `refused <why>` on stderr | 1 | the input is wrong; nothing is written |

It refuses:

- a round past the most rounds, or a [setting](#settings) for that which is not a whole number above 0;
- a round with no `thread-<k>.md`, a run with no `list.md`, and a round after the first with no `tally-<k-1>.md`;
- an earlier tally without exactly one outcome for each item of its thread;
- a round whose next round is already counted;
- any ballot fault, each first printed on stderr as `vote-<k>-<voter>.md: <fault>`, the session's own `none:` among them;
- a list whose items are not the ones the vote began with;
- an amendment that would need a form after `z`.

A second `tally` of the same files changes nothing.

### Amendments become forms

The `fix:` text of each `amend` on an item left open or undecided is added under that item in `list.md` as its next form, `form <letter> (<voter>[, <voter>...], round <k>): <text>`. It names every voter who proposed exactly that text. A text the item already has a form of isn't added. The next round's voters choose among all the forms, so nobody rewrites an item outside the vote. Before that round the session may add a form that combines compatible ones, as [the list](#the-list) describes.

### `tally-<k>.md`

```text
# Round <k> of the vote: <n> voters (<voter>, ...), <need> for one form to include, 2 against to discard

## <m>. <outcome>: <the item>
for: <f> <count>, <f> <count>   against: <n>   amend: <n>
```

The forms are in the order first voted for, and `for: none` says that no ballot was for one.

### `voted.md`

```text
# The voted list

Voted by codex, cursor, opus, fable and the audit's session, through round <k> of <cap> at most: included at every voter but one for a form (3 at least), discarded at 2 against.

## Included
### <m>. <the item>
included form <f> (round <j>)
from: <as in list.md>
prior: <as in list.md>
form <f>...: <text>
```

Every tally writes it whole. `## Discarded`, `## Undecided: for the person` and `## Still open` follow in the same form, and a section with no item is left out. When the panel read the shipped skill text, `The panel read the shipped skill text: the Rust was not read.` follows the voter line.

- A decided item is frozen. It has the heading, `prior:` line and forms that the thread of the round that decided it gives, whatever `list.md` says since. An included one shows its chosen form alone. The `from:` line is the list's, since a thread has none.
- An open or undecided item is as `list.md` has it, the last round's amendments among its forms, so the person sees every form proposed.

## `file`

```text
larch audit-epic-run file --run <dir> --proposal <dir>/proposal.md --dispositions <dir>/dispositions.tsv
```

`file` files the proposal, the voted list, and the operator's decisions, then links them from the audited epic. The skill runs it only after the person said to file, never on a dry run and never with no person to ask. On success it exits 0 and prints two lines, the same ones when it runs again. A tab separates the columns, shown here as spaces:

```text
filed    acme/tools#40    https://github.com/acme/tools/issues/40
linked    acme/widgets#12    https://github.com/acme/widgets/issues/12#issuecomment-1
```

`commented` replaces `filed` when the item was already open, with the comment's URL.

### Where and what it files

The destination is the one in `run.tsv`. `file` never reads `[larch-epics]`, so it files where `decisions` read. There is no fallback: with no destination it is refused, naming the key to set.

The item is an issue of the repository on GitHub, or an epic of the group on GitLab. Its title has no date, so a second audit of the epic finds the first one's item while it is open:

```text
/audit-epic-run: <epic>: what its runs say to change in the skills
```

When open items at the destination have exactly that title, the body goes on the one with the lowest number, as a comment. Otherwise a new item is made. To find them, `file` lists every item of the destination, 100 at a time, so it takes longer in a large repository.

The body is the proposal, `voted.md`, and [the decisions section](#the-decisions-section), dated the UTC day of the filing. With nothing voted there is no section. Secrets and local paths are redacted. On GitLab, a line that starts with `/` gets a backslash before it, which Markdown doesn't show, since GitLab would run it as a quick action.

The link is a comment on the audited epic, `/audit-epic-run filed what this epic's runs say to change in the skills: <ref> <url>`. It is never a child, because `/implement-epic` reads a child issue with no step as a plan fault.

### The dispositions file

The session writes `dispositions.tsv` from the person's answer, one row for each item of `voted.md`, in any of its sections. A tab separates its columns, shown here as spaces:

```text
item    disposition    to    changes    words
2    not taken    -    -    too dear for what it saves\nkeep the panel as it is
3    changed    cap the review at two rounds    -    two is enough here
4    taken    -    20261201T101500Z-4c2e 3    this time it is worth it
```

| Column | Value |
|---|---|
| `item` | the voted list's number |
| `disposition` | `taken`, `not taken`, or `changed` |
| `to` | the item as the operator changed it, for `changed` alone; else `-` |
| `changes` | `<earlier audit id> <item number>` when this changes an earlier audit's decision; else `-` |
| `words` | the person's own words, their leading spaces kept, a line break as `\n`, a tab as `\t`, a backslash as `\\`; `-` when they gave none |

A missing item, two rows for one, an unknown item or disposition, a missing or misplaced `to`, a malformed `changes`, and empty words are faults. All of them are named in the refusal. With no item in `voted.md`, the file is the header alone.

### Refusals

A refusal prints `refused <why>` on stderr, exits 1, and sends nothing. Besides the faults above, `file` refuses:

- a run directory with no `run.tsv`, or with no epic in it;
- a dry run, whoever calls it;
- a missing or empty proposal, and a missing `voted.md`;
- a proposal or a `voted.md` that holds a decisions mark, or leaves a code fence open, because a later audit could not read the decisions back;
- a body over the forge's limit, 65,536 characters on GitHub and 1,048,576 bytes on GitLab. It is not split: shorten the proposal;
- an account without [write access](#which-sections-count) at the destination, because no later audit would count its decisions. It is checked on every call that may still write, a retry of the link alone included;
- an intent in `<dir>/filing/` that isn't this run's: another write, title or marker, an item target other than the destination, a comment target outside it, or a link target other than the audited epic;
- a call while another `file` works in the same run directory. The lock is the system's, on the directory itself, so it ends with its process.

### A lost reply

There are at most two writes, in order: `item` or `comment`, then `link`. Each posts a hidden first line, `<!-- larch:audit-epic-run-filing <audit id> <item|comment|link> -->`. Before a write is sent, `<dir>/filing/<write>.intent` records its name, target, title, and marker. After the forge confirms it, `<dir>/filing/<write>.done` records the reference and the URL.

A write that fails, or whose reply is lost, prints `failed <write> <why>` on stdout and exits 1. Run the same command again:

- a write with `.done` is not sent again;
- a write with only an intent looks for its marker first: among the destination's items of that title, open or closed, for `item`, and in the target's comments for the others. It is sent only when the marker isn't there.

The choice between an item and a comment is the intent's, so a rerun never comments on the item it made.

## Settings

`read` also takes `/implement-epic`'s `LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT`, for a [drain](#the-drivers-transcripts) nothing recorded. `panel` also takes its `LARCH_IMPLEMENT_EPIC_REVIEWERS`, `LARCH_IMPLEMENT_EPIC_PROBE_SECONDS` and `LARCH_IMPLEMENT_EPIC_GRACE_SECONDS`.

A setting is an environment variable named `LARCH_AUDIT_EPIC_RUN_<NAME>`. Unset or blank keeps the default. A malformed value is refused with the variable's name.

| Setting | Default | What it sets |
|---|---|---|
| `LARCH_AUDIT_EPIC_RUN_DECISION_PAGES` | 4 | how many pages of 50 audit items `decisions` reads at most; a whole number above 0 |
| `LARCH_AUDIT_EPIC_RUN_COMMIT_PAGES` | 20 | how many pages of 100 commits `read` reads at most for one GitHub repository's first-parent walk, upstream's included; a whole number above 0 |
| `LARCH_AUDIT_EPIC_RUN_UPSTREAM` | `zhupanov/larch` | the GitHub repository, `owner/repo`, whose history `read` sets the sessions beside, and which `panel` fetches the [snapshot](#the-snapshot) from |
| `LARCH_AUDIT_EPIC_RUN_REVIEW_SECONDS` | 3600 | how long one reviewer's call may take, in seconds; a number above 0. It is four times a step's, because a review reads two skills whole and one that times out keeps no session |
| `LARCH_AUDIT_EPIC_RUN_VOTE_SECONDS` | 900 | how long one reviewer's vote in a round may take, in seconds; a number above 0. It is a step's call limit, because a vote reads a thread |
| `LARCH_AUDIT_EPIC_RUN_VOTE_ROUNDS` | 3 | the most rounds of a vote; a whole number above 0 |

## The whole-audit tests

`whole_audit_tests.rs`, beside the commands' own tests in `crates/larch-cli/src/audit_epic_run_commands/`, takes one epic through every command in the skill's order, on the fake GitHub forge and on the fake GitLab forge. The model's parts are fixture files, and the panel is the fake `codex`, `cursor` and `claude` programs that `panel`'s own tests use. They need no network and no real CLI.

- The epic has a session that ended normally, one that drained, one whose record is broken, and comments by an account that may not write. The figures, the voted list and the filed body match golden files, the same ones on both forges.
- The audit is filed, `file` runs again and sends nothing, and the next audit reads the decisions back.
- A dry run and an audit with no destination go through the vote, and write nothing to the forge.
- An epic that version 58 recorded is audited, voted and filed. One with no session comment, or with untrusted ones alone, ends before any reviewer is called.

## Why it works this way

### Why a panel at all

The session that writes the proposal has read the figures and chosen what they mean. Asked to check itself, it tends to agree with itself. Four reviewers of other models, or in contexts of their own, read both skills whole and find what the proposal missed or got wrong. They read `/audit-epic-run` too, because a fault in the audit bends every audit after it.

### Why one snapshot of larch's source

The vote compares findings, so all four must have read the same text. A reviewer that read a newer commit would report a rule the others never saw, and nobody could tell a disagreement from a difference in what was read. The commit is the one the installed release was cut from, because its rules are in Rust and an installed plugin ships only the binary.

The shipped fallback keeps the audit going with no commit to be had, at a price: the reviewers read the skills' text and docs but not the Rust that enforces them. They can't see whether a command does what the text says. So each review says that the Rust was not read, and its findings on a command's behavior deserve less weight.

### Why a session is kept before its answer is checked

A review reads two skills whole, which is most of its cost. That cost is spent once the CLI answers, whether or not the answer fits the form. With the session kept first, a retry after a malformed answer asks again in the same session, and the votes resume it too. Checked first, a malformed answer would throw the reading away.

### Why 4 of 5, 2 against, and 3 rounds

- **4 of 5 to include.** A change to a skill reaches every later run, so it needs near agreement. One dissent alone doesn't block it, since one voter can misread an item.
- **2 against to discard.** Two voters who object rule out 4 of 5 in that round, and two seldom misread an item in the same way.
- **3 rounds at most.** The first round shows the reasons, the second lets voters answer them or amend the item, and the third settles an amendment. After that the same arguments come back at the full price of a round. What is still open is a real disagreement, which a person decides.

### Why the session votes first

The session starts the other calls and could read their ballots before it wrote its own. A ballot written after reading four others echoes them, and the fifth voice is lost. So it writes `vote-<k>-session.md` before it reads any other ballot of the round.

### Why a decided item is frozen

An item that was included or discarded is not voted on again. A second vote on a settled item would let a later round undo an earlier one until some round gave another answer, and each round would cost as much as the first. The thread of a round is frozen as soon as one ballot exists for the same kind of reason: a ballot means something only against the text its voter read.

### Why decisions are verified by author and editors

A decision of the person's keeps a change from being proposed again, so a forged one could bury a real fault. Anyone may open or comment on an item of a public repository, so the author's write access is checked. An account with rights can also edit text that another wrote, and the forge still shows the first author, so every editor is checked too. Where the forge can't tell who edited, the section doesn't count. The worst that follows is that the panel argues a point once more.

### Why a configured destination, and a link instead of a child

The audited epic often belongs to a project whose readers have no use for a list of changes to larch's skills, and an audit that guessed where to file could publish it to the wrong ones. So the person names the place once, in `[larch-epics]`, and with no key set nothing is filed.

The epic gets a comment that links the item. A child issue would change the epic itself: `/implement-epic` reads a child with no step as a plan fault, so filing the audit could stop the run it audited.

### Why intents and markers

A forge call can succeed and its reply be lost. Sent again blindly, it would file twice; never sent again, it might not have filed at all. The intent, written before the call, says what was being tried, and the hidden marker in the text says whether it arrived. So the same command can be run again until it finishes.

### Why the audit's own spend is recorded in no epic

The audit runs outside `/implement-epic`, often after the epic closed. Its cost in the epic's costs comments would raise the very figures it computes, and the next audit of the epic would count this one as part of the run. The panel's usage stays in the run directory, in `<run>/panel/<reviewer>/usage.tsv`.
