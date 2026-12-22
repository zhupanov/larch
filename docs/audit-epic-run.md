# `/audit-epic-run`

`/audit-epic-run <epic> [--dry-run]` audits an epic's `/implement-epic` runs and proposes changes to the skills. It is being built step by step in epic #9213. Today it has the skill, the `start` and `decisions` commands, and the run directory every command works in. [`/audit-implement-epic`](skills.md#audit-implement-epic) stays the audit to use until the last step replaces it.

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

A setting is an environment variable named `LARCH_AUDIT_EPIC_RUN_<NAME>`. Unset or blank keeps the default. A malformed value is refused with the variable's name.

| Setting | Default | What it sets |
|---|---|---|
| `LARCH_AUDIT_EPIC_RUN_DECISION_PAGES` | 4 | how many pages of 50 audit items `decisions` reads at most; a whole number above 0 |
