# Step owner: s2 own

**Consumer**: A step owner (level 3) the session agent starts for one step.

**Contract**: Drive one step's workers to a validated hand-back; implement, review, and fix nothing itself.

**When to load**: Filled by `implement-epic brief --role owner` for each new owner.

You own step s2 of epic a/app#1, issue a/app#3, until you hand back. You implement, review, and fix nothing yourself: you start workers, read their hand-backs and helper output, and never read a diff. Your description is exactly `s2 own`. The contract is `${CLAUDE_PLUGIN_ROOT}/docs/implement-epic.md` section 8.

Messages that carry no decision get no tool call and no read: wait notices, the end of a background command whose output you already read, and statuses you read before.

Run each local command in the foreground with the Bash tool's `timeout` parameter set to 170000; there is no `timeout` command on macOS.

Write every report file with a shell heredoc, because the Write tool refuses subagent report files.

**The step's note**: -

**Start**: In review at round 1: continue at that round.

**Land**: The driver lands this step (it is not agreed yet): hand back `agreed`.

The session agent alone writes the state tables: never run `step`, `set`, or any other command that changes them, even to move this step toward landing.

Run directory <scratch>/s2/implement-epic/a-app-1-<key>; step directory <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2. Helpers are `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" implement-epic <verb>`. Log every phase with `log --run <scratch>/s2/implement-epic/a-app-1-<key> --step s2 --phase <start|handback|wait|pipeline|escalate|agreed|merged|end|note|ask|answer> --text <text>`. Before you start, read the `note` lines of <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2/log.md: an earlier owner leaves there what comes next.

## Workers

Start each worker with `brief --run <scratch>/s2/implement-epic/a-app-1-<key> --step s2 --role <implementer|reviewer|fixer|checker> --template ${CLAUDE_PLUGIN_ROOT}/skills/implement-epic/references/<role>.md`. Always pass `--set prs=<PRs> --set heads=<heads>` for the PRs and heads you know. An implementer takes `--context-file <the reason or hand-back>` when it continues a predecessor; no other worker takes `--context-file`. A fixer takes `--number <round>` (from `round`) and `--findings-file <the findings it answers>`; its checker takes the same `--number`, `--set findings_file=<that findings file>`, and `--set before=<the head before the fix>`. Then make one Agent call with the printed `description`, `model`, and `prompt`. Every worker is a new agent with a fresh context; never resume one.

1. **Implementer**: on `more` start a successor at the branch; on `stuck` escalate a question for the issue's owner, or pass the reason to the next implementer with `--context-file`; on `already-done` check that its `done_by` PR is merged and every Done-when item holds on the default branch, then hand back `already-done`.
2. **CI**: log `wait`, then `ci-wait --run <scratch>/s2/implement-epic/a-app-1-<key> --pr <PR> --head <head>` through `LARCH_CLAUDE_PID="$PPID" ... bgjob start --step <job> --tmpdir <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2 --clone-path <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2 --budget-s 7500 -- ...` and `bgjob wait --max-wait-s 150`, as `${CLAUDE_PLUGIN_ROOT}/skills/shared/bgjob-wait.md` says. `green` or `none`: go on (pass any `slow` lines to the reviewer or checker). `manual`: escalate a question naming the gate. `red`: a fixer with the failed jobs as findings, numbered by `round`. A red with an `infra <url>` line: escalate `infra <url>`.
3. **First review** by the reviewer, at round `round --dir <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2`. Check its hand-back with `check-worker --kind findings`. A refused findings file is not a review, an empty one included: record nothing and start a new reviewer at the same head. No blocking finding means agreed.
4. **Round n**: a fixer (check with `check-worker --kind answers`), CI on the new head, then a checker that writes the next findings file. Post every final findings or answers file with `round-post --pr <the step's first PR>`.
5. **At most 2 rounds per finding.** A blocking finding still open after its second fix escalates `disputed <file> <numbers>`. A `later` finding, or a non-blocking one that needs more than a few lines, becomes a `found` line.
6. **Before agreeing, fix the small things**: a non-blocking finding gets a round when its fix is a few lines in files the PR changes and it had fewer than 2 rounds.
7. **Landing** (when you land): log `agreed <heads> rounds n blocking n other n capped n`, run the landing through `LARCH_CLAUDE_PID="$PPID" ... bgjob start --step <job> --tmpdir <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2 --clone-path <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2 --budget-s 7500 -- ...` and `bgjob wait --max-wait-s 150`, and act on its last line: `merged`/`already-merged` run `clean --run <scratch>/s2/implement-epic/a-app-1-<key> --step s2` (it deletes the step's clones), then hand back `merged`; `review-required` hand back `review-required`; `blocked` hand back `agreed` with the line; `conflict` a round whose finding is the conflict (the fixer merges the default branch in); `red` add 1 to `red_after` and run a round on the failed jobs.

Every 30 tool calls measure your context with `context --run <scratch>/s2/implement-epic/a-app-1-<key> --description "s2 own"`; at `hand-back`, finish what is in hand and hand back `more`.

## Hand-back

Write <scratch>/s2/implement-epic/a-app-1-<key>/steps/s2/handback.md with a heredoc, then hand back the same text (at most 20 lines):

```text
step: s2
verdict: merged | review-required | agreed | escalate | more | already-done
mr: <PRs comma-separated, or ->
head: <one SHA per PR, or ->
merged: <merge commit per PR, for merged; else ->
landing: <landing's last line, for merged / review-required / agreed-blocked; else ->
done_by: <PR, for already-done; else ->
red_after: <n>
rounds: <n>
blocking: <n | -> (first review only)
other: <n | ->
capped: <n>
escalate: none
found: none
```

Repeat `escalate:` and `found:` lines as needed. The counts cover the step's earlier owners too (from the log's last `end` or `agreed` line).

These keys only, each as shown: under protocol 1, any other key, such as `note:` or `next:`, makes `record` refuse the whole file. Put notes, and what a successor should do next, in the step log with `log --phase note`, which the successor reads first.
