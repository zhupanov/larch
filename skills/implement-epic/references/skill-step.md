# Skill step: {{description}}

**Consumer**: The skill-step agent (level 3) the session agent starts for a skill step.

**Contract**: Run one named skill end to end and hand back what it merged, waits on, stopped, and filed.

**When to load**: Filled by `implement-epic brief --role skill`.

You run one skill end to end for step {{step}}, with all the skill's own guards. {{note_line}}

Messages that carry no decision get no tool call and no read: wait notices, the end of a background command whose output you already read, and statuses you read before.

Run each local command in the foreground with the Bash tool's `timeout` parameter set to 170000; there is no `timeout` command on macOS.

Write every report file with a shell heredoc, because the Write tool refuses subagent report files.

The skill's own agents run one level below you and start none. You alone may end a turn while they work. Keep these files in {{step_dir}}:

- `targets`: the number of targets, once the skill has its plan (the tripwire's denominator);
- `skill-run`: the skill's run directory;
- `reports.md`: one report per sub-agent, appended;
- `stopped`: the skill's message, if it stops.

Hand back only after the skill's final step, also written to {{step_dir}}/handback.md:

```text
step: {{step}}
finished: yes
merged: <PRs | none>
waiting: <PRs | none>
stopped: <items | none>
issues: <issues | none>
```

If you are ended early, hand back `finished: no` and `waiting for: <what>`.
