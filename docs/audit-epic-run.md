# `/audit-epic-run`

`/audit-epic-run <epic> [--dry-run]` audits an epic's `/implement-epic` runs and proposes changes to the skills. It is being built step by step in epic #9213. Today it has its frame: the skill, the first command, and the run directory every later command works in. [`/audit-implement-epic`](skills.md#audit-implement-epic) stays the audit to use until the last step replaces it.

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

## Settings

A setting is an environment variable named `LARCH_AUDIT_EPIC_RUN_<NAME>`. Unset or blank keeps the default. A malformed value is refused with the variable's name.

| Setting | Default | What it sets |
|---|---|---|
| none yet | | |
