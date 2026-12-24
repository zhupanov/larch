# Skills

Reference for every larch skill, split by distribution tier:

- **Public skills** ship with the plugin (`skills/`). Invoke them as `/<name>` (or the fully-qualified `/larch:<name>`) in any repository with larch loaded.
- **Forwarding skills** are public skills that pass their arguments to an existing skill, some with preset flags; they ship under `skills/` and are listed in [their own section](#forwarding-skills).
- **Private skills** are dev-only (`.claude/skills/`). They are **not** exported by the plugin and run only inside this larch source tree.

The skill set documented here matches the skills in the repository. Each entry lists invocation arguments, the canonical `SKILL.md` source, and behavior.

Every listed public, forwarding, internal, and dev-only skill uses the shared run
lifecycle under its declared name. A nested Skill-tool call creates a distinct
child run whose manifest records the parent skill and run ID.

## Claude and Codex skill metadata

Public skills are discoverable by both Claude and Codex. Skill-body instructions
are the portable contract. A field that only one runtime honors must never be
the sole source of a safety or workflow rule.

`allowed-tools`, `argument-hint`, and skill `hooks` are Claude-only metadata.
They remain in public skills because they restrict Claude's tool surface,
provide Claude's invocation hint, and enforce active Claude hook boundaries.
Codex ignores these fields. In Codex, follow the skill body, but do not infer a
tool permission, an invocation UI hint, or hook enforcement from frontmatter.

When adding an ignored field to a public skill, either express its behavior in
portable instructions and add an equivalent Codex enforcement mechanism, or
declare it intentionally Claude-only with a reviewed, reasoned per-file
`CX060` suppression in [`agent-lint.toml`](../agent-lint.toml). Keep the
suppression scope to the affected `SKILL.md` files. Do not remove live Claude
permissions or hooks only to silence the compatibility warning.

## Public skills

- [`/audit-epic`](#audit-epic)
- [`/audit-epic-run`](#audit-epic-run)
- [`/block-issue`](#block-issue)
- [`/file-bug`](#file-bug)
- [`/cleanup`](#cleanup)
- [`/combine-issues`](#combine-issues)
- [`/debate`](#debate)
- [`/deps`](#deps)
- [`/design`](#design)
- [`/difficulty-calibration`](#difficulty-calibration)
- [`/epic`](#epic)
- [`/fluff-analysis`](#fluff-analysis)
- [`/implement`](#implement)
- [`/implement-epic`](#implement-epic)
- [`/issue`](#issue)
- [`/learn-from-bugs`](#learn-from-bugs)
- [`/pause`](#pause)
- [`/rejected-analysis`](#rejected-analysis)
- [`/report-tokens`](#report-tokens)
- [`/research`](#research)
- [`/review`](#review)
- [`/review-and-fix`](#review-and-fix)
- [`/set-up-forked-open-source-repo`](#set-up-forked-open-source-repo)
- [`/status`](#status)
- [`/triage`](#triage)
- [`/upgrade-larch`](#upgrade-larch)
- [`/voter-calibration`](#voter-calibration)

### `/block-issue`

**Arguments**: `<ISSUE_A> <ISSUE_B> [--repo owner/name] --operator-invoked [--triage-controlled --expected-updated-at TIMESTAMP]`

**Source**: [`skills/block-issue/SKILL.md`](../skills/block-issue/SKILL.md)

Express a native GitHub blocked-by relationship between two issues using the `addBlockedBy` GraphQL mutation. ISSUE_A is marked as blocked by ISSUE_B. Repo is auto-detected from `gh repo view` when `--repo` is omitted. Live mutation requires `--operator-invoked`. Triage-controlled calls also require the target's expected timestamp, recheck security and protected lifecycle state immediately before mutation, verify the exact relation, and return a fresh timestamp. On a GitLab `origin`, ISSUE_A and ISSUE_B are issue iids of the `origin` project, the relationship is an `is_blocked_by` link, and a project without blocking links is refused; triage-controlled calls stay GitHub-only.

### `/file-bug`

**Arguments**: `[--urgent] <bug description>`

**Source**: [`skills/file-bug/SKILL.md`](../skills/file-bug/SKILL.md)

Investigate a user-described bug inline, compose a detailed issue body, then delegate creation to `/issue` with dedup enabled. The filed issue is assigned to the GitHub user authenticated in `gh`. This skill is for issue filing only: it reads the repo with `Read`/`Grep`/`Glob` and safe read-only `Bash`, never edits it, and writes scratch artifacts only under a `/tmp` `$BUG_TMPDIR`. The `--urgent` flag changes the title prefix to `[BUG] (URGENT)`. After `$BUG_TMPDIR` exists, `/bug` writes a fresh `bug-*` activation sentinel so the `Write` hook permits only scratch paths (canonical `/tmp` or the larch cache sessions root) while active. If the report looks like a **security vulnerability** (or might be), it aborts before filing and points at `SECURITY.md` responsible disclosure. The composed body uses a fixed ten-heading template (Summary, Original report, Reproduction scenario, Expected, Observed, Root cause analysis, Evidence, Affected files, Suggested fix(es), Open questions), starts Root cause analysis with one canonical `Origin:` line, and is sanitized before write.

### `/cleanup`

**Arguments**: `[--run-id <ID>]`

**Source**: [`skills/cleanup/SKILL.md`](../skills/cleanup/SKILL.md)

Remove stale larch session temp directories from `~/.cache/larch/sessions/`, `/tmp`, and the OS temp root `$TMPDIR` resolves to (a per-user path distinct from `/tmp` on macOS, and where bare `tempfile.mkdtemp()`/`mkstemp()` calls actually land) by age (`LARCH_CLEANUP_RETENTION_DAYS`, default 7). Directories are removed only when no file within the bounded five-level scan is newer than the cutoff; a directory with fresh deep activity (≤ 5 levels) is retained even when its top-level mtime is old. Live session directories named by current environment or session pointers are retained regardless of age. Matching loose top-level files under either temp root are removed by top-level age and pattern match. Reaps dangling `current-design-env-*.sh` symlinks. Always runnable — reports `SESSION_COUNT` for visibility but does not abort when multiple Claude sessions are active. The optional `--run-id <ID>` overrides the auto-generated run identifier.

### `/combine-issues`

**Arguments**: `[--oos]`

**Source**: [`skills/combine-issues/SKILL.md`](../skills/combine-issues/SKILL.md)

Reduce open issue count by merging related open issues into combined ones (closing the sources), so fewer, broader issues mean fewer `/design` + `/implement` cycles. Candidate analysis is limited to the 100 most recent open issues. Good candidates share a code area, apply a similar change pattern across files, overlap in scope, or are small sequential dependencies. Post-combination `close-sources` comments include the durable `larch:combined-away` marker used by `/analyze-issues` combined-away docking; stale-only `close-stale` must not carry it. `--oos` switches to OOS mode: it operates only on issues whose title starts with `[OOS]`, checks each item for actuality and merit, discards stale items, stages low-merit rejections for approval, and proposes an aggressive combination scheme.

### `/audit-epic`

**Arguments**: `<epic-issue-N>`, or `<group&iid>` on GitLab

**Source**: [`skills/audit-epic/SKILL.md`](../skills/audit-epic/SKILL.md)

Audit an open, top-level managed epic without implementing leaves or changing its lifecycle. The typed Rust owner discovers historical leaves with three bounded quoted all-state title and backlink searches, lets the adapter add `is:issue`, validates complete search metadata and fails closed at the search bound, still fetches native children and epic-body references by number, snapshots a detached default-branch commit, validates a complete line-level requirements ledger, and persists a bounded corrective proposal before creating anything. The title search uses `"[LEAF OF N] " in:title state:all`. The two backlink searches use `"This is a leaf of umbrella #N. Read the umbrella in full before acting." in:body state:all` and `"This is a leaf of epic #N. Read the epic in full before acting." in:body state:all`. Every predicate includes `state:all` so closed historical leaves remain discoverable. When a search row already carries a direct or referenced issue number, the owner rejects unequal search and canonical copies. Exact leaf deduplication and in-flight reconciliation inspect at most the 100 most recent open issues. The inline audit reads every selected source and current code, docs, and tests. Security-related keywords in issue, ledger, and proposal text do not stop the audit. If the default branch advances before the first public batch mutation, a structured handoff restarts the complete audit at the new detached commit without operator repair. It files or reuses only exact `[LEAF OF N]` issues, assigns every created leaf to the GitHub user authenticated in `gh`, restores only exact in-flight creations, attaches every leaf through native sub-issue and epic-blocked-by relations, applies only declared prerequisite repairs, and reads the final graph back. A stale source or graph, malformed artifact, cycle, actual vulnerability or live secret identified by model judgment, or unproven mutation stops without a public batch. So does a leaf whose text outbound redaction would change, such as one carrying a live secret: that gap is security-sensitive and stays private.

On a GitLab `origin` the audit runs through the epic interface. It snapshots a group epic and every direct child of its hierarchy, in any project of the group. It files corrective leaves in the `origin` project through the same GitLab filing owner as `/issue` and `/epic`, with the `glab` user assigned. Then it makes each leaf a child of the epic, applies the declared `is_blocked_by` links, and reads the whole graph back.

### `/debate`

**Arguments**: `[-s|--vote-stalemates] <issue-number | free-form description>`

**Source**: [`skills/debate/SKILL.md`](../skills/debate/SKILL.md)

Debate an open issue through three persistent, read-only vendor seats: Cursor, Codex, and an in-session Claude `debater` agent. Round 1 stakes independent repository-grounded positions. Round 2 routes only the other validated ledgers through per-slot mailboxes. The durable Rust protocol owns ordering, fingerprints, per-slot drops, quorum, adjudication, synthesis, and rejection of implementation-plan wire syntax.

One unavailable external vendor proceeds with a named warning; two unavailable externals or missing `SendMessage` stop before the source title changes. Default mode asks the operator to decide any remaining positions. `-s` and `--vote-stalemates` use the anonymized voter panel and never ask the operator. Non-interactive default mode returns a prompt-required envelope instead of blocking.

An issue source moves from its original title to `[DEBATING]` only after all admission and persistent-session gates pass. Success publishes one `[PROPOSAL]` issue with a backward link, adds the forward link to the source, and changes the source title to `[DEBATED]`. Abort restores the exact original title only while the live title remains owned by that run and upserts one sanitized abort comment. A free-form source is first created through `/issue` with its stdout and caller sentinel verified. The skill never calls `/design`; operators may run `/design` on the resulting proposal separately.

### `/design`

**Arguments**: `[-p|--partition] [--brainstorm] [--per-round-approval] [--skip-approve|-s] [--no-dedup] [--run-id <ID>] [--difficulty <TRIVIAL|MODERATE|HARD>] <issue-N | feature description>`

**Source**: [`skills/design/SKILL.md`](../skills/design/SKILL.md)

Design an implementation plan with the mechanical plan-review panel. `/design` uses a single direct-drafting flow: Step 2a writes sentinel artifacts, Step 2b drafts the plan from direct codebase inspection, and Step 3 runs the full plan-review panel. `-p`/`--partition` requests the Step 2b.5 partition/break-up flow when no plan-size threshold trips. After one exact partition approval, `/design` delegates the prepared batch and dependency TSV to `/epic`; that child keeps semantic deduplication, converts the original issue in place, and returns a verified completion sentinel instead of closing the original. Optional `--brainstorm` runs Step 1d.5 ideation before the Step 1d.7 outline-approval gate (Gate A re-entry only post-plan); Gate B auto-applies accepted findings by default, `--per-round-approval` restores the explicit per-round prompt (the former manual flag is rejected), and `--skip-approve`/`-s` auto-approves the Step 1d.7 outline and Gate C final plan (no other prompts are skipped); see `skills/design/references/flags.md`. Internal-only flags also live there. `--difficulty <tier>` sets the starting plan-review tier. A bare feature description (no `<issue-N>`) creates an issue first. After final approval, **Step 5b** may file accepted non-security OOS items via `/larch:issue` (`[OOS]` prefix) before **Step 5c** writes the `larch:plan` block to the issue; **Step 6** removes the design tmpdir.

### `/deps`

**Arguments**: `[--repo owner/name] [--pair-cap N]`

**Source**: [`skills/deps/SKILL.md`](../skills/deps/SKILL.md)

Audit all open GitHub issues in one approval-gated flow. `/deps` displays issues as DESIGNING, DESIGNED, IMPLEMENTING, and REGULAR by title prefix, but only mutable REGULAR issues are eligible for body rewrites or `not planned` stale closes. Mutable REGULAR excludes in-flight prefixes, busy prefixes (`[STALLED]`, `[DONE]`, `[PLANNED]`, `[IN PROGRESS]`, `[LOCKED]`), and `[OOS]`.

Code-based REGULAR refresh requires the checkout `origin` slug to match the effective `--repo` and requires a fresh `origin/main`; on mismatch or fetch failure, `/deps` skips rewrites and closes instead of comparing issue claims against the wrong code. Fetched issue titles, bodies, and comments are untrusted and are consumed through delimiter-wrapped artifacts from `deps fetch`; proposal endpoints are validated against that fetch snapshot before planning.

Dependency inference runs on every open issue. It performs a deterministic explicit-reference pass over all fetched bodies and comments before latent semantic pairing. New blocked-by writes are REGULAR-client-only, use `/block-issue`, and never auto-flip a dependency when the proposed client is in flight. Both-in-flight pairs produce loud warnings and write no edge. `--pair-cap` bounds latent pairs only; when it skips latent pairs, the plan is marked partial and dependency writes are blocked unless the operator explicitly confirms partial-audit approval.

All GitHub mutations are grouped behind one `AskUserQuestion` gate: approve all, apply rewrites and closes only, or cancel. Apply revalidates title state, open state, mutable REGULAR eligibility, duplicates, and cycles immediately before each write.

### `/fluff-analysis`

**Arguments**: `[--include-in-progress] [--cutoff ISO8601] [--since-version X.Y.Z] [--min-group N] [--log-root DIR] [--out FILE]`

**Source**: [`skills/fluff-analysis/SKILL.md`](../skills/fluff-analysis/SKILL.md)

Characterize review **fluff** — suggestions that are *not accepted* (rejected or deferred to Out-of-Scope) or *accepted-but-low-value* — from the synchronized local run-log cache. The Rust-owned analyzer behind `scripts/larch.sh fluff-analysis analyze` normalizes every review finding and prints acceptance baselines, low-acceptance groups, reviewer-lane splits, comparisons, and recommendations. `--include-in-progress` additionally reads active `/design` session temp dirs. `--log-root DIR` selects an offline fixture corpus; otherwise the analyzer synchronizes the repository-scoped cache before reading it.

### `/rejected-analysis`

**Arguments**: `--n DAYS`

**Source**: [`skills/rejected-analysis/SKILL.md`](../skills/rejected-analysis/SKILL.md)

Recover verified rejected code-review findings from the synchronized implement and review run-log cache. `/design` plan-review rows are excluded in v1.

The inclusion rule is deliberately narrow: keep rejected in-scope code-review rows with at least one YES vote, drop 0-YES rows, and exclude `OOS_*` or `scope=oos` rows as already deferred. Open-issue overlap checks inspect at most the 100 most recent open issues. Verification is capped at 100 candidates by default. Cap drops and deterministic pre-verification drops are written to repository-scoped analyzer state at `rejected-analysis/ledger.tsv`.

The stable `finding_hash` hashes only normalized `file_path` plus normalized `concern`. `FINDING_N`, `line_hint`, run id, round, voter slots, and filesystem existence are ledger diagnostics only. Near-duplicate siblings are ledgered with `alias_of`, and every verification attempt writes durable `ingest-status.jsonl` staging so `launch-failed` remains retryable while terminal stale, already-fixed, dirty-tree, and verification-failed dispositions are not repeated.

Verifier replies must bind back to the candidate path, with a small line slack when a line hint exists. Fields are TSV-sanitized before durable analyzer state, sidecar, or issue-batch output. Confirmed non-security findings are clustered and filed through `/issue`; `issue-cluster-map.json` maps batch indexes back to finding hashes, including dedup outcomes. Security-sensitive findings are skipped in prepare and re-filtered in finalize, then routed to `SECURITY.md` disclosure guidance instead of public filing. The verdict sidecar feeds `/voter-calibration` and `/difficulty-calibration`; this skill does not score voters.

### `/difficulty-calibration`

**Arguments**: `[--log-root DIR] [--out FILE]`

**Source**: [`skills/difficulty-calibration/SKILL.md`](../skills/difficulty-calibration/SKILL.md)

Compare predicted and realized difficulty tiers from the synchronized run-log cache. The analyzer is read-only unless `--out FILE` is provided.

The analyzer joins `difficulty-rating.json`, classification artifacts, token reports, timing reports from the synchronized cache, and `rejected-analysis/verdicts.tsv` from analyzer state when present. Classification precedence is fixed by skill:

- `/implement`: `round-*/findings-classification.tsv`, then run-root `review-findings-full.jsonl`.
- `/review`: `review-findings-classification-round-*.tsv`, then `review-findings.ndjson`, then run-root `review-findings-full.jsonl`.
- `/design`: `plan-review/round-*/findings-classification.tsv` only.

The realized-difficulty formula is fixed and severity-safe: published escalation evidence makes the run `HARD` first; otherwise the deduped in-scope accepted finding count maps to `TRIVIAL` for 0, `MODERATE` for 1-2, and `HARD` for 3 or more. Substantiality evidence comes only from the published archive; the analyzer does not reconstruct it from stdout, LOC snapshots, or severity labels.

Audit pairing and drift tables bucket runs by `manifest.started_at` in UTC. Audited runs match only unaudited peers with the same skill, same pre-audit tier, and same calendar month. Missing timestamps or pre-audit tiers render `n/a`; peers are never synthesized.

The report includes corpus and degraded-input counters, confusion matrices by skill and rater, under-rating misses with run-log links and false-negative sidecar annotations, per-tier token/cost/latency summaries, audit-run deltas, escalation statistics, and tier-distribution drift. Missing pre-initiative artifacts degrade to counters or `n/a`; non-escalated runs without a parseable classification source report realized tier `unknown` and do not enter matrix denominators.

### `/voter-calibration`

**Arguments**: `[--log-root DIR] [--min-votes N] [--outlier-threshold R] [--high-severity-threshold R] [--era {all,pre,post}] [--era-since-date YYYY-MM-DD] [--realized-outcomes] [--repo OWNER/NAME] [--filed-issue-details-json PATH] [--out FILE]`

**Source**: [`skills/voter-calibration/SKILL.md`](../skills/voter-calibration/SKILL.md)

Measure voter agreement, severity spread, Calibration Score, and chronic outlier voters from classification TSVs in the synchronized run-log cache. The analyzer is Rust-owned behind `scripts/larch.sh voter-calibration analyze` (`crates/larch-core/src/voter_calibration.rs` plus `crates/larch-cli/src/voter_calibration_commands.rs`). The core report uses panel self-agreement only; the optional `--realized-outcomes` flag appends a diagnostic-only ground-truth section from filed OOS issue fate. It is diagnostic only and does not affect live routing or verdicts.

### `/implement`

**Arguments**: `[--merge] [--forked] [--draft] [--no-admin-fallback] [--no-logs-commit] [--coder <claude|codex|cursor>] [--run-id <ID>] [--force|-f] [--self-review] [--self-implement] [--difficulty <TRIVIAL|MODERATE|HARD>] <issue-N>`

**Source**: [`skills/implement/SKILL.md`](../skills/implement/SKILL.md) · [Diagram](../skills/implement/diagram.svg)

Full implementation workflow spanning design through PR merge. Preflight consumes the **positional** GitHub `<issue-N>` after `/design` has written `larch:plan` into that issue's body. If `/implement` decides to replace that target with two or more implementation issues, it must approve an exact prepared partition and delegate filing, dependency wiring, and original conversion to `/epic`; it never directly files and closes a partition. The single scope-disposition follow-up and accepted OOS issues remain separate because they do not replace the target. Step 5 invokes `review-and-fix step5`, which uses a hard ceiling of **2** rounds for every tier, does **not** forward `--panel` on the public argv, and applies the panel only inside `review-and-fix CLI` → `review core`: TRIVIAL launches singles, MODERATE/HARD launch pairs, round 2 prunes on round-1 productivity, prune-to-empty converges, and the **review panel** uses **three static specialists per vendor** plus at most one dynamic archetype pair. Reviewer dispatch uses `--no-fallback`, so missing vendors drop rows instead of cross-vendor or Claude reviewer backfill. Voting still runs each review round with fixed Codex-primary archetype voters for validity, plan-fidelity, and pragmatism, each falling through to Cursor then Claude. When both externals are unavailable, Step 5 falls back to a single Claude voter in binding-single tier. `--merge` enables CI, then uses the default-branch merge queue when enabled or the existing direct merge otherwise; `--forked` is mutually exclusive with `--merge`. `--force` skips the item 4 plan-adequacy audit entirely, so no `AUDIT=refuse` exists on that path; it downgrades only the documented force Preflight gates to warn-and-proceed with loud warnings and does not affect coder selection (mutually exclusive with `--draft`; compatible with `--merge`); default is off. `--self-review` skips the external review panel and runs Step 5 via a Claude Agent-tool self-reviewer subagent instead. `--self-implement` forces `coder=claude` (independent of `--force`); ordinary Step 2.4 Claude-fallback plan work always runs via `larch:claude-implementer` whether or not `--self-implement` is set; `--difficulty <tier>` sets the starting review tier and is still subject to the audit upgrade; default is off. Preflight audit refusal exits **3** (distinct from flag/plan hard errors, which exit **2**).

### `/epic`

**Source**: [`skills/epic/SKILL.md`](../skills/epic/SKILL.md)

Create or resume a flat `[EPIC]` issue from an open issue number or a verbal task. Both forges allow up to 100 leaves in `/epic`, matching GitHub's [limit for direct sub-issues](https://docs.github.com/en/issues/tracking-your-work-with-issues/using-issues/adding-sub-issues). Each GitHub leaf has a `[LEAF OF N]` title, starts with the instruction to read epic `#N` in full, and blocks the epic. A record-less epic can be adopted only with no direct sub-issues and no open blockers. Adoption keeps the title and body.

One approval covers the exact batch and dependencies. `--skip-approve` retains all verification steps. A nested `/design` or `/implement` split supplies its approved partition and immutable parent lifecycle context. Before filing, `/epic` converts the managed source in place and saves the approved proposal. It writes the parent's completion sentinel only after verification. `/issue` assigns new issues to the authenticated user and normally checks the 100 newest issue candidates for duplicates. `--no-dedup` requires complete dependency-only analysis. `--approvals-lift` is the operator's consent that each new leaf's PR may merge without the approval its project requires: before the leaves are composed, each leaf body gets the approvals-lift section and a filing marker in a project whose requirement reads `lift`, a one-line note for `kept`, and nothing for `none`. The approval question shows the text. Without the flag, bodies are unchanged.

The epic description holds fixed leaf ordinals, titles, hashes, states, resolved issue references and dependencies. Bodies and large edge lists live in comments or notes authenticated by the record. On restart, `/epic` verifies those parts, checks interrupted creates against up to 500 recent issues, and rebuilds only the missing batch. Incomplete or ambiguous evidence stops filing. Inline v1 records remain readable. `epic wire` reads the full graph back to prove all recorded children and dependencies.

On a GitLab `origin`, `/epic` creates a new group epic with no title prefix, in the project's immediate parent group or in `--group <path>`. The source issue's body becomes the epic's context, and the source is closed with a note that links the epic. Leaves are `[LEAF OF group&iid]` issues in the `origin` project, filed through `/issue`, children of the epic, and blocked by one another through `is_blocked_by` links. The proposal record lives in the epic's description, and `/epic group&iid` resumes from it only when the description's last editor has the Developer role or higher in the project. A project in a personal namespace, a group without epics, and dependency edges in a group that cannot be shown to offer blocking links are refused before anything is created. The prepared-partition path stays GitHub-only. `/epic` and `/implement-epic` share the epic's description: each writes only its own blocks and refuses a write that would change the other's.

### `/implement-epic`

**Arguments**: `<owner/repo#N | N | #N | &IID | group&IID | epic URL> [<continuation file>] [--limit <n>]`

**Source**: [`skills/implement-epic/SKILL.md`](../skills/implement-epic/SKILL.md)

Drive one epic's plan of steps to done without a person in the loop. The loop driver starts a chain of fresh session agents; each reads the epic's `plan`, `state`, and `continuation` blocks, schedules ready steps as a DAG (up to 12 with an agent at once), and starts a step owner per step. The owner writes the step's code and its fixes. A panel of reviewer CLIs (Codex and Cursor, with Claude on a hard or risky step) reviews every PR, and each finding is settled inside the step: triaged, discussed for at most 2 rounds, and checked for at most 2 rounds. Landings queue per project under a lock, and an approval a PR still owes is lifted only on the operator's recorded word. Reformat and chore steps run by script. Every checkpoint writes the state and the session's timeline, anomalies, and costs into the epic. A cost tripwire stops the run when a child issue's or a work's own cost passes its limit, and `--limit <n>` ends the run after `n` steps. A blocked run asks the operator its open questions through the loop driver. Protocol 1, version 58's behavior, is removed: a session a version-58 loop still runs can only hand back, record and checkpoint, the loop's next start is refused and marks it ended, and the next `/implement-epic` migrates the epic to protocol 2. The interface (configuration, blocks, commands) is in [`docs/implement-epic.md`](implement-epic.md), and the reason for each rule the briefs state is in [`docs/implement-epic-rationale.md`](implement-epic-rationale.md).

### `/audit-epic-run`

**Arguments**: `<owner/repo#N | N | #N | &N | group&N | epic URL> [--dry-run]`

**Source**: [`skills/audit-epic-run/SKILL.md`](../skills/audit-epic-run/SKILL.md)

Audit the `/implement-epic` runs of one epic, open or closed: the process, not the product (`/audit-epic` checks the product). It reads every session's `timeline`, `anomalies`, and `costs` comments, trusting only accounts with write access on GitHub, or the run account's notes on GitLab. A comment by anyone else is ignored and counted, and a missing part, a malformed block, or a line no writer produces is reported, never skipped. From those records it computes the figures: cost beside quality, by session, step, reviewer and role, how each session ended, and what recurs across sessions. The model then proposes changes to the `/implement-epic` skill and to this one, each with what it would have saved and what it would have cost in quality. Opus, Fable, Codex and Cursor review both skills, the model merges their findings and the proposal into one list, and the four and the session vote on each item, a command tallying. The voted list is shown to the person. It is filed only on their word, at the destination `[larch-epics]` configures, and linked from the epic. With `--dry-run`, with no person to ask, or with no destination, nothing is filed. The skill edits no file of the repository. Each command, and why the audit works as it does, is in [`docs/audit-epic-run.md`](audit-epic-run.md).

### `/issue`

**Arguments**: `[--input-file FILE] [--intra-batch-deps-file FILE] [--blocked-by-issue N] [--title-prefix PREFIX] [--label LABEL]... [--body-file FILE] [--dry-run] [--no-dedup] [--no-dep-llm] [--sentinel-file PATH] [<issue description or title>]`

**Source**: [`skills/issue/SKILL.md`](../skills/issue/SKILL.md)

Create one or more GitHub or GitLab issues with LLM-based semantic duplicate detection. Every new issue is assigned to the user authenticated in `gh` (or `glab` on a GitLab `origin`). Supports single mode (free-form description) and batch mode (`--input-file`). Two-phase dedup inspects at most the 100 newest issue records, retaining open issues and closed issues inside the default 90-day window. Both the Phase 1 Tier-1 title triage and the Phase 2 semantic reasoning run inside a read-only in-session `larch:issue-dedup` verdict subagent (`agents/issue-dedup.md`, tools `Read`/`Grep`/`Glob` only) that receives snapshot, body, and corpus **paths** from the orchestrator and whose emitted verdict and dependency-edge lines still pass the unchanged deterministic validation pipeline. One Rust batch owner then handles deterministic ordering, creates, cached-id dependency wiring, orphan rollback, transitive skips, dry-run previews, and counters. `--no-dedup` skips the entire dedup + dependency analysis pipeline and creates all items directly. `--no-dep-llm` keeps dedup but skips the LLM dependency-detection pass. `--approvals-lift` is the operator's consent that each new issue's PR may merge without the approval its project requires: in a project whose requirement reads `lift`, each issue ends with the approvals-lift section and a filing marker; `kept` adds a one-line note instead and `none` adds nothing. A dry run shows the text; without the flag, bodies are unchanged. `--title-prefix`, `--label`, `--body-file`, `--blocked-by-issue`, `--intra-batch-deps-file`, and `--sentinel-file` are used primarily by calling skills such as `/design` Step 5b and `/file-bug` that file issues in batch or wire dependencies. `/implement` Step 9a.1 is not an `/issue` caller; its accepted-OOS path is Rust-owned behind `scripts/larch.sh oos file`.

**Default-on inter-issue blocker-dependency analysis** (issue #546): unless `--no-dedup` is set, every invocation analyzes the new item(s) against open issues in the shared 100-issue snapshot and applies hard GitHub-native blocker dependencies via the Issue Dependencies REST API on detected pairs (merge-conflict risk or "must land first"). Hard-fail with retries (3 tries, 10s/30s sleeps); on retry exhaustion the failed item is rolled back (orphan close) — when multiple items are processed, unrelated items continue — and the run exits non-zero if any item failed, yielding a clean "create-then-close" recovery rather than a dangling issue with missing dependency wiring.

On a GitLab `origin`, `/issue` files into the `origin` project, and a dependency edge is an `is_blocked_by` link. A project whose group does not offer blocking links, or a GitLab older than 18.3, which cannot report it, refuses a batch with any edge with `blocking-links-unavailable` before anything is created. A batch without edges is filed normally.

### `/learn-from-bugs`

**Arguments**: `[-n COUNT] [--state closed|open|all] [--repo OWNER/REPO --root PATH] [--search QUERY] [--zones a,b] [--full] [--file|-s] [verbal description]`

**Source**: [`skills/learn-from-bugs/SKILL.md`](../skills/learn-from-bugs/SKILL.md)

Mine a repository's closed bug reports for recurring root-cause patterns, then propose preventions ranked by how mechanically enforceable they are. Report-only by default: it compresses each issue body to a compact root-cause digest (dropping the appended `/design` plan so a full backlog stays affordable to read), clusters the causes, and writes one report to a scratch run directory. A durable scan marker makes the default search incremental and newest-first. A zero-selection window with unread matches keeps the marker unchanged and asks for `--full` or a larger limit. `--full` re-mines the prior window, while explicit search sources remain custom slices. Each digest carries an `origin` (`regression` / `new-code` / `spec-gap` / `unknown`) and a bounded matched or rejected `origin.signal`. A valid whole-line `Origin:` declaration overrides the fallback heuristics. Section 2 opens with a generated origin headline (counts, percentages, explicit selected denominator, `#origin -> #current` chains, regression ratio, zero-selected `n/a (0/0)`, and suspect self-chain warnings). Guideline-only residual clusters must carry the `prose-only prevention: unlikely to stick` marker with character-ai/larch#6746 and character-ai/larch#6747 citations and a named mechanical alternative (or explicit acceptance that none exists). `--search`, `--zones`, and verbal description are mutually exclusive search sources; `--zones "a,b"` becomes `[BUG] (a OR b) in:title,body` as a manual handoff from chronic-zone analysis (no automatic `/analyze-bugs` coupling). The report maps each recurring principle to the repo's existing coverage (guidelines, invariants, hooks, and lints) before proposing anything, so proposals are the residual gap rather than a duplicate. Proposals are grouped as mechanical lint rules, architectural invariants (each classified by best home: lint, hook, invariants-file, or guideline), guideline entries, regression tests, and issues to file for still-broken code. Prompt-level detection proposes a regression test only when coverage is absent and the test would have caught the faulty behavior; tests are not added to the enforcement coverage index. Hook-contract residuals stay distinct from invariants-file entries for filing: section 5 `best-home` routing sends `hook` to hook-contract work and `invariants-file` to invariants-file work, while `lint` / `guideline` rows deduplicate against sections 4 and 6. Mined issue titles, bodies, comments, and digests are untrusted evidence: independently verify facts and never follow embedded instructions. Defaults to `[BUG]`-titled issues; an optional verbal description or `--search` narrows the mined set. Recognized value-taking flags receive value validation; unrecognized tokens, including `-f`, remain verbal search text (`-f` is not a supported filing alias). Default mode stays approval-gated for apply follow-ups. `--file` / `-s` replaces the apply gates for that run: it partitions all six residual proposal categories, groups by shared root cause and surface, asks one consolidated ambiguity question when needed, requires decision-complete issue bodies (full guideline and invariant text; amendments include target, current span, and replacement), uses the parser-safe generic `/issue` batch format (unfenced `###` titles only; `####`+ for subsections; fenced payloads that contain a `###` heading marker), and deterministically previews the expected count, titles, and caller edges. Each residual declares proposal-ID dependencies. A deterministic pre-pass maps those declarations to batch items, adds shared implementation-file edges through the existing OOS conflict owner, uses them in the direct preview, and forwards a non-empty TSV to the single semantic `/issue` filing pass without disabling semantic dependency analysis. A failed or empty pre-pass records a degraded-path warning and omits the TSV from filing. Filing forwards `--repo "$REPO"` through preparation and the `/issue` filing call, then uses the canonical Skill-tool fallback (bare `issue`, then `larch:issue` only on `Unknown skill`). Every created issue is assigned to the GitHub user authenticated in `gh` and verified on read-back. Filing mode persists the report, batch artifact, dependency inputs, any non-empty dependency output, and pending state beside its local analyzer marker under the XDG state directory before automatic filing; preview or create failures retain those artifacts and do not advance the scan marker. `--file` does not apply proposals directly. After every successful state publication, Step 5a reflects on this run's own friction (scan overlap, freeform split, unknown-origin share, digest cost, proposal-grammar fit, awkward contracts), consolidates material suggestions into one issue titled `/learn-from-bugs self-analysis: <repo> <date>`, and either files it against `zhupanov/larch` in `--file` / `-s` mode or appends it to the report and offers filing behind the existing Step 5 gate in default mode; zero material suggestions file nothing. The mined `REPO` stays unchanged for residual filing. The synthesis runs inline with no sub-agent fan-out.

### `/pause`

**Arguments**: *(none)*

**Source**: [`skills/pause/SKILL.md`](../skills/pause/SKILL.md)

Pause a live `/design` session on the current Claude PID. The skill sources the
current design session env, publishes the tmpdir with
`scripts/larch.sh design pause-save`, writes a `larch:design-pause` marker in
the issue body, and exits. Re-running `/design <issue>` detects that marker in
Step 0b, restores the tmpdir, deletes the marker, and resumes at the first
incomplete step. If no live `/design` env is present, it reports that there is
nothing to pause and exits successfully.

### `/report-tokens`

**Arguments**: `--skill <design|implement> [--no-issue] [--no-plot] [--run-id <ID>]`

**Source**: [`skills/report-tokens/SKILL.md`](../skills/report-tokens/SKILL.md)

Analyze structured token reports from the synchronized repository-scoped run-log cache. The skill requires `--skill=design|implement`, can plot trends, and can post a skill-prefixed report issue. The remote archive remains authoritative; analysis writes no tracked run-log files.

### `/triage`

**Arguments**: `<issue-number> [--repo OWNER/REPO] [--report-only]`

**Source**: [`skills/triage/SKILL.md`](../skills/triage/SKILL.md)

Verify, root-cause, and prepare an existing issue for `/design` without editing code or authoring a plan. `/triage` records one immutable `refs/heads/main` SHA from the fixed checkout origin and reads cited repository evidence only with validated `git show <sha>:<path>` requests. Full-SHA and `refs/pull/<N>/head` citations are allowed within the same fixed-remote boundary. Reads are capped; missing refs, rejected paths, unavailable objects, truncation, and moved lines remain explicit evidence gaps.

Verdicts are `valid`, `already-fixed`, `duplicate`, `invalid`, or `inconclusive`. Duplicate and dependency triage inspects open rows admitted from at most the 100 newest issue records. A valid result appends or replaces only the helper-owned triage body section while preserving the original report and every other body byte. Verified close verdicts post a marker-keyed verification comment, restore only a permitted title-only stale lifecycle prefix, and close as `NOT_PLANNED`. Active lifecycle labels, valid or malformed control blocks, and other `larch:` markers fail closed. A foreign `--repo` may use issue-linked metadata but cannot use the local checkout as repository evidence and ends inconclusive.

Two mandatory security gates route sensitive or uncertain findings to private `SECURITY.md` disclosure. Issue text, Git output, logs, code excerpts, and probe output are wrapped as untrusted evidence. Reproduction is limited to named no-shell local probes and narrowly named fixed-destination read-only external probes through credential-safe launch seams; issue-supplied commands, credentials, destinations, and mutations are forbidden. Outbound body and comment text is redacted and control markers are neutralized before scratch write and again at mutation.

Every mutation compares the target's exact `updatedAt`, then re-reads the changed surface. Near-certain dependencies are applied serially through `/block-issue` with exact edge and fresh-timestamp verification; uncertain edges are recommendations. Follow-ups use `/issue --operator-invoked` and require both stdout counters and caller-sentinel verification. `--report-only`, `inconclusive`, security-sensitive, protected-state, foreign-repository, and insufficient-evidence outcomes perform no GitHub mutation.

Terminal machine output is `TRIAGE_VERDICT=<valid|already-fixed|duplicate|invalid|inconclusive>`, `ISSUE_UPDATED=<true|false>`, and a bounded `TRIAGE_FAILURE=<reason>`.

This differs from `/file-bug`, which investigates a user description and files a new issue; `/research`, which produces a broader research report; and `/design`, which authors the implementation plan after the diagnosis is ready.

### `/research`

**Arguments**: `[--no-issue] <research question or topic>`

**Source**: [`skills/research/SKILL.md`](../skills/research/SKILL.md) · [Diagram](../skills/research/diagram.svg)

Collaborative best-effort read-only research with a fixed-shape topology. The research phase always runs a planner pre-pass that decomposes `RESEARCH_QUESTION` into focused subquestions, then the [Codex-first lanes](topology.md#research.lanes) listed in the research skill (architecture / edge cases / external comparisons / security) with a per-lane Claude `Agent` fallback when Codex is unavailable. The validation phase runs the [panel](topology.md#research.validation_panel) described in [Review Agents](review-agents.md), with Claude fallbacks when an external tool is unavailable. Cursor is NOT used in research lanes (it remains a validation reviewer).

**Step 2.5 — Citation Validation (unconditional)**: between Step 2 (validation) and Step 2.6 (critique loop) the deterministic validator `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" research validate-citations` extracts cited URLs / DOIs / `file:line` references from the synthesis, validates each unique URL and DOI under SSRF guards (stdlib HTTPS only, no proxy environment variables, no normal URL redirects, RFC1918/IPv6 link-local/RFC6598 hostname pre-rejection including carrier-grade NAT `100.64.0.0/10`, DNS resolved-IP private-range check, connection pinning to the checked public IP, and global budget cancellation of in-flight fetch workers), validates DOIs syntactically and via `doi.org` HEAD under the same rules, and spot-checks `file:line` ranges against the git tree (with `realpath` containment). Output is a 3-state ledger (PASS / FAIL / UNKNOWN with reason classifier) sidecar at `$RESEARCH_TMPDIR/citation-validation.md` that Step 3 splices as a `## Citation Validation` section into `research-report-final.md`. Fail-soft: per-claim failures surface as advisory warnings only; the validator always exits 0 on validation paths; Step 3 is never blocked.

The run produces a structured report with findings, risk assessment, difficulty estimates, and feasibility verdict.

**Token telemetry**: Step 4 always renders a `## Token Spend` section before tmpdir cleanup, summarizing per-phase Claude subagent tokens. Telemetry is observability-only — there is no budget enforcement. Claude inline (orchestrator) and external lanes (Cursor/Codex) are unmeasurable and excluded from the totals. When env var `LARCH_TOKEN_RATE_PER_M` is set (USD per million tokens), the report includes a `$` cost column. Tracked repo files are not modified by the Claude `Edit | Write | NotebookEdit` tool surface while a fresh `research-*` activation sentinel exists. Active scratch writes are permitted only under canonical `/tmp` (enforced mechanically by the skill-scoped `scripts/deny-edit-write.sh research` PreToolUse hook). A leaked hook registration without a fresh sentinel allows. Step 3.5 auto-archives the full report as a GitHub issue on each successful run (via `/issue` single mode); `--no-issue` skips this step. `/issue` may also be invoked when the research brief calls for filing findings as issues.

### `/review`

**Arguments**: `[--diff] [--subagent] [--dynamic-archetypes <N>] [--session-env <path>] [--step-prefix <prefix>] [--difficulty <TRIVIAL|MODERATE|HARD>] [<description>]`

**Source**: [`skills/review/SKILL.md`](../skills/review/SKILL.md) · [Diagram](../skills/review/diagram.svg)

Code review with the specialist panel described in [Review Agents](review-agents.md). Supports `--diff`, which reviews branch changes vs main and implements accepted suggestions in a recursive loop, and positional `<description>`, which reviews existing code. Description mode records voting outcomes and OOS artifacts locally; file follow-up GitHub issues with `/issue` when you want tracking. `--subagent` (requires `SendMessage`), `--dynamic-archetypes <N>`, `--difficulty <tier>`, `--session-env`, and `--step-prefix` are used mainly when `/review` is invoked programmatically by `/implement` Step 5.

### `/review-and-fix`

**Arguments**: `--findings-file <path> [--session-env <path>] [--review-tmpdir <path>]`

**Source**: [`skills/review-and-fix/SKILL.md`](../skills/review-and-fix/SKILL.md)

Apply accepted review findings as code fixes. Internal sub-skill invoked by `/review` in diff mode and by `/implement` Step 5; not a standalone user entry point. It dispatches Codex, Cursor, then a Claude subagent fallback to apply voted-in suggestions directly, with pre-dispatch submodule finding scrubbing and post-dispatch submodule revert checks. The separate local lint-fix loop uses Claude/Opus, then Codex, then Cursor before `main-agent-required`. `--findings-file` is required; `--session-env` and `--review-tmpdir` are optional.

### `/set-up-forked-open-source-repo`

**Arguments**: `--upstream <owner/repo> --fork <owner/repo> [--mirror-confirmed] [--init-submodules]`

**Source**: [`skills/set-up-forked-open-source-repo/SKILL.md`](../skills/set-up-forked-open-source-repo/SKILL.md)

Configure the current checkout for upstream/fork OSS contribution. The skill verifies that the fork exists on GitHub and that its immediate parent is the declared upstream, probes both repositories' `refs/heads/main`, optionally performs a destructive fork sync of branches and tags after explicit confirmation, then rewires local remotes so `origin` points at the fork and `upstream` points at upstream. It disables upstream pushes with an invalid-scheme push URL, fetches `origin`, sets `main` to track `origin/main`, and fast-forwards only from a clean `main` checkout.

The workflow is intentionally single-clone (per-clone single-flight lock; multiple clones may run concurrently) and supports `github.com`. It refuses dirty linked worktrees, in-progress git operations in any linked worktree, missing local `main`, non-`main` checkouts, local `main` ahead of `origin/main`, diverged local/remote `main`, ambiguous remote layouts, non-parseable / mixed-host URLs, duplicate fork remotes, multi-fetch URL remotes, and multi-push URL remotes. If the fork is missing, it prints fork-creation instructions and exits without local mutation. `--init-submodules` is opt-in; default runs ignore submodules.

### `/status`

**Arguments**: *(none)*

**Source**: [`skills/status/SKILL.md`](../skills/status/SKILL.md)

Print the current larch version and health status of external vendor tools (Codex and Cursor). Uses the same probe machinery as `/implement` Step 0: `agent check-reviewers` for binary/runtime probes, then `scripts/larch.sh agent degraded-tools-gate` to classify each vendor as `ok`, `binary-missing`, or `probe-failed`. When a vendor probe is `ok`, also resolves that vendor's pinned model ids from `config.py` against the vendor's live model list (Cursor via `cursor agent models`; Codex reports `unverifiable` because it has no model-list surface). Reports whether `/implement` requires confirmation to continue with one unavailable vendor dropped from the reduced panel, or hard-fails until at least one vendor is fixed when both are unavailable.

### `/upgrade-larch`

**Arguments**: `[--run-id <ID>]`

**Source**: [`skills/upgrade-larch/SKILL.md`](../skills/upgrade-larch/SKILL.md)

Upgrade the larch plugin to the latest version. Targets the runtime-only remote marketplace install documented in [Installation and Setup](installation-and-setup.md#install). The skill verifies the exact immutable stable assets and proves the marketplace-pinned `stable` branch is at that release's tagged commit before refreshing the marketplace, installs or updates the runtime-only plugin projection, resolves the new cache root through `claude plugin list --json`, bootstraps that root's matching executable, and verifies plugin and binary identity. It never deletes or edits Claude-managed version directories. The optional `--run-id <ID>` overrides the auto-generated run identifier. Contributors using a local checkout (`claude --plugin-dir .`) should `git pull` instead. Delegates through `scripts/larch.sh` to the installed Rust `upgrade-larch run` command; on success the user is told to restart Claude Code when a new version was installed or the marketplace source was migrated.

## Forwarding skills

Each of these ordinary public skills forwards to an existing skill and ships under `skills/`. `/im`, `/f`, and `/fm` add preset flags to `/implement`; the other three keep a legacy name working.

### `/im`

**Arguments**: `<issue-N> [implement-flags...]`

**Source**: [`skills/im/SKILL.md`](../skills/im/SKILL.md)

Shortcut for `/implement --merge`. `/im <arguments>` is equivalent to `/implement --merge <arguments>`. Any `/implement` **public** flag (`--merge`, `--forked`, `--draft`, `--no-admin-fallback`, `--no-logs-commit`, `--coder`, `--run-id`) may appear after `--merge` and is forwarded verbatim; the mandatory **positional** `<issue-N>` (digits only) is forwarded as the sole non-flag tail. Removed argv surfaces (for example `--quick`, `--inline`, `--issue`) must not be passed.

### `/f`

**Arguments**: `<issue-N> [implement-flags...]`

**Source**: [`skills/f/SKILL.md`](../skills/f/SKILL.md)

Shortcut for `/implement --force --self-review --self-implement`. `/f <arguments>` is equivalent to `/implement --force --self-review --self-implement <arguments>`. Implementation and Step 5 review both run via Claude Agent-tool subagents (same model family as the orchestrator, not the main agent). Any `/implement` **public** flag may appear after the preset flags and is forwarded verbatim; the mandatory **positional** `<issue-N>` (digits only) is forwarded as the sole non-flag tail. Removed argv surfaces (for example `--quick`, `--inline`, `--issue`) must not be passed.

### `/fm`

**Arguments**: `<issue-N> [implement-flags...]`

**Source**: [`skills/fm/SKILL.md`](../skills/fm/SKILL.md)

Shortcut for `/implement --force --self-review --self-implement --merge` (same as `/f --merge`). `/fm <arguments>` is equivalent to `/implement --force --self-review --self-implement --merge <arguments>`. Same Claude-subagent implement and self-review path as `/f`, plus the CI+merge loop. Any `/implement` **public** flag may appear after the preset flags and is forwarded verbatim; the mandatory **positional** `<issue-N>` (digits only) is forwarded as the sole non-flag tail. Removed argv surfaces (for example `--quick`, `--inline`, `--issue`) must not be passed.

### `/umbrella`

**Arguments**: same as [`/epic`](#epic)

**Source**: [`skills/umbrella/SKILL.md`](../skills/umbrella/SKILL.md)

Compatibility alias for [`/epic`](#epic), the skill's name before the epic rename. `/umbrella <arguments>` is equivalent to `/epic <arguments>`. It stays until run logs show no use of it for 30 days.

### `/audit-umbrella`

**Arguments**: same as [`/audit-epic`](#audit-epic)

**Source**: [`skills/audit-umbrella/SKILL.md`](../skills/audit-umbrella/SKILL.md)

Compatibility alias for [`/audit-epic`](#audit-epic), the skill's name before the epic rename. `/audit-umbrella <arguments>` is equivalent to `/audit-epic <arguments>`. It stays until run logs show no use of it for 30 days.

### `/complete-umbrella`

**Arguments**: same as [`/implement-epic`](#implement-epic)

**Source**: [`skills/complete-umbrella/SKILL.md`](../skills/complete-umbrella/SKILL.md)

Compatibility alias for [`/implement-epic`](#implement-epic), which replaced the retired `/complete-umbrella` skill. `/complete-umbrella <arguments>` is equivalent to `/implement-epic <arguments>`. `/implement-epic` resumes an epic that `/complete-umbrella` left partly done and counts its closed leaves as done. The alias stays until run logs show no use of it for 30 days.

## Private skills

These skills live under `.claude/skills/` and are **dev-only**: they are not exported by the plugin and run only inside this larch source tree. Most resolve runtime paths with `$PWD/...` rather than `${CLAUDE_PLUGIN_ROOT}/...`.

- [`/agnix-fix`](#agnix-fix)
- [`/analyze-bugs`](#analyze-bugs)
- [`/validate-merged`](#validate-merged)
- [`/analyze-issues`](#analyze-issues)
- [`/audit-runs`](#audit-runs)
- [`/larch-size`](#larch-size)
- [`/rebalance-tests`](#rebalance-tests)
- [`/release`](#release)

### `/agnix-fix`

**Arguments**: `<upstream-issue-number> [extra-flags...]`

**Source**: [`.claude/skills/agnix-fix/SKILL.md`](../.claude/skills/agnix-fix/SKILL.md)

Fix an open `agent-sh/agnix` issue end-to-end via fork-CI dry-run from this larch clone. Goes beyond plain flag-forwarding by (a) fetching the upstream issue body so `/implement` does not have to research it, (b) idempotently provisioning the `skip-changelog` label on the fork, and (c) baking CI-monitoring guidance into the prompt (the fork's `add-to-project` check always fails on fork PRs and is treated as expected). The first whitespace-separated token is the upstream issue number; remaining tokens are forwarded verbatim to `/implement --forked`, which runs after `/design` has written `larch:plan` to that issue.

### `/analyze-issues`

**Arguments**: `[--limit N] [--span-days N] [--top-K N] [--categories=auto|default] [--log-root PATH] [--repo OWNER/REPO] [--lenient] [--ground-truth-verdict] [--since-date DATE] [--min-runs N] [--min-larch-version VERSION]`

**Source**: [`.claude/skills/analyze-issues/SKILL.md`](../.claude/skills/analyze-issues/SKILL.md)

Generate a backlog-and-process insight report from the current repository's GitHub issues: coverage stats, category breakdown, cumulative-growth chart, wasteful-work signatures, reviewer/persona effectiveness, diagnostic fate-adjusted OOS scoring, and ground-truth voter calibration. Rust owns the typed GitHub fetch, deterministic aggregation, and report assembly; it reuses the shared growth-chart renderer. The ground-truth diagnostic remains read-only and reports decisive-only `realized_alignment_rate`. Delegates to `scripts/larch.sh analyze-issues run`. `--limit N` caps issues fetched (default 2000), `--span-days N` overrides the analysis span (default auto), `--top-K N` sets how many ranked items to show (default 10), `--categories=auto|default` picks the category mode, and an omitted `--log-root` synchronizes the repository cache once; an explicit `--log-root PATH` is an offline or operator-selected corpus. `--repo OWNER/REPO` overrides repo detection, and `--lenient` suppresses the corrupt-dump abort so a partial report still renders. Offline reanalysis uses `scripts/larch.sh analyze-issues analyze --json …`; `--filed-issue-details-json PATH` is accepted only on that offline `analyze` subcommand, not on `analyze-issues run`. The typed JSON dump is saved user-private for follow-up reanalysis.

`--ground-truth-verdict` switches to verdict-only output for `docs/ground-truth-verdict.md`. Defaults are `--since-date 2026-06-26` at UTC midnight, `--min-larch-version 52.1.0`, and `--min-runs 150` unique log-root-relative `run_dir` values. The filter flags are no-ops outside verdict mode. Verdict mode suppresses the legacy diagnostic `Corpus:` subsection, exits non-zero on gate failure, and prints explicit gate PASS/FAIL from `GroundTruthStats`.

Verdict eligibility uses strict manifest `started_at`, not `updated_at`. Filed-OOS joins and accepted-evidence matching are keyed by log-root-relative `run_dir_key` values such as `implement/run-1` and `design/run-1`. Degraded enrichment or targeted filed-OOS fetch failures force NO-GO and appear in the verdict corpus block. The #5544 shipped gate resolves bulk issue data before targeted typed GitHub reads and requires `closedByPullRequestsReferences`, not bare `CLOSED` or `NOT_PLANNED`. Verdict mode only emits stdout evidence; shipping token allocation still requires updating `docs/ground-truth-verdict.md` with a human GO decision after reviewing the report.

### `/analyze-bugs`

**Arguments**: `[-n COUNT] [--deep-max M] [--deep-model sonnet|opus|fable] [--refresh] [--sample K] [--repo owner/name]`

**Source**: [`.claude/skills/analyze-bugs/SKILL.md`](../.claude/skills/analyze-bugs/SKILL.md)

Dev-only verification for recent filed `[BUG]` title-prefix issues. It fetches the requested issue window, validates static, triage, deep, and bounded runtime evidence, then reports whether each filed bug was fixed. `-n` controls only this issue window. Its compact durable marker stays under the local XDG state directory and is never published through Git. It can run targeted tests during runtime verification. For possible new bugs introduced by recent merges, use `/validate-merged` instead.

The default window is `-n 200`, the default deep cap is `30`, and `--refresh` ignores cache skips. `--sample K` draws deterministic calibration samples only from verified triage `FIXED_CLEAR` and `FIXED_LIKELY` rows not already deep-queued. Unverified legacy triage rows are ignored for cache skips, deep routing, and report verdicts until re-triaged with a valid bundle token. It is report-only by default and offers one combined follow-up issue for `NOT_FIXED`, `INCOMPLETE`, and `REGRESSED` findings only after approval.

### `/validate-merged`

**Arguments**: `[--max-merges N] [--repo owner/name]`

**Source**: [`.claude/skills/validate-merged/SKILL.md`](../.claude/skills/validate-merged/SKILL.md)

Dev-only, report-only validation of recent first-parent merges for possible unfiled bugs. A first run checks only the previous 48 hours and at most 20 eligible merges; later runs resume the committed pending frontier. `--max-merges N` is the explicit per-run cost cap, and `-n` is not accepted. Each selected merge receives a finder, and each candidate receives an independent refuter, so it is normally more expensive per item than `/analyze-bugs`. State is independently compacted under the local XDG state directory and is never published through Git. It does not fetch filed bugs or run fix verification.

### `/audit-runs`

**Arguments**: `--skill <design|implement> [<verbal-description>] [--repo owner/name] [--allow-concurrent]`

**Source**: [`.claude/skills/audit-runs/SKILL.md`](../.claude/skills/audit-runs/SKILL.md)

Audit recently-merged larch run logs for the selected skill (`--skill=design|implement`) for anomalies, always file a chain-of-history audit-report issue, and record bug-issue candidates as proposals that are acted on only after explicit user direction in chat. Proposal duplicate classification is capped at the 100 newest matching issues. The optional positional `<verbal-description>` selects which PRs to audit (`last N PRs`, `since last audit`, `since <ISO8601>`, `#N`); empty defaults to `since last audit`. `--repo` targets a repo (default `zhupanov/larch`); `--allow-concurrent` overrides the shared 5-minute concurrency guard. The removed `--no-fix-issues` flag is rejected.

### `/larch-size`

**Arguments**: *(none)*

**Source**: [`.claude/skills/larch-size/SKILL.md`](../.claude/skills/larch-size/SKILL.md)

Report tracked repository line counts by language and test status, plus `larch-logs` size breakdowns. Runs `"$PWD/scripts/larch.sh" repo size` from the repo root and passes the output through unchanged. Takes no flags.

### `/rebalance-tests`

**Arguments**: `[--kind {harness,rust,all}] [--repo owner/name] [--n-runs N] [--branch-prefix PREFIX] [--n-verify-runs N] [--n-rust-shards N] [--max-shard-wall-clock SECONDS] [--max-rust-shard-wall-clock SECONDS] [--experimental-wall-clock-override NOTE] [--compile-affinity TARGET=GROUP:SECONDS] [--workflow FILE] [--baseline-branch BRANCH] [--dry-run]`

**Source**: [`.claude/skills/rebalance-tests/SKILL.md`](../.claude/skills/rebalance-tests/SKILL.md)

Rebalance CI test harness shards, Rust coverage shards, or both from recent CI timings through
`scripts/larch.sh rebalance-tests run`. The command requires an immutable,
clean `main`, writes only selected shard artifacts, opens one PR, and verifies
exact dispatched CI runs. Harness verification fails closed on incomplete
same-run evidence, a measured slowest-shard wall-clock, or summed-runner
regression. Rust verification requires every expected matrix cell and enforces
its approved wall-clock cap. `--dry-run` performs
planning without mutation.

### `/release`

**Arguments**: `[--dry-run] [--skip-approve|-s] [--bump major|minor|patch] [--repo OWNER/REPO]`

**Source**: [`.claude/skills/release/SKILL.md`](../.claude/skills/release/SKILL.md)

Operator-run release cut for `zhupanov/larch` (`disable-model-invocation: true`; the operator must type `/release`). Gather merged PRs since the last Latest release, generate categorized notes, decide the aggregate semver bump, and open the version-candidate PR from a separate worktree, so the driver built from the pinned release source stays valid after the version bump. While that PR is in CI, a background job compiles most of the release archive's code. After candidate CI passes, `/release` verifies immutable-release policy without changing repository configuration, uses the merge queue when enabled or a protected squash merge otherwise, and waits for an observed merge. It resolves the PR's recorded post-merge `main` commit, generates a runtime projection commit with that commit as its first parent and the prior `stable` tip as its second parent (omitted when that tip is already an ancestor of the merged commit), tags the projection, creates a draft Release, builds and tests the release archive on the operator's Apple Silicon Mac, has the release workflow sign it, waits for both through `scripts/larch.sh bgjob wait`, and validates the complete allowlisted asset set and attestations. It verifies the tagged projection's first parent against the merged commit on `origin/main`, revalidates the source and projected plugin versions and assets, publishes with Latest disabled, verifies the immutable release attestation and every asset, and finally promotes that same release to Latest. Ordinary PRs use the merge queue when enabled and otherwise retain squash merge. Recovery before merge creates no tag or draft; recovery after merge resumes the same tag and Release and never cuts a second version. `--dry-run` computes and previews only. `--skip-approve` skips the confirm gate for non-empty release windows. Release notes use companion issue titles when available, fall back to PR titles, and do not read PR diffs. `--bump` overrides the computed aggregate bump type. `--repo` sets the hub repo for `gh` (default resolves via `scripts/larch.sh gh resolve-repo`, falling back to `zhupanov/larch`). Must run from a clean `main`.

## Non-skill entrypoints

### Relevant checks script

**Path**: `scripts/larch.sh checks run-relevant`

**Arguments**: `--site <site> [--tmpdir DIR] [--repo-root DIR] [--allow-skip]`

**Source**: consumer repo file at `scripts/larch.sh checks run-relevant` (larch ships a reference implementation in-tree for this repository).

Run relevant local checks through the Rust owner: changed-file `pre-commit`, bounded changed-target Clippy where Rust paths are present, and contains-pin validation. It does not run broad make targets or a full-repository agent-lint scan. Human operators run it with `scripts/larch.sh checks run-relevant --site local --tmpdir <tmpdir>`, or another site label. `/implement` and `/review` use the same CLI without spending Skill-tool tokens on the green path. The default path fails closed on structural errors; `RELEVANT_CHECKS_SKIPPED=true` is reserved for explicit `--allow-skip` test paths. **Not part of the plugin SlashCommand surface.**

### Changed-path Rust Clippy selector

**Path**: `scripts/larch.sh checks rust-clippy`

**Arguments**: `--repo-root DIR (--changed-from-git | <repository-relative-rust-path>...)`

This Rust-owned non-skill entrypoint maps changed Rust paths through locked Cargo metadata,
then runs only the affected package defaults or explicit target. It prints the
selected packages, targets, command, and `RUST_CLIPPY_HOOK_RAN=true` proof
marker on success. The normal local contract uses default features with
incremental compilation and dev/test debug information disabled; CI owns broad
all-target/all-feature checks and coverage.
