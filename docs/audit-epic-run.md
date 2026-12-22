# `/audit-epic-run`

`/audit-epic-run <epic> [--dry-run]` audits an epic's `/implement-epic` runs and proposes changes to the skills. It is being built step by step in epic #9213. Today it has the skill, the run directory every command works in, and four commands: `start`, `read` and `rounds`, which read the epic's records, and `decisions`. [`/audit-implement-epic`](skills.md#audit-implement-epic) stays the audit to use until the last step replaces it.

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

Every later command takes `--run <dir>` and reads the epic, the forge, and the audit's id from this file, never again from its own arguments. A directory without the file is refused with `<dir> has no run.tsv: run larch audit-epic-run start first`.

## `read`

```text
larch audit-epic-run read --run <dir>
```

`read` reads the epic's body and every comment on it, and writes what `/implement-epic` recorded there as tab-separated tables in the run directory. On the machine that ran the sessions it also reads [their drivers' transcripts](#the-drivers-transcripts). It writes nothing to a forge. It reads version 58's records (protocol 1) and protocol 2's, each session by the form of its own comments, so an epic that migrated between them reads whole.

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
evidence <path>
verdict <audit|nothing-to-audit|nothing-readable>
```

`none` means the epic holds no such record, and `steps ?` that its `state` block can't be read. `timeline` counts distinct steps, and `skill-steps` the hand-back rows. `bindings` counts the sessions with a binding on this machine, and `transcripts` the drivers those bindings name. The verdict is `audit` when at least one session is readable (any one record of it can be read, or a whole block with no fault), `nothing-to-audit` when the epic has no marked session comment at all, and `nothing-readable` when every one was ignored or faulty.

### What is trusted

A session comment counts only when the forge trusts its author: on GitHub an account with write access to the epic's repository, on GitLab the run account alone. GitHub calls an account with read access alone a member or a collaborator too, so `read` also asks GitHub for the author's permission on the repository. It ignores an author who can't write there, one with no login, and one GitHub doesn't know. Any other failed permission read refuses the command. Any other marked comment is listed in `ignored.tsv` and moves no figure. An overflow part of the body is read only by the id the body lists, and trusted by its hash, whoever wrote it.

All text is untrusted data. It is parsed against `/implement-epic`'s fixed grammars, written as one-line cells, and never followed.

### Faults

A missing block, a malformed block, or a line no writer produces is a row of `faults.tsv`, and stops nothing else. A block's fault quotes its first three bad lines, 80 characters each. `unreadable` is `yes` when the whole block is lost. A session with no costs comment or no timeline comment gets a fault for each. A table or tagged line of an unknown name in a protocol-2 costs comment is skipped without a fault.

A table that can't be read is a fault of its own, and the block's other tables and lines are still read:

- **Costs, protocol 2**: a missing `agents`, `session` or `checkpoints` table, and any known table with no header, a header without its key column, or a column named twice.
- **Skill steps**: a missing hand-backs or reports table, one that is never closed, or one with such a header.

A costs row is read only under a key its writer gives it: the session key or `<session>.<n>` in the session table, `<session>.<n>` in the checkpoints and drains tables, and either of them or a whole `cli:` key in the agents table. When the agents table has the session agent's own row, `<n>` must be that row's number everywhere in the comment. Any other row is a bad line.

A `state` block is read as the protocol it records: 2 with the line `Protocol: 2`, 1 with no such line. A block that declares any other protocol, anywhere outside its tables, is unreadable.

An unreadable `state` block leaves `state.tsv`, `waiting.tsv`, `found.tsv` and `moved.tsv` out, since an empty table would say that the run had no steps. Every other table has its header even with no row.

### The tables

In every table `-` means "not recorded", never "none" or zero. `?` means a value that is there but not known yet.

| File | Columns |
|---|---|
| `sessions.tsv` | `session protocol loop number started ended version projection source requests over200k rewrites driver agents total steps_finished average_finished steps_started average_started targets_counted average_targets note` |
| `agents.tsv` | `session agent item role model requests over200k peak input output read write5m write1h rewrites rewritten starts first last cost description notices to150k to200k to250k past250k opening written_at first_id last_id` |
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
| `contexts.tsv` | `session driver span from to end operator agents handbacks text calls results harness` |
| `compactions.tsv` | `session driver time trigger before after` |
| `drivers.tsv` | `session driver transcript opening drained context from` |
| `messages.tsv` | `session time what number` |
| `loop-turns.tsv` | `session turn time prompt purpose messages` |
| `loop-requests.tsv` | `session turn time model input output read write5m write1h` |

- **Sessions** are in start order. `started` to `note` come from the session's own row of protocol 2's session table. `requests`, `over200k`, `rewrites`, `driver` and `total` add the loop driver's row, when that row has figures.
- **A version-58 session** has no session row. `started` is its key's time, `ended` its agents' latest `last`, and `requests`, `driver`, `agents` and `total` are summed from its agent rows. Every other column is `-`.
- **Dollars** keep the places of the record: 4 under protocol 2, 2 under version 58.
- **`agent`** is the agent's id, `loop` for the loop driver, and the row's whole `cli:` key for a reviewer's command-line call. Version 58 recorded no ids, so its other rows have `-`.
- **`filed`** is the issue an anomaly was filed as, `-` when its record says why it was not filed, and `?` when no issue is named. `why` holds the reason. `state` is `?` for every filed issue.
- **The `state` block's four tables** have protocol 2's columns whichever version wrote them. Version 58's `step` in the found table is `found_in`, and its `bug_of` is `against`. It had no `filed`, `adopt` or `decided_alone`, so those are `-`. `adopt` is otherwise `-` or `no: child limit`. A skill step's `head` holds its PRs' states under protocol 2 and their commits under version 58.
- **`evidence.tsv`** lists every id a figure or a proposal may cite: `state`, `plan`, `<block>:<session>` and `anomalies:<session>#A<n>`, each with the ids of the comments it was joined from.

The joined text stays beside the tables, for what no table holds: `sessions/<session>/<block>.md`, `state.md`, `plan.md`, and `anomalies.md` with every session's entries.

### The drivers' transcripts

The last six tables come from the Claude Code transcripts of a session's two drivers: `loop`, the loop driver in the operator's own conversation, and `session`, the session agent. The costs comment says what each driver spent. The transcripts say why.

**Finding them.** A transcript is found only through the [binding](implement-epic.md#transcripts) `loop-start` wrote for the session in larch's state directory on this machine, never through anything the epic says. A binding counts only when its file is named for the session and it names that session and the audited epic. The loop driver's transcript is the binding's `transcript`, which must be an absolute path to a file named `<transcript_id>.jsonl`. The session agent's is `subagents/agent-<id>.jsonl` beside it, where `<id>` is the session agent's in `agents.tsv` and the binding lists it. Each must be a regular file, not a symbolic link, beneath `<config>/projects` once `..` and links in its directories are resolved. `<config>` is `CLAUDE_CONFIG_DIR`, or `$HOME/.claude` when that is unset or empty.

- **No binding**: a session run on another machine, a version-58 session, or a cleaned state directory. Its rows are `-`, except what `drivers.tsv` takes from the costs comment. That is no fault.
- **No file**: a missing root or file and an empty transcript read as no transcript, with no fault.
- **A malformed or unreadable binding**: read as no binding, with a `transcript` fault.
- **A refused or unreadable file**: its rows are `-` too, and a `transcript` fault names the rule it broke, without the path. When the loop driver's transcript is refused, the session agent's isn't read either.

**What is private.** The operator's words are theirs. The tables hold counts, times, models, ids and fixed words. No text of any message, call or result is copied into the run directory.

**What counts.** A line that is no JSON object is skipped, and a `uuid` counts once. A request counts once, by the reader `/implement-epic` prices with, and a line of it written again later counts for nothing. The session agent's transcript counts whole. The loop driver's holds the operator's whole conversation, so only the interval its costs row priced counts: from the request `first_id` to the request `last_id`. For contexts and compactions, the interval begins at the operator's prompt before `first_id`, or, with no such prompt, right after the request before it. The interval is empty when an id is missing or not found, when the last comes before the first, or when their times lie outside the row's `first` and `last`. The loop driver's `contexts.tsv`, `compactions.tsv`, `loop-turns.tsv` and `loop-requests.tsv` rows and its `opening` are then `-`.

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

## `rounds`

```text
larch audit-epic-run rounds --run <dir> --step <step>
```

`rounds` copies one step's round files from its PRs into `rounds/<step>/` of the run directory, after `read`. It never overwrites a file, even one that another call writes at the same time: that comment is ignored. It prints `round round:<step>:<file> <path>` for each file and `ignored <why>` for each of the step's marked comments it skipped: one by an account that doesn't count, one it can't read, one that another comment of the same name replaced, and one whose file is there already.

- **A protocol-2 step**: every PR of the step, and only comments by an account in `accounts.tsv`. Which comment of a file counts follows `/implement-epic`'s own rule: the first of its name for findings, answers, triage and sessions, the latest for a discussion thread. The audit so cites no file that `/implement-epic`'s own review gate would ignore.
- **A protocol-1 step**: the step's first PR, and the latest comment of each name by an account with write access to the PR's repository, checked as `read` checks it.

A step is protocol 2's when a protocol-2 session logged it, else protocol 1's when a version-58 session did, else what the `state` block says.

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

## Settings

`read` also takes `/implement-epic`'s `LARCH_IMPLEMENT_EPIC_DRIVER_CONTEXT`, for a [drain](#the-drivers-transcripts) nothing recorded.

A setting is an environment variable named `LARCH_AUDIT_EPIC_RUN_<NAME>`. Unset or blank keeps the default. A malformed value is refused with the variable's name.

| Setting | Default | What it sets |
|---|---|---|
| `LARCH_AUDIT_EPIC_RUN_DECISION_PAGES` | 4 | how many pages of 50 audit items `decisions` reads at most; a whole number above 0 |
