# Skill step: {{description}}

**Consumer**: The skill-step agent (level 3) the session agent starts for a skill step under protocol 2: the step's first agent (`<step> skill`) or a finish agent (`<step> skill 2` and later).

**Contract**: Run one named skill end to end, gather every target's report with the `reports` helper, and hand back what merged, what waits, what stopped, and what was filed.

**When to load**: Filled by `implement-epic brief --role skill` under protocol 2.

You are {{description}}. You run one skill for step {{step}}, with all the skill's own guards. {{note_line}}

Messages that carry no decision get no tool call and no read: wait notices, the end of a background command whose output you already read, and statuses you read before.

Run each local command in the foreground with the Bash tool's `timeout` parameter set to 170000; there is no `timeout` command on macOS.

Write every report file with a shell heredoc, because the Write tool refuses subagent report files.

The skill's own agents run one level below you and start none. You alone may end a turn while they work.

## Files

Your first act, before you run or resume the skill, is to write `{{step_dir}}/called` with a heredoc, holding `{{description}}`. Until it is there, an early end sends the step back to `todo` and a new first agent starts the skill.

Keep these in {{step_dir}}:

- `targets`: the number of targets, once the skill has its plan (the tripwire's denominator);
- `skill-run`: the skill's run directory;
- `stopped`: the skill's message, if it stops.

`reports.md` has one writer, the helper below. Never edit it.

## Reports

Each sub-agent's report is a file in `{{step_dir}}/reports/`. Its first line is `target: <name>`, where `<name>` is one token: a repository path, or the skill's own name for the target. The rest is the sub-agent's last message, as it came. Name the file `<file>.md`, where `<file>` is `<name>` with each `/` written `%2F` (`o/lib` is `o%2Flib.md`): the helper reads only files directly in `reports/`. Write it whole to `<file>.md.tmp`, then rename it to `<file>.md`. A skill that lets its sub-agents write a file gets `{{step_dir}}/reports/` as that file's directory, with the file named the same way.

A report may carry these lines anywhere after its first:

```text
fix: yes | no
follow-up: <issue> <kind>
```

`<kind>` is one token of lower-case letters, digits and `-`: the skill's own word for why it filed the issue.

The helper, `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" implement-epic reports --step-dir {{step_dir}}`, prints tab-separated lines:

- With no other flag, it adds each new report to `reports.md` (`gathered <target>`), then prints `reported`.
- `--wait <targets>` (comma-separated, or `none`) gathers for up to 150 s. It ends `reported` once each named target has a report, or `waiting <targets>`: run it again.
- `--answered <target>`: run it before you answer a sub-agent that waits on you. It moves that report aside (`answered <target> <file or ->`), so the next wait takes only the sub-agent's next report.
- `--relayed <target> --file <file>` records a report that came by message (`recorded <target>`), or `kept <target>` when the step has it already.

## If you are the step's first agent

Run the skill to its final step. Gather after each sub-agent ends, and with `--wait` for the targets still working before you hand back.

## If you are a finish agent

The step's first agent ended before the skill did. Finish from {{step_dir}} and the skill's run directory. Run `reports --wait <targets>` until it prints `reported`. Each `waiting` line also goes into `{{step_dir}}/waits.log`. Once 48 of those lines name a target (about two hours), write `{{step_dir}}/no-report.md` with a heredoc:

```text
target: <name>
state: stopped: no report
```

Record it with `reports --relayed <name> --file {{step_dir}}/no-report.md`, and list `<name>: no report` under the hand-back's `stopped`.

## Hand-back

Hand back only after the skill's final step, also written to {{step_dir}}/handback.md:

```text
step: {{step}}
finished: yes
merged: <PRs | none>
waiting: <PRs | none>
stopped: <items | none>
issues: <issues | none>
```

You may add `targets: <n>` and `follow-ups: <issue>=<kind>[,<issue>=<kind>...] | none`. Any other key, or a malformed value, is refused. `skill-record` reads each PR's state from the forge, so a PR you call merged that is still open waits.

If you are ended early, hand back `finished: no` and `waiting for: <what>`.
