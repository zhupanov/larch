# Step 9a.1 OOS Filing Contract

**Consumer**: `/implement` policy readers that need the Step 9a.1 combine, cap, conflict, filing, recovery, and evidence contract.

**Contract**: `${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh oos file` is the live Rust filing driver. It runs before `step-8-ship.sh`. Do not reproduce this pipeline in prompt-side Bash, invoke `/issue` as a fallback, or run its internal batch verbs in sequence. The Rust #7681 Step 8 workflow routes the private-security continuation and post-checkpoint bookkeeping.

**When to load**: Read this file when composing accepted OOS or interpreting Step 9a.1 evidence. It is a behavioral reference, not an executable procedure.

## Ownership

All six OOS commands migrated by #8178 and #8179 enter through `${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh`.

| Command | Rust driver | Rust policy owner |
| --- | --- | --- |
| `oos materialize-manifest` | `crates/larch-cli/src/oos_commands.rs` | `crates/larch-core/src/issue/oos_batch.rs` and `oos_record.rs` |
| `oos issue-cap` | `crates/larch-cli/src/oos_commands.rs` | `crates/larch-core/src/issue/oos_batch.rs` |
| `oos file-conflict-deps` | `crates/larch-cli/src/oos_commands.rs` | `crates/larch-core/src/issue/oos_conflict.rs` |
| `oos disposition-gate` | `crates/larch-cli/src/oos_commands.rs` | `crates/larch-core/src/issue/oos_disposition.rs` and `oos_record.rs` |
| `oos disposition-checkpoint` | `crates/larch-cli/src/oos_commands.rs` | `crates/larch-core/src/issue/oos_disposition.rs` and `oos_record.rs` |
| `oos file` | `crates/larch-cli/src/oos_file_commands.rs` and `oos_filing_journal.rs` | `crates/larch-core/src/issue/oos_filing.rs` and `oos_compose.rs`, plus the four policy modules above |

The `oos file` driver composes the cap, conflict planner, issue creation, dependency writes, and checkpoint in process. It does not spawn the five standalone OOS verbs or call `/issue`. The standalone verbs expose the same policy owners to distinct callers and tests.

## Live route

The #7681 Step 8 workflow router in
`crates/larch-cli/src/ship_pre_driver_commands.rs` composes the verified Rust
entrypoint. `crates/larch-cli/src/main.rs` dispatches the filing command to
`oos_file_commands.rs`.

The route has one Rust command implementation and enters through the verified wrapper.

## Filing stages

### 1. Resolve accepted inputs

The driver reads accepted blocks in this fixed order:

1. `$IMPLEMENT_TMPDIR/oos-accepted-main-agent.md`
2. the design artifact
3. `$IMPLEMENT_TMPDIR/oos-accepted-review.md`

The design artifact resolves from `$DESIGN_TMPDIR/oos-accepted-design.md` when that file exists, then `$IMPLEMENT_TMPDIR/design-export/oos-accepted-design.md`, then `$IMPLEMENT_TMPDIR/oos-accepted-design.md`. Missing files are empty inputs.

External implementer `oos_observations[]` reach the main-agent artifact through the Rust `oos materialize-manifest` owner. Prompt-side code must not parse the manifest JSON.

Security-routed observations remain in `$IMPLEMENT_TMPDIR/security-oos-observations.md`. They never enter public filing. Three signals select that route: a dedicated `- **focus-area**:` field whose value begins with `security`, including a suffix such as `security-hardening`; a heading or manifest title that starts with `[security]`; and the token `focus-area=security` anywhere in the record, spaces around `=` allowed. Fenced code never selects it, and neither does the token or a whole field quoted inside inline code. Observations collapse only when their whole content is identical before redaction, so two with the same title are both kept. Private disposition follows `${CLAUDE_PLUGIN_ROOT}/docs/security/workflow-trust-and-mutations.md`.

An accepted file can also hold such a record, because implementers write it directly. The driver copies each one without a `Filed URL` to the sidecar and files the public records. The checkpoint then reports `security_sidecar_present`. Remove a disposed record from the accepted file before you clear the sidecar, or the next run keeps it again.

### 2. Recover durable evidence

`$IMPLEMENT_TMPDIR/oos-filing-journal.json` holds one receipt for each issue the run creates or tries to create: its source IDs, body part, URL, and state. The driver saves the receipt before the create, after it, and again once the label and the blocked-by links are in place. A hidden key in the issue body names the repository, run, source records, and body part.

First, the driver settles what an earlier pass left open. It looks up an uncertain create on GitHub by its key and reads the state of an uncertain close. Only an issue whose body ends with the key line counts, and two of them leave the receipt unsettled. A list that is cut off before it reaches the create settles nothing. GitHub lists a new issue with a delay, so the pass that sent a create never treats a missing one as absent. The next pass looks again before it files. When every part of an item is open, it finishes their labels and links. Otherwise it closes the parts that remain, and the records are filed again. If GitHub can't settle a receipt, the driver files nothing and returns status `unresolved_filing`.

Then the driver reads `$IMPLEMENT_TMPDIR/oos-issues-created.md`, the run-scoped `oos-issues.ndjson`, and structured `- **Filed URL**:` fields in accepted blocks. A field counts only at column zero outside code fences, so a quoted or indented one is no receipt. An issue that the journal shows as closed again is no evidence. When a record exists but cannot be read, the driver files nothing and returns status `filing_records_unreadable`.

It matches persisted evidence by filed URL or source-scoped stable ID. A normalized title matches only evidence that records no source ID. Combining and capping may bind several source IDs to one filed issue. A retry files only unmatched blocks. When only sentinel evidence survives, the driver materializes strict filed-URL evidence before the checkpoint. Evidence without a source ID stays without one, so it never covers a lost record.

The journal keeps the ID of each unfiled record until a complete issue covers it or the operator disposes of it privately after a hold. When the accepted files no longer hold such a record, the driver files what it can, does not clear the run, and returns status `accepted_records_missing` with the IDs. Restore the records and run it again.

This recovery is deterministic. The Rust filer does not invoke `/issue` semantic dedup.

### 3. Combine and cap the pending batch

The driver collapses pending blocks only when their whole content is identical, and the survivor keeps every source ID.

The driver screens before it creates anything. It holds the whole pass when:

- an accepted file leaves a code fence unclosed;
- the combine answer carries a security signal or an unclosed fence, even when the launcher failed, or cannot be read;
- before combining, the batch carries a security signal or the items the publisher reads are not its records one by one;
- a record or the combine answer opens a private-key block that never ends, because redaction would drop the text after it;
- a final title or body part carries a security signal after capping, sanitizing, and splitting.

A hold files nothing, keeps the text in `security-oos-observations.md`, and returns status `security_sidecar_present`. A flagged combine answer may omit a record, so the sidecar also keeps the batch it was made from. A rerun holds again until the sidecar is cleared. When the sidecar cannot be read or written, the driver files nothing and returns `security_hold_failed`.

The driver writes `$IMPLEMENT_TMPDIR/oos-combined.md`. For two or more pending blocks, it asks the bounded shared Codex launcher to combine related observations. Each block it sends has a `- **Source tags**: SRC_<n>` line, and the answer must name every tag exactly once. Tags can't prove that a summary kept every finding, so each combined block also carries its original records verbatim. Missing Codex, a failed launch, a missing or repeated tag, or other invalid output keeps the original batch and records a warning.

The Rust issue-cap owner then applies `OOS_ISSUES_PER_RUN_CAP` in process. Every body part counts as one issue of the cap, and no text is ever cut. The issues that earlier passes of the run completed count too, but one slot always stays, so later records can go out as one rollup. A combined batch that does not fit gives way to the original records. When those do not fit either, the driver files nothing, returns status `issue_cap_failed` with the number of issues needed, and leaves the records pending. A cap refusal fails closed before issue creation. Rollups preserve every source block and inherit `oos-correctness` priority when any source has `focus-area: correctness` or `focus-area: regression`. The driver carries the source IDs and priority of each block through the combination and the cap, so it never infers them from counts or positions.

### 4. Plan file-conflict edges

The shared Rust conflict owner parses the post-cap batch and writes `$IMPLEMENT_TMPDIR/oos-intra-batch-deps.tsv`. A lower 1-based batch index blocks a higher index when their file ranges overlap under the inclusive rule.

A non-empty plan controls typed creation order and blocker writes. An empty plan adds no intra-batch edge. If conflict-cap validation, conflict parsing, or dependency-file output fails, the driver records a warning and a `Tool Failures` entry, removes unusable output when required, and continues without deterministic conflict edges. The separate per-run issue cap fails closed before issue creation. The driver does not invoke an LLM dependency fallback.

### 5. Create and wire issues

The Rust `FilingGateway` probes the tracking issue before filing. Each item is sanitized through `larch_core::issue::oos_batch::sanitize_public_text`, parsed through the shared issue-input owner, and created through the typed Rust issue-mutation path. The driver then verifies the tracking-issue and intra-batch blocked-by relationships.

The process is automatic. Do not ask the operator for confirmation, call `/issue`, or reconstruct `--intra-batch-deps-file` arguments in prompt prose.

Partial failures preserve verified prior evidence. An issue created during the current pass is closed when its required dependency write or priority-label application cannot be completed. An item in several parts covers its records only when every part is complete. When one part fails, the driver closes them all. It saves each close in the journal first, and closes nothing that it can't save. Successful items from an earlier pass remain intact. The failure payload lists only complete issues under `urls`, including those of earlier passes. It lists closed ones under `withdrawn_urls`, and ones that may still be open under `unresolved_urls`. Mixed priority-label failures retain verified non-priority results and return a non-zero status with exact counters.

### 6. Persist evidence and checkpoint

The driver records verified filed results in the sentinel and run-scoped `oos-issues.ndjson` before it evaluates disposition. It appends only rows for issues or source IDs the batch does not name yet, so the run's rejection rows stay. It creates the batch even when there is no row to add. When either write fails, it returns status `filing_record_failed` with the cause and the URLs. A failed or interrupted checkpoint may therefore leave provisional filing evidence for a safe retry. That evidence alone does not prove Step 9a.1 completion. While the journal holds incomplete, withdrawn, or unresolved work, no filed URL clears the checkpoint.

The driver composes the Rust disposition checkpoint in process. On a normal zero result, it writes `run-statistics.md` and stamps `steps_ran.step9a1`. A private security sidecar returns its distinct pending status and leaves the workflow on the #7681 continuation. The Rust Step 8 router clears `OOS_PENDING` only after the later checkpoint and its bookkeeping succeed.

## Carve-outs

- `forked_target=true`: create no public OOS issue. Record synthetic `skipped://oos/<N>` disposition evidence in the run batch once for each record, leave the sentinel alone, run the checkpoint, and preserve the accepted observations for final reporting.
- `repo_unavailable=true`: create no public OOS issue. Record the skipped disposition in the run evidence.
- Non-empty `security-oos-observations.md`: use the private security process. Never file its content through this pipeline.

## Sentinel format

`oos-issues-created.md` is a Markdown table consumed as loose disposition evidence:

| OOS title | Issue | URL |
| --- | --- | --- |
| Example OOS title | #123 | https://…/issues/&lt;n&gt; |

- **Filed**: &lt;N&gt;

Each persisted row carries one verified created or recovered issue URL. The URL must contain a literal `https://…/issues/<n>` token so the Rust gate can count it.

## Focused tests

```text
cargo test --locked --package larch-cli --bin larch oos_file_commands::tests
cargo test --locked --package larch-cli --bin larch oos_commands::tests
cargo test --locked --package larch-core --lib issue::oos_
make oos-disposition-gate-bash-harness
```
