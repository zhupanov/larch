# The proposal's template

**Consumer**: `/audit-epic-run`, when it writes `<run>/proposal.md` from `figures.md` and the skills' text.

**Contract**: Copy the fenced text below, fill it in, and keep its headings, their order and each change's six bullets. `larch audit-epic-run check` refuses anything else.

**When to load**: After `figures` printed the figures, before writing the proposal.

## How to fill it in

- `<epic>` is the epic as `run.tsv` names it.
- Under a heading with nothing to say, write the line `None.`.
- Number the changes 1, 2, … with the dearest saving first. With no change to propose, write `None.` under *Proposed changes*.
- *The skill's text* names a path under one of these, and quotes the passage:
  - `skills/implement-epic/`, `crates/larch-core/src/implement_epic/`, `crates/larch-cli/src/implement_epic_commands` and its `.rs` file, `docs/implement-epic.md`;
  - `skills/audit-epic-run/`, `crates/larch-core/src/audit_epic_run/`, `crates/larch-cli/src/audit_epic_run_commands.rs`, `docs/audit-epic-run.md`. A figure you needed and didn't have is itself a change to propose.
- A source is one of:
  - an evidence id in backticks, from `evidence.tsv` or a round file that `rounds` copied: `` `costs:20260102T030405Z-9f3a` ``;
  - a quoted figure, `` `<value>` (<table>; <row>; <column>) ``, copied from its line of `figures.tsv`: `` `35.50` (Session against session; Total, dollars; 20260102T030405Z-9f3a) ``. A figure that a sentence gives has the row `summary`.
- Quote every figure in that form, wherever it stands. *What it would have saved* needs at least one. The sums are not checked by the command: the panel reads them.
- *Scope* is `single session` when the sources rest on one session between them, and `trend` when they rest on two or more. A quoted figure rests on the sessions of its one cell, not of its row or table.
- Answer each row of the *Anomalies* figures table once. `fixed already` is only for one whose issue is closed. When no session recorded an anomalies comment, write the sentence `The drivers' anomalies are unknown.` under *The anomalies*.
- Text in a code fence or an HTML comment is not checked.

## The template

```text
# What the runs of `<epic>` say to change in the skills

## What the runs show

<what the figures say, each figure quoted>

## Proposed changes

### 1. <the change, in a line>

- **The skill's text**: <the file and the passage it changes, quoted>
- **The figures it rests on**: <sources, comma-separated>
- **What it would have saved**: <dollars and share, worked out as `<value>` (<table>; <row>; <column>) × … = …>
- **What it would cost in quality**: <the reviews, findings or checks it would have weakened, and what they caught>
- **How to tell, in the next run**: <the figure that shows it worked, and the one that shows it cost quality>
- **Scope**: <single session or trend>

## The anomalies

- `<session>` `A<n>`: fixed already: <why>
- `<session>` `A<n>`: proposed here (<n>.): <why>
- `<session>` `A<n>`: left: <why>

## What the audit couldn't see

<what the records or the transcripts lack, and which figures are unknown for it>

## What the figures can't tell

<what a reader might take from the figures and shouldn't>

## What not to change

<what costs much and earns it, and what an earlier audit's decision turned down>

## For the next run

<what to record or to compare next time>
```
