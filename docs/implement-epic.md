# /implement-epic

`/implement-epic <epic> [<continuation file>]` drives one epic's plan of steps to done across a chain of fresh sessions. The epic is an `[EPIC]` GitHub issue (a legacy `[UMBRELLA]` one is also accepted) or a GitLab group epic; its children may sit in several repositories. The full behavior is specified in issue #9096; this page is the skill's interface: its configuration, the blocks it writes, and the commands behind it.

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
| `LAND_LOCKS` | `$TMPDIR/implement-epic-locks.<uid>` | machine-wide landing locks (`/tmp` when `TMPDIR` is unset) |
| `SKILL_BUGS_REPO` | unset (log only) | where the skill's own bugs are filed |

Fixed limits: owner deadline at least 10 minutes, 30 with a CI wait; local command timeout 170 s through the Bash `timeout` parameter; CI wait 30 s poll, 7200 s limit, 2 infrastructure retries per job, 60 s no-CI probe; a slow job is more than 2 times and 120 s over the base branch's same-named job; landing 5 tries, lock poll 10 s, lock note every 300 s; post-merge wait 3600 s; continuation at most 60 lines; a comment continues past 65,000 characters.

Foreground waits use larch's `bgjob start` and `bgjob wait --max-wait-s 150` with the step directory as the job's tmpdir, so the job's files count as the owner's progress.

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
| `timeline` | comment per session | the session's step logs |
| `anomalies` | comment per session | the session's `anomalies.md` |
| `costs` | comment per session | the loop driver's row (key `<session key>`), the session's agent rows (key `<session key>.<n>`), driver lines, the session agent's `context <tokens> <ok\|over>` line, and the price lines (`spend`, `finished`, `started`, `skills`, `tripwire`) when the checkpoint priced the tripwire |

Each per-session comment starts with `<!-- implement-epic:<name>:<session key> -->`, holds its text in a fence longer than any backtick run inside it, is edited in place at each checkpoint, and continues in `<!-- implement-epic:<name>:<session key>:2 -->` and so on. Round files on PRs are trusted from any account with write access, so a run can change operator or token (section 4.5). The per-session epic comments are matched by marker among comments by accounts with write access on GitHub; on GitLab, where larch reads no group membership, only the run account's epic notes count. Both rules fail closed. The first checkpoint replaces the plan's own first table whose first column is `Step`.

### Tables

`state.tsv` columns: `step kind issue blocked_by merge_after state mr head review rounds blocking other capped red_after note`, tab-separated with a header and `-` for empty. Kinds are `issue`, `skill`, `person`, `chore`, `reformat`; states `todo`, `doing`, `review`, `agreed`, `merged`, `done`, `dropped`. Every change is validated (every blocker a step, no cycle over `blocked_by` and `merge_after`) and a refused change leaves the table as it was. `waiting.tsv` is `kind ref holds since why` with kinds `approval`, `decision`, `person`, `question` (`q1`, `q2`, ...). `found.tsv` is `issue step bug_of`; `moved.tsv` is `issue to`.

### Round files on a PR

A final findings or answers file is posted on the step's first PR as a comment whose first line is `<!-- implement-epic:<step>:<file> -->`, then one line saying what it is, then the file in a fence. `round-fetch` restores only comments by accounts with write access (GitHub author association `OWNER`, `MEMBER`, or `COLLABORATOR`; GitLab Developer or above), the latest of each name, and never overwrites a file.

### Reformat and chore blocks

A reformat step's issue holds one fenced `reformat` block of plain-word commands whose first word is an allowed formatter or runner (`make` with no variables, `npx`/`uvx`/`uv run`/`npm exec` of a known formatter, `npm run`, `pre-commit run`, `cargo fmt`, or a known formatter). A chore issue carries `<!-- implement-epic:chore -->` and one fenced `chore` block of `close-pr`, `delete-branch`, and `close-issue` lines. Both blocks are trusted only when the issue's author and last editor have write access; otherwise the step becomes a question row.

## Forge calls for protocol 2's landing

These calls and rules exist for protocol 2's landing (#9138), which wires them in. Under protocol 1 nothing here changes what a command takes, prints, or decides: every existing merge sends `squash: None`, a failed GitLab rebase is still a conflict, and nothing is rechecked.

- **Squash policy.** Repository settings carry `squash`: `always`, `default_on`, `default_off`, or `never`. On GitLab it is the project's `squash_option`. On GitHub it is `never` without squash merging, `always` when squash is the only method, and otherwise `default_off`, since GitHub squashes only when the merge's method is squash. A GitLab MR carries its own `squash` and, where the version gives it, `squash_on_merge`.
- **Kept commits.** On GitLab a step that keeps its commits keeps the project's own merge method, and every bring-up of its base merges the target in. A project whose policy is `always` is refused once per project. An MR whose own squash is on is set off once and read again; one GitLab would still squash is refused. The merge is sent with `squash=false`, because GitLab applies the parameter only when it is true. A merge that comes back with a squash commit prints its `merged` line, then fails. On GitHub only the merge-commit method keeps commits, as before.
- **Typed GitLab rebase.** A head that already contains the target's tip is `current`, and nothing is sent. Otherwise larch asks for the rebase and reads the MR every poll (10 s, up to 300 s under protocol 2). A new head is `rebased`; a new merge error is `failed`; at the limit, an error still there is `failed` and anything else is `timeout`. A failed rebase is no conflict: GitLab replays commits one by one and stops on a branch that once merged its target in, so the landing merges the target in instead. GitHub has no such rebase and keeps `update-branch`.
- **Merging the target in.** On either forge, the PR's branch is cloned from its source project (the fork, for a fork PR) at the reviewed head, or at the head the landing left. The target branch is fetched from the target project and merged with `git merge --no-ff`, then pushed without force. A default branch is never pushed to, and a conflict lists its paths. The landing then waits up to 300 s for the PR to show the new head and prints `merged-in <pr> <head>`. A merge keeps every commit, where a rebase replays them as new ones.
- **Review kinds.** A review the forge still wants is `approval`, `thread`, `changes`, or `other`; only an approval can ever be lifted. The printed reason is the same as before. GitLab maps `not_approved`, `discussions_not_resolved`, and `requested_changes`, and every other blocking status is `other`. GitHub maps `REVIEW_REQUIRED` (a `thread` while a review thread is unresolved) and `CHANGES_REQUESTED`.
- **Settling a status.** On GitLab, while the status is still being worked out, or is `not_approved` while the approvals say none is left, the MR is read again every 10 s up to 300 s, with a recheck each poll while none is left. Still `not_approved` at the end is an approval owed. Without the paid approvals endpoint, the status alone decides. An MR just marked ready is polled within the same wait and refused if still not ready.

## Decisions on the open questions

- **Infrastructure failures on GitHub Actions** (question 3): a failed job is infrastructure only when its messages say the runner received a shutdown signal, lost communication with the server, hit a hosted-runner error, or was not acquired; or it failed in `Set up job`; or it failed in a checkout step before any other step of its own ran. A `timed_out` job is a real failure. A head with workflow files but no run is `none` under the same rule as any other: after 60 s with no check run and no status, when the base requires no status check.
- **Commands from issue text** (question 4): reformat and chore blocks stay behind the write-access guard above.
- **A companion audit skill** (question 5): built as [`/audit-implement-epic`](skills.md#audit-implement-epic) (#9128). It reads every session's `timeline`, `anomalies`, and `costs` comments under the same trust rule, reports each session and the patterns across sessions, and proposes changes to this skill.

## Commands

`larch implement-epic <verb> --help` documents each verb. Run: `start-run`, `draft`, `split`, `step`, `set`, `add`, `next`. Owners and workers: `brief`, `log`, `deadline`, `record`, `check-worker`, `round`, `round-post`, `round-fetch`. CI and landing: `ci-wait`, `land`, `land-record`, `post-merge`. Script steps: `reformat-do`, `reformat-check`, `reformat-record`, `chore`, `skill-record`. Watching and cost: `watch`, `context`, `price`. Findings: `found`, `move`, `anomaly`. Epic: `checkpoint`, `sync`, `waiting-add`, `waiting-check`, `waiting-settle`, `continuation`, `finish`. Loop: `loop-start`, `loop-end`, `loop-answer`.

Exit codes: 0 success; 1 refused (the reason on stderr); 3 the tripwire tripped; 4 the session cannot be priced; 5 an owner is late.

## Auditing a run

[`/audit-implement-epic <epic>`](skills.md#audit-implement-epic) audits every session this skill recorded on an epic and proposes changes to this skill, its briefs, or its Rust rules. Its commands are `larch audit-implement-epic collect`, `rounds`, and `check`; it changes nothing on the forge.
