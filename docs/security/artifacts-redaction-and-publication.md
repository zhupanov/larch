# Artifacts, Redaction, and Publication

This document is the canonical security reference for larch artifacts,
redaction, diagnostics, secret scanning, retention, and publication. Root
[`SECURITY.md`](../../SECURITY.md) keeps the public summary. [Larch Run
Logs](../run-logs.md) owns the detailed archive-selection and batch contracts.

The rules here classify data by where it may go. Redaction and scanning are
backstops. They do not decide whether content is safe to publish.

## Confidentiality and Publication Classes

| Class | Examples | Rule |
|-------|----------|------|
| Private session state | Prompts, model output, raw transcripts and event streams, state envs, retry metadata, raw stdout and stderr, agent sidecars, caches, and temporary files | Keep under the owning session or temporary root. Do not commit or publish unless a named publisher selects and sanitizes the content. |
| Model-facing data | Repository and GitHub content, plans, findings, diagnostics, tool output, and delegated-agent input or output | Treat as untrusted and session-private by default. Model access does not make the content public or safe to publish. |
| Operator-visible diagnostics | Terminal errors, bounded stderr tails, statusline breadcrumbs, debug reports, and local fallback reports | Show only the bounded and redacted form supplied by the owning renderer. Do not paste raw diagnostics into a public issue or PR. |
| Published run logs | Registered batches, round artifacts, summaries, transcripts, and quiet-log breadcrumbs | Filter, trim, redact, and scrub before archive publication. Treat the result as sensitive and grant access only through the configured storage provider. |
| Public GitHub content | Issue and PR bodies, comments, diagrams, research reports, failure reports, and tracking summaries | Treat publication as irreversible. Apply content allowlists, bounds, and redaction, then make a separate human or workflow classification that the content is safe for the target repository. |
| Run-log archives and remote objects | Deterministic archives and object-store copies of a sanitized run tree | Preserve the sanitized run tree's confidentiality class. Archive transport does not make the content public or less sensitive. |

Session-private means private from publication, not private from the local
operating-system user. A process running as the same user may read or replace
session files, environment variables, caches, and temporary files. Larch path,
type, containment, and symlink checks reduce accidental or cross-root writes;
they do not create a same-user confidentiality boundary.

The Rust-owned Claude subprocess and review launchers validate prompt and
context inputs against their allowed roots, then supply the rendered prompt as
a confined regular-file stdin. The shared external-process adapter revalidates
those input and output files at open time and uses no-follow opens where the
platform supports them. Launcher outputs and diagnostic sidecars remain
session-private artifacts with private creation modes where supported. These checks reduce
accidental cross-root writes and symlink substitution; they do not turn vendor
input or output into a publication-safe artifact.

Review-and-fix coder prompts keep temporary helpers under the session root.
The shared repair stage selector excludes scratch-looking paths from repair
commits, records each exclusion as a warning, and leaves each excluded change
out of the repair commit. The selector recognizes `.tmp-*`, `.tmp_*`,
`*.orig`, and `*.rej` paths, including content below a scratch-named directory.

The Rust-owned `voting scoreboard` treats its caller-selected output as a
local private artifact. It rejects replaceable symlinks in the output path
before creating missing parents, confines that creation below the nearest
existing directory, and publishes the final file by private atomic replacement.
This writer does not redact scoreboard content or authorize public publication.

## Redaction and Secret Scanning

### Redaction invariants

The four public redaction commands are Rust-owned and enter through
`scripts/larch.sh redact`: `secrets`, `tmpdir-paths`, `scrub-log-secrets`, and
`scrub-submodule-paths`. Their command boundary lives in
`crates/larch-cli/src/redact_commands.rs`; pure redaction and finding filtering
live in `crates/larch-core/src/redaction.rs`. The submodule command uses only the
closed typed `GitCli::submodule(SubmoduleRequest::Foreach)` adapter, rejects a
symlinked `.gitmodules`, and ignores entries that are not safe non-empty Git
paths. `review-and-fix` reuses the same pure finding filter. These Rust modules
are the sole redaction implementation.

Redaction state, scrubbed finding output, and audit-log writes reject symlinked
or multiply linked targets and publish by confined atomic replacement. New
state and finding artifacts use private mode `0600`; in-place log scrubbing
preserves the existing ordinary permission mode. Missing streaming state starts
clean; unsafe, unreadable, or malformed existing state fails closed before any
redacted output is emitted. Directory scrubbing skips symlinks,
non-regular files, unreadable files, and non-UTF-8 files, then rescans every
changed payload before publication. Rust egress paths use `larch_core::SafeText`
for human output, machine output, breadcrumbs, and journal fields. `SafeText`
redacts known path, token, and PEM families, then withholds a value when a
recognized secret survives its rescan. Contract writers also reject line
breaks before writing line-oriented records.

Run-log batch payloads and `--redact` failure bodies are redacted by the Rust
owner, `larch_core::redact_run_log_payload`, because `run-log write`, `append`,
`write-round`, and `append-failure` are Rust-owned. It scrubs session and
operator paths and then every secret family the Rust redactor knows, which is a
superset of the families the retired Python owner scrubbed on this path: Slack,
Google API, Stripe live, and GitLab tokens are now removed from published batch
payloads in addition to the Anthropic/OpenAI, GitHub, AWS, JWT, Cursor, and PEM
families. An operator path is one under a user's directory in `/Users` or
`/home`, whatever ends its first name there: a `/`, white space, closing
punctuation, a backtick, a quote, or the end of the text. One form stays as it
is: a JSON string that is one path with a `}` inside its name, ending in `"}`. Debate batches additionally refuse, rather than redact, a recognized
session-tmpdir pointer, including one that appears only inside decoded JSON.

Before content crosses into a committed or public artifact, the owning
publisher must:

1. Minimize the captured content and select only fields needed by the consumer.
2. Remove session and system temporary paths where the surface requires it.
3. Redact recognized secret families.
4. Fail closed when the redactor cannot run, reports an error, or cannot prove
   that a detected secret is absent. Public captured-error helpers also fail
   closed on their safety-truncation marker.
5. Warn the operator to rotate a credential that was detected and scrubbed.

A successful scrub does not prove that publication is safe. It proves only
that the configured patterns did not leave a recognized secret in the checked
content. A detected credential was already present in the session and may have
reached another local artifact before the scrub.

### Redaction limits

Pattern-based redaction may miss:

- unknown credential formats and partial token fragments;
- private infrastructure identifiers, internal hostnames, and internal URLs;
- personal data and other identifying information;
- proprietary repository content and private architecture details;
- vulnerability details and security-sensitive findings;
- domain-specific sensitive content that has no general token pattern.

It may also over-redact benign text. Minimize external text before redaction,
and review the sanitized result for the destination. Never use a clean redactor
or scanner result as a content-classification decision.

### Secret-scanning layers

Larch uses three distinct scanner layers:

1. **Manual local working-tree scan**. The manual pre-commit stage runs
   `scripts/larch.sh lint gitleaks --mode working-tree`. The Rust command
   verifies the pinned Gitleaks release archive, extracted binary, and reported
   version, then runs with the repository `.gitleaks.toml`. `--no-git` and
   `pass_filenames: false` keep the scan on the full working tree. Select it
   explicitly with `pre-commit run --hook-stage manual --all-files`; it is not
   part of the default commit hook or changed-file relevant checks.
2. **CI working-tree and history scan**. The `gitleaks` CI job uses a
   workflow-local installer for the same pinned scanner release, avoiding a
   full `larch-cli` build. It verifies the archive, extracted binary, cache
   entry, and reported version before executing the scanner by absolute path in
   a minimal credential-free environment.
   It scans the working tree with `--no-git`, and every commit that the PR adds
   with its parents available. A secret that a later commit removes is still
   found, also when only a merge commit added it: for a merge the scan reads the
   difference from the merge that git makes of the same two parents, and for one
   of three or more parents the difference from the first. The scan fails when
   Gitleaks reports that Git failed. This is the enforced backstop for the
   opt-in local scan.
3. **CI live-credential verification**. The `trufflehog` job pins the action to
   an immutable commit and pins its Docker version. `--only-verified` reports
   credentials that authenticate against a live provider. It does not replace
   pattern scanning because revoked, synthetic, or otherwise unverifiable
   token-shaped values may still be sensitive. TruffleHog reads no difference
   of a merge commit and has no option for it, so it misses what only a merge
   adds. The Gitleaks history scan covers that, within its rules.
4. **Full scan after each merge**. A push to `main` runs both scanners over the
   whole history of `main`, so a new rule or detector finds an old secret too.
   `.gitleaksignore` holds the old findings that were judged harmless. Each
   entry names one line of one file in one commit, so it hides nothing that a
   later commit adds. Judge a new finding before you list it, and revoke a real
   secret instead.

The local Rust wrapper and CI installer both pin Gitleaks `v8.30.1`.
TruffleHog currently pins the action commit corresponding to `v3.100.1` and
sets `version: 3.100.1`. Scanner or checksum drift fails closed. Both Gitleaks
paths execute the verified cache file by its absolute path, rather than
resolving a scanner from `PATH`; the child retains its normal `PATH` only so
Gitleaks can invoke Git for bounded history scans. The CI installer rechecks
the cache before each scan and allows cache publication only after a successful
trusted-main run.

The `.gitleaks.toml` path allowlist still creates pattern-scan blind spots. It
covers the config itself, named residual-script and skill fixtures, one Rust
parity golden that preserves a synthetic PEM marker to verify fail-closed log
rescanning, and build output that legitimately contains synthetic token shapes.
Keep test values obviously fake.
The independent verified scan remains necessary, but it does not fill every
allowlist or pattern gap.

The ignored `target/` directory may contain dependency-owned key fixtures in
compiled metadata. Authored source and high-churn documentation are not
blanket-allowlisted; Gitleaks scans them locally and in CI. Remote archives are
not fetched into CI. Contributors should use short token prefixes such as
`ghp_`, or explicit placeholders such as `<REDACTED-TOKEN>`.

The larch-owned pre-publication scrubber is the primary recognized-secret defense for
published run logs. It covers token families, including selected Cursor key
families, that the pinned Gitleaks rules may not recognize. Gitleaks and
TruffleHog remain independent backstops, not substitutes for that scrubber.

## Private Session State and Retention

Session roots under `${XDG_CACHE_HOME:-$HOME/.cache}/larch/sessions/`, the
system temporary directory, and matching `/tmp` paths may contain prompts,
raw model and tool output, issue content, paths, credentials in child process
environments, and raw retry metadata. Examples include:

- `*.events.jsonl`, raw agent transcripts, prompts, and launch stdout or stderr;
- `.meta` files with `CMD_JSON`, JSON response envelopes, and retry sidecars;
- bgjob result envs, daemon-status sidecars, logs, registry state, and
  completion sentinels;
- in-loop token, timing, and transcript refresh sidecars;
- CI, lint, design-publish, and vendor diagnostic carriers;
- session envs, finalize state, plugin-root state, and timing ledgers.

These files support routing, retries, and operator diagnosis. They are not
stable published batches. A publisher may copy a bounded, registered,
sanitized projection into a published artifact. The raw source remains
session-private.

Stall-recovery pending-clear markers and attempt-ledger companion locks are
also private session artifacts. A pending marker is transition evidence, not a
completed-clear signal or a public wire file: classification and outcome readers
refuse it until the clear transaction verifies and removes it. Neither the
marker nor a lock may be copied into a report, run-log batch, issue, or PR.
Their only purpose is to make interrupted local recovery recognizable and to
preserve every successful private retry record.

Rust-owned background-job completion is a confined transaction, not a result
file followed by best-effort markers. Before publishing any observable output,
the daemon privately stages the exact result-envelope bytes and records a
descriptor with their digest and the complete ordered sentinel set, including
an explicit zero-sentinel declaration. Readers treat a result as terminal only
after that descriptor is committed, the digest matches, and every declared
sentinel is a confined regular non-symlink file. If publication is interrupted,
recovery first proves the worker group absent, then replays the staged bytes and
declared set; it never infers a terminal result from a partial file set. Direct
and adapted merge-result paths must be absolute, below the owning session root,
and have a regular non-symlink leaf and full parent chain at launch. The daemon
revalidates and opens the merge envelope without following symlinks when it
consumes it.

`session setup` is Rust-owned in
`crates/larch-cli/src/session_setup_commands.rs`. It reads the allowlisted
caller-env handoff before preflight, so malformed wire input cannot trigger a
Git mutation. Its session directory is created through the shared
`TemporaryRoot` and `SecureTempDir` adapters: prefixes cannot escape the
session root, creation is private where the platform supports it, and the
directory is revalidated before it becomes durable. It retains the confined
`.larch-session-setup` uncommitted marker and `SecureTempDir` cleanup ownership
until the complete ordered stdout result envelope has been written and flushed.
One atomic ownership-transfer decision races cancellation against the actual
stdout write, flush, and commit boundary. A `SIGINT` or `SIGTERM` that wins
before transfer returns the controlled cancellation result and closes the
private directory, even if it arrived while the envelope writer was active. A
signal after transfer does not retract a session whose complete envelope the
caller can already own. Setup then writes the confined keepalive, persists the
directory, and removes the marker. The marker binds `OWNER_PID` to the
normalized process start time and its kernel birth identity, which alone tells
whether a live PID is still the owner. Recovery retains an unverifiable or matching
live owner, reclaims a missing or mismatched upgraded owner, and treats a
marker with no birth identity as stale only when its PID is absent. An uncatchable termination before transfer leaves that confined marker
for the next cleanup pass. The session identity is a confined pre-publication
write, so an identity-write failure also closes the owned temporary directory
rather than leaving a partial committed session state.

Rust-owned `bootstrap invoke` completes its Step 0 continuation in
`crates/larch-cli/src/implement_bootstrap_continuation.rs`. Continuation-owned
session and preflight inputs are opened through canonical, no-follow confined
paths; symlinked or non-regular routing, plan, sentinel, and lease-evidence
files are refused rather than followed. Tracking-lease body snapshots are
removed through the same confinement boundary after verification, including on
the failure path. The Rust `issue governance-gate` machine envelope
validates its caller-supplied repository root and body-file boundary before
evaluating the canonical governance policy. Rust `plan-receipt refresh`
validates its issue, repository root, preflight plan/snapshot, prior receipt,
and base SHA; it uses the
protected issue-mutation owner and accepts a refresh only after exact receipt
read-back. Its bounded path-only scope-drift artifact JSON-quotes every
name-status row before redaction, and Step 0 validates then appends it once to
the `Warnings` ledger. The `/implement` caller may invoke that mutation only
after its bounded semantic-materiality probe clears sole scope drift.

External CLI credentials may enter a child process environment. A live
`OPENAI_API_KEY` stays out of larch-owned argv and copied config, but same-user
or host-level process inspection can still observe the child environment. On
Darwin, shared Cursor launchers may pre-read a readable keychain token and
export it to the child when `CURSOR_API_KEY` is unset, so leaving that variable
unset does not guarantee zero environment-secret propagation. Raw vendor
stderr and event streams may also contain upstream authentication diagnostics.
Operators who require no environment-secret propagation should avoid those
lanes or remove the readable credential source. See
[Configuration and Permissions](../configuration-and-permissions.md) for the
current launcher and authentication settings.

`/implement-epic`'s reviewer probe (`larch implement-epic reviewers`) uses the
same Codex home and Cursor credential session as `agent check-reviewers` and
passes no `OPENAI_API_KEY` to any child. When a CLI is unavailable, its reason
quotes at most one line of the CLI's output, with terminal codes removed and
recognized secrets redacted, on stdout and in the run's `reviewers.log`.

Rust-owned `cleanup run` removes stale session-cache and temporary entries by
age and bounded nested-activity checks. `LARCH_CLEANUP_RETENTION_DAYS`
controls the retention window. Before a sweep it protects directories named by
the current session environment and by current session pointers, so a live
session is retained even when its top-level timestamp is old. The authoritative
PID-keyed pointers remain under `$HOME/.cache/larch/sessions/` even when XDG
redirects session artifacts. Pointer publication, pointer reaping, and the
final recursive-removal decision share a confined advisory activity lock. At
that final decision cleanup re-reads the current pointers and revalidates the
root, target shape, age, and nested activity while holding the lease; an
unreadable pointer or unavailable lease skips age-based removal rather than
risking a concurrent activation or resume. What goes, what stays and what is
told of it is in
[Workflow trust and mutations](workflow-trust-and-mutations.md). A prior crash can also leave a
private, uncommitted setup marker: cleanup recovers at any age only a direct,
confined non-symlinked directory below an approved session root whose recorded
setup owner is proven stale, and only past the same checks as the age-based
removal. Malformed markers, uncertain owner liveness, live
setups, and committed sessions are retained. Implement-tempdir discovery also
requires a direct non-symlinked candidate and non-symlinked sentinel and
keepalive components below a supplied root; it never follows those routing
files outside the root. Cleanup may unlink only a dangling design-session
pointer, and reaps a stale implement pointer only when it is a regular file.
Matching loose temporary files do not receive nested-directory activity
protection. Deletion is permanent and does not redact first. A failed directory
activity scan skips that directory, while a failed top-level enumeration skips
that pass. See
[Configuration and Permissions](../configuration-and-permissions.md) for the
operator setting and [Larch Run Logs](../run-logs.md#retention) for run-log
retention.

The Rust-owned audit verb behind the opt-in `scripts/audit-edit-write.sh`
developer shim is intentionally unredacted. It accepts only object JSON and
refuses symlinked, multiply linked, or non-regular audit paths, but its
gitignored JSONL can still contain file paths, file contents, credentials,
personal data, and proprietary code. It has no automatic retention. Never
commit or publish it, and clear it after debugging. The Claude
`--debug-file` log can expose settings paths, plugin paths, MCP server URLs, and
permission data. Review and redact that log before sharing it. See
[Developer Hook Audit](../dev-hook-audit.md) and the
[configuration evidence-handling rules](../configuration-and-permissions.md#evidence-handling).

## Operator-Visible Diagnostics

Operator visibility does not authorize publication. Diagnostic renderers
should expose fixed classifications and bounded context instead of raw vendor,
subprocess, GitHub, or repository text.

Shell error helpers are not a general redaction boundary. Some print only
fixed maintainer-controlled text, while call sites that surface untrusted
external text must invoke the owning redactor first. Do not pass raw vendor,
GitHub, repository, or subprocess content to a plain `larch_err` wrapper.

Implement Step 0 lease failures preserve the verified-larch child's bounded
stdout and stderr in the session-private tracking diagnostic. The tracking
bail owner redacts the complete composed diagnostic before writing it under
the session root; it never writes the raw child streams directly.

Failed Codex, Cursor, and Claude launches may expose a bounded stderr tail.
`LARCH_FAILED_AGENT_STDERR_TAIL_LINES` controls the line limit and `0` disables
the tail. The default is 30 lines. After line limiting, the tail passes through
temporary-path and secret redaction, then a 5120-byte cap. Successful launches
remove stale tail sidecars. Batch collection deduplicates repeated root-cause
tails.

Bgjob DEAD recovery may expose `DAEMON_EXIT`, `DAEMON_SIGNAL`, `STDOUT_TAIL`,
and `STDERR_TAIL`. The exit and signal fields are mutually exclusive and come
from a confined supervisor sidecar whose daemon PID must match the durable
registry identity. Empty fields mean the evidence was unavailable. Each stream
tail retains at most 4096 bytes from its confined regular log. The reader may
inspect one preceding byte to prove an exact line boundary. When earlier bytes
were omitted and that boundary is not proven, the renderer drops the leading
partial line and adds an explicit omission marker. It then applies the shared
temporary-path and secret redactor and escapes line breaks before emitting the
`KEY=value` row. The raw logs and status sidecar remain private session state.

The Rust-owned `agent compose-collector-failure-log` command reads its local
reviewer and stderr sidecars through `larch_adapters::vendor_diagnostics`,
uses the same bounded-tail renderer for stderr carriers, applies the shared
core redactor to the complete composed body, and atomically writes the result
with private mode `0600`. Its output remains session-private; it is not a
public-report publisher.

Per-slot `*.failure-diag` files combine bounded diagnostic sources for local
recovery. They remain session-private. Implement Step 18 terminal snapshot
preparation redacts their selected content into
`vendor-failure-diagnostics.txt`, which becomes a published run-log batch. The
per-slot byte cap is owned by `vendor_failure_diag_byte_cap`. The composed batch
has no second aggregate cap, so the slot cap and registered-slot set bound its
inputs. Paths that do not reach terminalization and research validation runs
keep these diagnostics local.

CI and lint repair surfaces pass only bounded, redacted evidence to delegated
fixers. Design and ship diagnostics persist raw captures only in the session
root. Trusted result envs contain fixed state and classification tokens, not
tracebacks or subprocess bodies. When a public fallback report is allowed, the
report renderer applies the public field contract described below.

Clone-local statusline breadcrumbs are operator diagnostics stored under
`~/.cache/larch/progress/`. Their one-line events avoid URLs and use GitHub
numbers. They are not the published breadcrumb stream and are not public
reports. Rust exclusively owns their pointer, breadcrumb, stale-state, and
persisted-identity behavior. See [Progress reporting](../progress-reporting.md).

## Run Logs and Breadcrumbs

Published run-log archives are durable object-store artifacts. They may contain
plans, findings, summaries, transcripts, failure evidence, and model output
after sanitization. Treat them as sensitive even when every redaction and
scanner passes. Current workflows do not store run logs in Git.

Cloud run-log retention is append-only. No shipped runtime deletes or slims
remote archive content, creates a run-log Git branch, commit, push, or pull
request, or configures remote lifecycle expiration. The local,
operator-only `run-log cleanup-implement-logs` command is the narrow exception:
it may remove only redundant files inside a manifest-accepted, completed local
implement run. A present durability marker must be committed, and publication
configured runs require that marker. It never deletes a run directory, archive,
cache entry, or external path. There is no remote deletion exception.

Calibration replay treats synchronized run logs and committed calibration
fixtures as read-only evidence. Its Rust owner validates manifest bindings and
resolved input containment before dispatch, confines ballots and reconstructed
ledgers to a separate work directory, and refuses unsafe write targets. Replay
dispatch also forces calibration feedback off so a replay cannot feed its own
result back into the synchronized corpus.

The one-time migration that created the tool-first copies completed on
2026-07-24. Its command has been removed, so no shipped command has authority
to run it. The
[operational record](../run-log-layout-migration-2026-07-24.md) is history. The
old prefixes served as rollback evidence until issue #7957 deleted them on
2026-12-01. That cleanup's command and its deletion authority have been removed
too. Its [operational record](../run-log-old-prefix-cleanup-2026-12-01.md) is
history.

The shared Rust run lifecycle, reached only through `scripts/larch.sh`, is the
sole terminal archive publisher. Specialized
design, implement, and review owners may select and stage richer artifacts, but
they hand that one staging tree to the shared terminal boundary. That boundary
enforces these security invariants:

- select only registered batches and documented directory artifacts;
- exclude raw prompt-bearing event streams, retry-only output, unregistered
  diagnostic carriers, and redundant GitHub snapshots;
- trim `CMD_JSON` from selected `.meta` files and remove the top-level
  `.result` from selected agent JSON before archiving round artifacts;
- reject unsafe roots, symlinks, hardlinks where prohibited, special files,
  path escape, and a failed trim or redaction;
- redact temporary paths and recognized secrets in every selected artifact;
- scrub the complete staged run tree immediately before each flush;
- record or fail on missing required artifacts according to the run-log
  completeness contract.

Raw Codex event streams, plan-review transcripts, render prompts, launch
stderr, collector stderr, retry carriers, and session sentinels remain private
unless the run-log selection contract names a sanitized derivative. Pause
snapshots may retain the top-level completion sentinels needed for resume
provenance. Design publication applies its allowlist by basename at every
copied depth and rejects an unsafe or untrimmed artifact instead of copying it.

The complete selection rules, per-round allowlists, batch schemas, and
retention rules live in [Larch Run Logs](../run-logs.md),
[Run-log CLI contract](../run-log-cli.md), and
[Run-log batch registry](../run-log-batches.md). Those documents describe what
is published. This document owns why every transition must stay filtered,
bounded, and fail-closed.

### Durable debate-record invariant

The four debate batches (`debate-round-ledger`, `debate-proposal`,
`debate-stalemate-tally`, `debate-participants`) reject recognized
session-tmpdir pointers before redaction or persistence. The matcher is
session-tmpdir-specific: it does not reject operator-repository paths, and it
does not replace existing redaction of valid operator-repository paths,
secrets, or other sensitive content in accepted payloads. JSON debate batches
also inspect decoded object keys and string values so escaped session paths
cannot bypass the guard. Batch contracts and write/append mechanics live in
[Run-log batch registry](../run-log-batches.md#debate-record-batches).

The debate orchestrator redacts the automated stalemate tally and synthesized
proposal before it calls the batch writer. Dispatcher paths, vendor output
paths, and publication-handoff paths remain local control data and are not
embedded in either durable batch.

The source metadata, redacted subject, per-slot turn prompts, raw vendor
ledgers, Claude input files, operator-decision TSV, and publication handoffs
remain ephemeral session artifacts. They can contain public issue text,
repository evidence, or model output that is still sensitive in aggregate.
They are never copied into a public comment or selected as a run-log batch.
Normal success removes the debate scratch tree. Failed runs retain it only for
local diagnosis and then fall under the bounded session-retention cleanup.

### Breadcrumb security invariants

Session `breadcrumbs/` directories are publication hints, not content roots.
The run-log publisher selects only session-root quiet logs with accepted
basenames. Legacy stream files and monitor sidecars stay local. Every selected
quiet log must remain within the active session root, be a regular non-symlink
file, and satisfy the hardlink and basename checks.

Each quiet log passes independently through sensitive-path and secret
redaction. The publisher concatenates the sanitized files into one
`larch-logs/<skill>/<run-id>/breadcrumbs/quiet.log` through a staging directory
and atomic promotion. Any enforced validation or redaction failure rejects the
whole publication and leaves the prior destination unchanged. Missing sources
and documented non-matching files are no-op or skip cases, not permission to
publish a broader set.

The exact source resolution, accepted basename, enforced-reject, and
silent-skip rules live under
[Larch Run Logs: breadcrumbs](../run-logs.md#breadcrumbs).

### Archives and remote copies

A run-log archive contains a deterministic representation of an already
sanitized run tree. It is made from a private copy of the tree, which is
scrubbed after it was copied, so an entry that a process adds meanwhile is
redacted or not in it. A file of the copy that can't be read or scrubbed stops
the publication. Materialization validates identity, paths, types, sizes,
digests, expansion, and collision limits before atomic promotion. Remote writes
are create-only and identity-checked. Retained retry state and local archive
caches remain private operator state. Moving an archive to object storage does
not broaden who should receive it.

This boundary applies to every public, alias, internal child, and dev-only skill
when publication is enabled. A durable lifecycle context binds the selected
staging root to one repository, publication mode and reason, derived client
repository, skill, and run ID. Enabled contexts also pin the canonical tool
repository URI and storage-origin ID. A config, environment, Git-origin, or
storage-origin change before enabled publication fails closed. Disabled
contexts instead pin a repository-root-derived local namespace digest. They
never carry a fake provider or URI, and adding configuration later does not
enable publication for that run. Parent-child metadata identifies run
relationships but does not change the classification or publication mode.

`scripts/larch.sh run-log sync` treats the remote inventory and downloaded archives
as untrusted. It accepts only the exact `run-logs/<skill>/<run-id>.tar.gz`
layout, rejects invalid or colliding local names, checks listed and downloaded
sizes, and routes content through bounded materialization under the publisher's
per-run lock. It does not replace a valid cache entry. Repair quarantines an
invalid entry, restores it on failure, and removes stale private transfer and
repair state under the same lock. See
[Run-log archive format](../run-log-archive.md).

Normal synchronization rejects manifest-less archives and never loads a legacy
migration descriptor or inventory. The legacy parser has been removed.

Corpus-derived evidence in a public run-log audit may record only
`INVENTORY_SHA256`, aggregate sync counters, and fixed outcome tokens. It must
not record `CORPUS_ROOT`, archive names, archive contents, provider diagnostics,
or credentials.

Mutable analyzer state is not an archive and never appears under `run-logs/`.
It stays under the private, client-repository and storage-origin-bound XDG state
home with owner-scoped paths, `0600` files, atomic replacement, per-file locks,
and stale-writer detection. Provider, bucket, prefix, tool, or repository
changes cannot reuse another origin's cache, locks, pending publication, or
analyzer state. Treat its ledgers, retry bundles, and generated reports as
untrusted private operator state. See [Analyzer state](../analysis-state.md).

The Rust-owned `token measure-*` commands synchronize through the same run-log
boundary, skip symlinked corpus entries and report inputs, and publish only to
their fixed owner plus validated date filename under that analyzer-state tree.
They do not write into the synchronized corpus or the consumer repository.

`/design` and standalone `/review` resolve storage before session work.
Enabled storage runs the exact prefix-scoped preflight and preserves the
existing design allowlists, review round artifacts, breadcrumbs, completeness
checks, and secret scrub before publishing
`run-logs/<skill>/<run-id>.tar.gz`. A failure returns nonzero and retains a
content-pinned pending archive; retry publishes that exact content even if the
live staging tree changed. Enabled success requires both the immutable remote
object and the verified unpacked cache. A completeness failure leaves the
manifest non-terminal, so a corrected terminal outcome can replace only the
owner-generated provisional final report. Terminal-summary wrappers retain raw
child stderr locally and expose at most one bounded, redacted diagnostic.

A retryable `/design` Step 5c plan-block or receipt-write failure passes its
selected artifacts through the same copy-time tmpdir-path redaction and secret
scrub as terminal publication. The sanitized snapshot stays in local lifecycle
staging. This path leaves the manifest in progress, creates no remote object or
cache entry, and records no terminal outcome. A later successful tail performs
the single create-only publication for that run ID.

Disabled storage skips provider construction, archive creation, upload,
verification, cache promotion, and pending state. Local staging and
bookkeeping remain active until terminalization, which writes universal
terminal artifacts, applies the same redaction and secret scrub as enabled
publication, copies the result to a private directory under the user's state
directory, and removes the staged run and context. A failed scrub keeps
nothing there. Larch neither uploads nor deletes the kept logs. Errors retain
diagnostic state. `/design` cross-session pause and resume require a verified published
cache, so pause rejects disabled storage before it writes a GitHub marker. The
Rust pause owner resolves the marker's run identity to the provider-scoped
materialized cache and verifies its archive manifest before reading it. Resume
then stages validated regular files beneath a private directory inside the
validated design root, rejects symlink or non-regular destinations, and
installs the complete snapshot — including `.completed/` — before clearing the
marker. A missing, incomplete, or unsafe snapshot leaves the marker intact for
retry; a permanent marker or manifest binding failure clears the stale marker.
Neither mode creates log branches, commits, pushes, pull requests, or merges.

For `/implement`, intermediate writes, appends, refreshes, and checkpoints
update only the session staging tree. Step 18 closes the ledgers, rebuilds the
complete terminal snapshot, recaptures the transcript whenever a source is
configured, and performs the final execution-issues append. Enabled mode
validates completeness and scrubs the full tree before creating the archive.
Disabled mode scrubs the same tree, keeps it on this machine, and reports
`RUN_LOG_PUBLICATION=skipped-disabled` and `KEPT_LOG_DIR`; explicit `--no-logs-commit` reports
`skipped-suppressed`. A snapshot, identity, upload, or cache-verification
failure returns nonzero, does not authorize Step 19 cleanup, and retains the
session plus any content-pinned pending archive for retry. Step 19 requires the
terminalization record and performs no log writes.

## Public GitHub Publication

GitHub publication is a separate security boundary from run-log storage.
Storage-provider access determines who can read archived logs. Issue and PR
content may target another repository or a public upstream project. Never infer
that content safe for one boundary is safe for the other.

Outbound bodies should be composed from fixed templates and allowlisted fields,
then bounded, redacted for temporary paths and secrets, and validated before
the network call. Captured `gh` or delegated-helper stderr must use the
fail-closed error redactor. If the redactor is absent, fails, or emits its
safety-truncation marker, publish no original stderr bytes and return a fixed
token-free diagnostic.

### Pull requests, tracking issues, and comments

PR bodies embed only sanitized diagrams or placeholders and pass through the
PR creation redactor before the typed GitHub mutation. Tracking issues carry slim,
marker-keyed summaries that name the provider, skill, and run ID when an
archive exists. Full run payloads live in remote archives, not issue comments.
When storage is disabled, public summaries state that no archive was published
instead of naming provider `unknown` or a fake location. Tracking title, body,
and comment writes redact paths and secrets before GitHub receives them.

The `larch:diagrams` publisher accepts source files from approved temporary
roots unless the operator explicitly allows another path. It validates the
repository identifier, sanitizes new Mermaid sections, preserves existing
sections only under the documented joint-comment contract, and redacts the
composed comment. The Rust owner in
`crates/larch-cli/src/diagram_commands.rs` authorizes the mutation through the
typed GitHub service and verifies the exact comment after mutation. It has no
`gh api` fallback. Diagram labels should omit private paths, hosts, and
secret-adjacent identifiers. A public or stale marker comment can remain until
a later full replacement, so the marker is not author provenance.

Issue-anchored plan and clarification writers validate issue and repository
identifiers, redact outbound bodies, confine temporary files, and redact errors.
Fetched issue and comment content remains untrusted data. These helpers do not
replace repository permissions, branch protection, or editorial review.

### Debate proposals

`/debate` publishes only the redacted synthesized proposal, a deterministic
source backlink, a fixed round-status digest, and fixed marker-keyed source
comments. Proposal filing uses `/issue`, so title and body secret redaction and
creation read-back remain in force. Round comments may name slots and stable
drop classes but never quote ledger reasons, prompts, paths, or raw output.

The source title mutation is separate from content publication. A typed owner
re-reads the issue before every start, finish, or restore transition and
verifies the title after a write. The proposal forward link and backward link
must verify before `[DEBATED]` is applied. An aborted run upserts one fixed
sanitized comment and restores the original title only when the live title is
still the exact debate-owned value.

### Research reports

`/research` publishes the full report and token-spend metadata to a GitHub issue
after a successful user-facing run unless `--no-issue` is set. Intermediate
`scripts/larch.sh eval research` calls pass `--no-issue`. Reports can contain
private architecture, vulnerability analysis, internal infrastructure
references, personal data, or domain-specific sensitive content that pattern
redaction cannot recognize. Use `--no-issue` whenever the report has not been
classified as safe for the target repository.

### Cross-repository failure reports

Consumer and forked runs may publish failure reports to the upstream larch
repository under the operator's GitHub identity. This is a broader boundary
than a private consumer repository.

Public report renderers use bounded allowlists of closed enums, sanitized step
and exit fields, fixed templates, bounded attempts, and bounded root-cause
summaries. They exclude raw logs, stdout, stderr, plans, issue bodies, feature
descriptions, repository and branch names, local and session paths, URLs,
credentials, evidence digests, raw state, and arbitrary run identifiers. The
only run-identifier exception is the public `Run ID` field sourced from
`RUN_ID`, `LARCH_RUN_ID`, or `SESSION_ID` when it is nonempty and limited to
ASCII letters, digits, `.`, `_`, `:`, and `-`; token-session identifiers remain
sensitive. Public dedup signatures and comments use only the same bounded
public fields. The Rust-owned `stall-recovery validate-tier-b-public-file`
command rebuilds the effective sensitive corpus under the validated session
root and rejects oversized, symlinked, path-bearing, remote-bearing, or
corpus-matching public text. Its `--snapshot-fd` interface remains the
publication boundary for external descriptor consumers. It returns a private,
unlinked descriptor through `/dev/fd`.

The Rust-owned `stall-recovery file-report` verb applies the same validation in
process before deduplication, issue creation, or duplicate-comment publication.
It checks file identity before, during, and after each read. Marker lookup,
create-title derivation, and typed GitHub transport consume the frozen approved
bytes without reopening the caller-provided pathname. A source that changes
while it is read, or is missing, oversized, non-regular, or symlinked, fails
closed before any GitHub mutation. Later source replacement cannot alter the
approved transport bytes. Typed issue reads enforce the 100-record dedup bound.
Issue and comment writes pass through `IssueMutationOwner`, which applies the
live-mutation gate, outbound redaction, identity validation, and exact read-back.
A missing validator, sensitive corpus, repository resolver, network result, or
valid created URL falls back to a sanitized local report for manual filing. It
never falls back to the raw evidence.

The Rust-owned `stall-recovery compose-report`, `chat-print`,
`dedup-tier-a-report`, and `populate-sensitive-corpus` commands keep their
reporting boundary in the Rust runtime. `compose-report` renders the title,
body, and Tier A slices in memory, applies the shared `larch_core` redactor,
then verifies the redacted payload and effective sensitive corpus before any
atomic public-artifact write. Redaction and corpus failures prevent the write;
a failed read-back postcondition triggers confined cleanup of that payload.
Tier A dedup receives only that sanitized body. The shared Rust adapter
validates optional detail logs as confined, regular files no larger than 64 KiB
before reading them or selecting a ledger sidecar. The sensitive-corpus command
rebuilds its corpus from validated session-root evidence through that adapter.

Tier A failure reporting inside a larch development clone may use fuller local
context only through the normal issue publisher and same-target classification.
It still requires sanitization and must not publish sensitive content. Tier B
cross-repository reporting must use the public allowlist. Design and implement
reporters each keep their own field schema and dedup token, but both follow this
confidentiality boundary.

## Implementation and Verification Owners

Publication paths are Rust-owned. The current owner of a publication path
defines its implementation checks and the complete egress contract.

| Concern | Current owners |
|---------|----------------|
| Redaction commands | `crates/larch-cli/src/redact_commands.rs` and `crates/larch-core/src/redaction.rs`; typed Git and confined atomic filesystem effects come from `larch-adapters` |
| Review-fix scratch exclusion | `larch_core::review::select_repair_stage_paths` owns classification; `crates/larch-cli/src/review_and_fix_commands.rs` owns warning persistence and path-limited commits |
| Cross-repository failure report publication | `crates/larch-cli/src/stall_recovery_file_report.rs`, `crates/larch-adapters/src/stall_recovery.rs`, `crates/larch-adapters/src/github_rest.rs`, and `crates/larch-adapters/src/github/issue_mutation.rs` |
| Checksum-pinned scanner | Local Rust command: `crates/larch-cli/src/gitleaks.rs` and `crates/larch-adapters/src/github/release.rs`; CI verifier: `.github/workflows/ci.yaml` |
| Rust human, machine, breadcrumb, and journal redaction | `crates/larch-core/src/redaction.rs`, `crates/larch-core/src/telemetry.rs`, and `larch_core::SafeText` consumers |
| Clone-local statusline progress state | Rust owns pointer activation, compare-and-clear, breadcrumb append, stale cleanup, and persisted run-identity parsing in `crates/larch-adapters/src/progress_state.rs` and `crates/larch-cli/src/progress_commands.rs`. |
| Mutable run-log flush and transcript staging | Rust owns execution-issue append, checkpoint, refresh, terminal snapshot, transcript capture, flush ordering, manifest reconciliation, and sorted vendor-diagnostic aggregation in `crates/larch-cli/src/execution_issue_commands.rs` and `run_log_flush_commands.rs`. Category-keyed chunk deduplication, the directory lock, atomic live-ledger replacement, lock-protected compare-and-clear after flush, and atomic batch replacement and append use `crates/larch-cli/src/run_log_entry_commands.rs`. `token mark`, `token report`, `token claude-source`, and `difficulty write-record` are Rust-owned in process. `final-report write` additionally reads assessment, plan, and PR payloads. |
| Timing ledger mutation and reports | Rust exclusively owns timing marks, vendor and round records, locking, validation, and report rendering in `crates/larch-cli/src/timing_commands.rs` (#8291). |
| Run-log selection, trim, scrub, and publication | Rust owns standalone and lifecycle publication, tree redaction, durable retry, create-only remote verification, cache promotion, and breadcrumb publication through `crates/larch-adapters/src/run_lifecycle.rs` and `crates/larch-cli/src/run_log_publication_commands.rs`. Design session archives use the same lifecycle through `scripts/larch.sh design log-publish` (`crates/larch-cli/src/design_log_publish_commands.rs`, selection filter `larch_core::design::log_publish::publish_excluded`). |
| Design dialectic candidate artifacts | Rust owns candidate validation, promotion, direct write, and stale cleanup in `crates/larch-core/src/design/dialectic.rs` and `crates/larch-cli/src/design_dialectic_commands.rs` (#8584). Persisted plan, promoted-candidate, status, and generation reads are confined below a canonical non-symlink design root and opened without following symlinks; candidate publication uses private mode-0600 atomic replacement. Drafter content is an explicit untrusted input path, not a publication target. All candidate, status, digest, and request files remain private session state. |
| Design pause and resume | Rust owns marker parsing, issue identity checks, verified cache lookup, confined restore staging, and marker cleanup in `crates/larch-core/src/design/pause.rs` and `crates/larch-cli/src/design_pause_commands.rs` (#8589). |
| Run-log archive, sync, and object publication | Rust owns archive creation, materialization, standalone sync, shared lifecycle publication, cache promotion, and `run-log storage-preflight` through `crates/larch-adapters/src/run_lifecycle.rs`, `google_storage.rs`, and `s3_storage.rs`. The same provider-neutral object-store port validates pagination, names, sizes, archive materialization, and repair rollback. |
| Agent diagnostic bounds and carriers | `crates/larch-core/src/vendor_diagnostics.rs`, `crates/larch-adapters/src/vendor_diagnostics.rs`, and `crates/larch-cli/src/launcher_support.rs` |
| Bgjob DEAD diagnostics | `crates/larch-core/src/bgjob_daemon.rs` owns the status and bounded-tail codec; `crates/larch-cli/src/bgjob_commands.rs` owns supervised capture and rendering |
| Residual Bash egress call sites | Thin scripts call the Rust redaction or run-log owner through `scripts/larch.sh` before forwarding untrusted content; plain shell error helpers are not independent redactors |
| Tier B public-file validation | `crates/larch-core/src/stall_recovery.rs`, `crates/larch-adapters/src/stall_recovery.rs`, and `crates/larch-cli/src/stall_recovery_commands.rs` |
| Stall classification, normalization, attempts, and escalation ledgers | `crates/larch-core/src/stall_recovery.rs`, `crates/larch-adapters/src/stall_recovery.rs`, and `crates/larch-cli/src/stall_recovery_commands.rs` |
| Tracking, plan, PR, diagram, and public-report publication | Rust `tracking-issue upsert-summary` (#8346) owns marker-keyed comment mutation through the shared issue-mutation owner. Rust `diagrams upsert` (#8837) composes, redacts, authorizes, mutates, and exactly verifies the shared `larch:diagrams` comment through that typed owner. Rust `tracking post-issue` (#8789) composes its confined private metadata file and calls that owner in process. Rust `pr create` and `pr body-update` (#8790) use `larch_core::redact_pr_body` before the typed GitHub mutation boundary; the latter verifies the returned body. Rust `final-report write` (#8090) owns `/implement` final-summary publication. On the supported Unix runtime, marker-comment and post-admission issue-body materialization write only below a canonical non-symlink process temporary root or larch session-cache root and use no-follow reads plus private atomic writes. `render run-summary` remains a #7680 `/design` payload renderer. Rust `implement code-flow-diagram` (#8933) and compatibility entrypoint `diagram code-flow` (#8839) use one in-process generator owner. `final-report write` calls the same Rust owner in process to preserve its output envelope. |
| Runtime projection | `crates/larch-cli/src/release_plugin_runtime.rs` |

Verification includes recorded black-box contracts for all four redaction
commands, focused in-process redaction and run-log tests, clean-install
dispatch, Rust Gitleaks command tests, Markdown and reference checks, runtime
projection generation and validation, the local pattern scan when installed,
and the required CI scanner jobs. Scanner success does not supersede the
confidentiality classes in this document.

## `/implement-epic` reviewer calls

Each `review-cli` call keeps its staged files and its CLI's raw output in
directories of its own under the reviewer clone's `.git/scratch/`, mode `0700`.
No later reviewer's call removes or reuses them, and none is published. The
call of the judge that sorts new findings removes them from its own clone first:
a directory with a call's exact name that holds only files a call writes, else
it refuses and removes nothing. The rest go when the clone is deleted. A failed call's staged files are removed and its raw output
stays. The `.<file>.refused-<cli>` record of a refused answer holds the checker's
words, never the answer's, and stays in the step directory.

## `/run-and-debug` repairs

larch's tracker and pull requests are public. When a larch bug is met in a
client's repository, no text, name, path or log of the client goes into a larch
search, issue, repair clone, reviewer call or PR: the report uses a synthetic
example. A suspected security problem is filed nowhere in public and follows the
responsible repository's disclosure policy.

`run-and-debug review` sends the bug report, the change and the open findings to
Codex, and the claims to the judge's Claude model. The caller keeps client
material out of the report. The files of the rounds, the raw output and the token
counts stay in the directory given with `--dir`, which must be outside the clone.
The files staged under the clone's `.git/scratch/`, in a directory of each call's own, are removed after the call.
Nothing of these is published.

Under `/run-and-debug`, the agents of an epic run log larch's bugs in the
run's `anomalies.md`, which `checkpoint` publishes in the epic after its usual
checks (#9915). Their briefs let only what larch controls into such an entry: its
version, the command, the exit status, the broken rule and a synthetic example.
All else is private. An entry logged with `--private` goes into the run's
`private-anomalies.md` instead, and so does a reviewer CLI's
`larch-bug-private:` line. No checkpoint reads that file, and its notice,
the hand-back line and what `review-cli` prints name at most the file and the
entry. A run stays debugged after a later session starts. `--private` is
refused before any write where nothing would keep the text private: without
`--by`, in a run with no debugger, and beside `--entry --filed`, whose reason
is published for an `A<n>`. A repeat of a private report prints its entry alone,
never what it is filed as. When the note of who is debugged can't
be read, `anomaly` fails and publishes nothing. A reviewer CLI's raw answer,
with both lines, stays in its call's staging directory on this machine.

## Vendor accounts

Account names, the directories of the logins, credentials, and what a vendor says about who is signed in stay out of comments, round files and run logs. larch keeps only digests of the account's name and of each identity, in its private state directory. A refusal never names a path, a name, an address or a key of `larch.toml` that larch doesn't know. It says what is wrong, and for a fault in `larch.toml` gives the line. Where the names help the repair of `larch.toml`, only `larch accounts` says them. `/larch-accounts` keeps no run record. It shows the name or address of a sign-in in its confirmation question and nowhere else: in the session if the operator chose to go on there, else in the terminal alone. A session's transcript, which Claude Code keeps, then has it. The turns of `/larch-accounts` are left out of every transcript that larch renders for a run log, also one of a later skill in the same session. The link of a sign-in, its codes and a vendor's own output are in no report, job log or question. A session's transcript snapshot is read only when it lies in the selected Claude directory's project, so one account's model and tokens are never reported as another's.

## `/implement-epic` comments, descriptions and private logs

Two public forms apply, the same on GitHub and GitLab. Applying either one
twice gives the same bytes, and the adapters apply it again as the last guard.

- **A comment** (posted or edited, on an issue, a PR or an epic) has its
  secrets redacted. Paths stay: a comment may name a repository path.
- **An issue's or epic's description, when it is updated,** has its session
  and operator paths redacted, then its secrets.

Callers take the public form before they compare, cut or hash a text, so a
token can't be parted between two comments and a read-back matches. Redaction
that can't be proved refuses the write. GitLab's quick-action guard reads the
public form.

A state field that redaction would change is refused by its table, row and
column, an operator's rule by `rule needs public wording`, and a note that
`set` or `add` writes, which can hold a rule, by `note needs public wording`: a changed
instruction or identifier is never published. No refusal repeats the text that
caused it.

A waiting question's text is published redacted. The loop directory's
`questions.tsv` keeps the text as asked, and only that private file ties the
redacted question to its answer: nothing is published to make the match.

A step's note is published with the state table. A merge at another head than
the agreed one is kept there as the PR, the two heads, the merge commit and how
it stands (#9788), never the reason a comparison failed. A clone `clean` keeps
stays in the private run directory: nothing of it is pushed or published.

The run directory stays private: `log.md`, the state tables and the round
files keep their text as written. The timeline comment writes paths of the run
directory, and of a sibling run's whose name begins with its name, relative to
it. It names the file paths of a step's merges and conflicts only when every
project of the step is the epic's own, or the forge says that anyone can read
its files. Elsewhere, or when that can't be established, it gives their count,
and withholds the cause of a landing's conflict whole (#9971). Of a reviewer's
refused answer it says what kind of fault it had, and no word of it. A `missing` line
of the costs names a file of this machine without its directories.

An entry that only the operator may read isn't an `anomaly`. The session writes it to
`steps/@session/private-<n>.md` in the run directory. `finish` names that file in the
operator's copy of the summary, and the epic's copy counts it. `loop-end` prints the
epic's copy, and names the file that has the operator's.

The same test decides over words. The epic shows a step's free words only when
its readers can read every project that the step's issue and PRs name: its
files, its issues and its PRs. On GitLab each access level must be `enabled` in
a public project, and the issue not confidential; a value that is missing counts
as closed. The issue, PR or step that a waiting row names counts as well.
Elsewhere, or when that can't be established, only larch's fixed words, counts,
step names, states and references are written to the epic: in the plan, the
state, the continuation and the `timeline`, `anomalies` and `costs` comments. A
text about the whole session is withheld as soon as one step's is. A private
GitLab group's epic can be read by a member of any one of its projects, so its
private projects do not pass the test. The plan names the reason: the step's
project, or, where the epic's readers can read that, that what the step is
about is, or may be, private. It says the same where a record or an issue can't
be read, so it tells nobody which of the two it is.

A withheld text of the state or the continuation leaves a mark with an id. The
id is a digest keyed by the run's `words.key`, a random key with mode `0600`
that never leaves the run directory, so the id can't be used to test a guess at
the text. Only a text that is exactly a mark as larch writes it counts as one; any
other is words, and is withheld. The words stay in files of this machine's user alone. One of them,
`as-published.json` (mode `0600`), holds the state and the continuation without
marks as the run last published them, and those of a write under way. It is
written durably before the epic is, is replaced by the next checkpoint, and is in
no archive, brief or transfer. Under protocol 2 it is in the run directory and
goes with it. Under protocol 3 it is in
[the epic's lasting folder](../implement-epic.md#what-outlasts-the-loops-folder)
(mode `0700`), so that a new loop has the words, and goes with the records of the
final review. A session puts
words back only when the epic holds exactly what that file says was published,
so a mark moved elsewhere gives nothing. The owner is
`crates/larch-core/src/implement_epic/withheld_words.rs`; who can read what is
decided in `crates/larch-cli/src/implement_epic_commands/readers.rs`.

The issue that
`split` files names its epic only as a digest, since its project may have other
readers.

## `/implement-epic` saved clones

Before `/implement-epic` deletes a finished step's clone that holds work found
nowhere else, it saves the whole clone in the private run directory as
`steps/<step>/leftover/<clone>/clone.tar.gz` (#9995).

- **What it may hold.** Everything the clone held: files git ignores, such as a
  local `.env`, uncommitted text, and the whole `.git` with its history, stash
  and configuration. Any of these can hold a credential. The archive is a
  byte-exact copy: nothing in it is redacted or scanned. Treat it as a secret.
- **Who may read it.** The `leftover/` directory and each clone's directory in
  it have mode `0700`, the archive `0600`. As with all session-private state,
  another process of the same user can still read it.
- **Where it may go.** Nowhere. It is no round file, no run-log batch and no
  carried file, so nothing posts it, uploads it or copies it into another run,
  and no reviewer is given it. An agent never opens it. Only its path and the
  reason for it are printed, to the operator's session. What an operator takes
  from it has to be redacted before it goes anywhere.
- **How long it stays.** Nothing of `/implement-epic` deletes or replaces one.
  It lies under the run's scratch root, in the system temporary directory
  unless the operator chose another, and goes when that is cleared. Delete it
  by hand once its work is recovered or not wanted.

The owner is `crates/larch-cli/src/implement_epic_commands/leftover.rs`. How a
clone is judged and saved is in [Clones](../implement-epic.md#clones).

## The snapshot of an epic

`epic-snapshot` and the driver's map keep what a review of a whole epic reads in the
folder `epic-review` of
[the epic's lasting folder](../implement-epic.md#what-outlasts-the-loops-folder),
in larch's state directory (#9562, #10677): patches, and the texts of the epic, its
children and the issues that they name. Beside them are the reviewers'
conversations, the findings, also the private ones, and the checks of the repairs.
The clones of each project are in the loop's folder, under the run's scratch root. A private project's code and text are there beside those of a project
that others can read.

- **Where it may go.** To the reviewers of this epic, on this machine, and nowhere
  else. No command posts, uploads or carries any of it. The epic's description
  holds the records of [what landed](../implement-epic.md#what-landed) and nothing
  of the snapshot.
- **What is printed.** References of issues and PRs, ids of criteria, lines and
  obligations, titles of areas and the reasons why something couldn't be read, to the operator's session.
  No text of an issue, a PR or a file.
- **Whose instructions it holds.** None. The texts are other people's, and a
  reviewer reads them as material.
- **Who may read it.** The lasting folder has mode `0700`, and a link in its place is refused. So has the folder `implement-epic` under the scratch root, and each loop's and run's folder in it: a start sets that, and refuses one that is another user's. As with all
  session-private state, another process of the same user can read it.
- **How long it stays.** The clones go when the scratch root is cleared. The rest
  stays for 30 days after the epic is done, and then the next `loop-end` of any epic
  on the machine removes it. That of an epic which stays open stays until
  the user deletes it.
  What is left of a [review whose records were lost](../implement-epic.md#a-review-whose-records-are-lost)
  stays beside the new one, as long and for the same user.

The owners are `crates/larch-cli/src/implement_epic_commands/epic_snapshot.rs` and,
for the place, `lasting.rs` beside it. The
contract is in
[The epic's snapshot and map](../implement-epic.md#the-epics-snapshot-and-map).

## `/implement-epic` round files

Only a step's public round files are posted on its PR (#9786): findings,
triages, threads, votes, outages, answers, decisions, marks, reviewers'
sessions, Codex totals, a round's inputs and, under protocol 3, what a review
left. Each is told by its exact name and
checked for what its kind must hold, on every path that posts one, by the
step's other files where they tell. The file, and every file that shows where it
goes, is read only when it is a regular file directly in the step directory, so
a link leads to nothing. Briefs, logs, hand-backs, raw reviewer output and transcripts
have no public name and are never posted. A refusal names the file, its kind or
the PR, never the text. What passes is posted through the shared redaction. The
list and the destination are in
[Round files on a PR](../implement-epic.md#round-files-on-a-pr).

No round file with a private key's BEGIN mark is posted, since what follows the
mark may be a key that no redaction can be proved to take out. The refusal names
the line and quotes nothing of it. A reviewer's or judge's answer with the mark
is refused before any of it is kept, printed or given to another agent, and one
that an older larch kept is set aside in the step directory (#10119).

## Findings of an epic's final review

Protocol 3 (#9565, inactive until #9577) posts what a round of an epic's final
review found in each project where the epic landed, on an issue or PR of that
project. The owner of the posts is
`crates/larch-cli/src/implement_epic_commands/grand_findings.rs`; how the
records are made is in [Protocol 3's
settling of claims](../implement-epic.md#protocol-3s-settling-of-claims).

Words go only where each reader of the target can already read their source. A
project, an issue or an epic whose readers the forge doesn't tell counts as
private, so a group's epic does here. A GitLab note that isn't said to be for
everyone is given to no reviewer. An older defect is filed in the session's own
words where its reviewers read more than everyone in that project can. What a
child's PR doesn't show of its review is private in the epic's review too, and so
is a finding in a file that such a repair changed, also when a check finds the
repair unmet. Of the claims of earlier rounds, the private ones are shown to the
security specialist alone, and a finding in a file where one of them stood is
private, however either names the file. Where neither place can be read as a
path, one word that both have is enough.

A project's record holds nothing of another project of the epic. Where there
are several, or not everyone in the one can read each text that the reviewers
were given, no settled text is copied: the driver words each finding anew for
each project. A text that names another project or a file of its tree is
refused, and so is evidence of any kind that doesn't name its own project. A
text that names an issue or an epic which not everyone in the project can read
is refused too, also one of the project itself. The same holds for the driver's
words on the repair children and for the judges' on a remedy. That check reads
names. Whether the words give away more is left to the
driver, whom the brief forbids it. A record has the project's own
branches and commits, and names of defects such as `C1-R1-B002`, which say
nothing by themselves.

The record of a review and the hidden mark of an issue have the epic's reference
only in the epic's own project. In any other one, and so everywhere for a group's
epic on GitLab, they have `epic-<16 hex digits>` in its place, the start of the
SHA-256 of the lowercase reference (`epic_mark` in
`crates/larch-core/src/implement_epic/table.rs`), also at the start of the name of
a run's directory, which begins with the epic's. That tells two epics apart and
gives no name, though whoever guesses a reference can confirm it. larch puts the
name back before it compares a record with a digest of it. What an earlier larch
posted with the name is read as before, and isn't changed.

A finding that is about security, or may be, is posted without any text of it,
in a private project too. The wide test errs on that side: one word of the
finding, of its claims, of what a voice said, also where it joins the claim to
another, of a case that a checker saw fail, or of the words for any project
is enough, or that the security specialist raised it, or that a checker gave it the
ground `private` or `security` in its line `beside:` (#10655). The decision is one for the
defect: it holds in every project, and each time the defect comes back.
The text stays in the review's directory on the machine of the run.

Everything else goes through the shared redaction, and a text with a private
key's BEGIN mark is refused. Only the run's own account counts when a record is
read, and only under a name as larch writes it: lowercase letters, digits and
hyphens, then `.md`. Any other is skipped, and the command says so. A posted
record is never changed.

## Repair children of a final review

Protocol 3 (#9566, inactive until #9577) files a child issue for each group of
such findings. The owner is
`crates/larch-cli/src/implement_epic_commands/repair_children.rs`, and the texts
are made in `crates/larch-core/src/implement_epic/repair_children.rs`.

An issue, or the comment on an issue that is used, holds the texts of its own
project alone. The driver's words are checked for names of the epic's other
projects. If a repair waits for one in another project, its issue has only a
digest of that issue's reference. It names no issue that is for the members of its
project alone, or that can't be read when it is written. Words of the driver's are
left out where they name such an issue that has a step, or that the repair is
likened to. The plan of an epic that isn't in the repair's
project, so of every group's epic on GitLab, calls it `Repair C1-R1-F1`, never by
its issue's title.

If one finding of a group is private, or the driver's words read like a security
matter, the issue has only the names and severities of the findings. The title,
the reason, the files, the reasons for the order and any related issue are
withheld too. Other
findings of that group that aren't private keep their text. The private text goes
to `private-<finding>.md` in the step's directory on the machine of the run, for
the step's owner alone, before the step can start. The same file is in
`steps/<step>/` of [the epic's lasting folder](../implement-epic.md#what-outlasts-the-loops-folder),
where a later run of the epic on the machine finds it. If it is missing there and
the text is on another machine, a line says so. No owner starts while an issue
withholds a finding whose text is nowhere, and the step's reason has the finding's
name alone.

What is said of such a repair tells of the finding in any words, so the
repairing step's own review stays on that machine too, in a private project as
well. `review.json` beside that file has it whole, as it has any review of which a
PR shows names alone. Of any step's agreement, `demands-met.json` there has the owner's lists of
checks and their words for them, and `seen-failed.json` the names of failed jobs and checks. `rest.md` there is what the owner named as left of the issue. The forge gets the names of the records, the conversations without words,
the commits, the digests and the counts. What the review left names each item
with its grade and commits alone, and no path, and a job of CI by a number. An older defect that the review
found is not filed. `round-post` refuses the step's files. The findings of a red
CI stay in the step's directory, and its owner reads them there. The epic shows
the step, what it landed, and the session's own words, as it does those of a
project that not all its readers can read.

A step is such a one when a directory of it, in any run of the loop or in the
lasting folder, has a `private-` file, or else when its issue says that something is kept back. An
issue that doesn't show every finding of the step counts as one that does. The
step's note keeps what it repairs when it is written anew, as long as its issue
stays in the same project. If the issue can't be read, no record is posted, and
the review waits. The epic then withholds the step's words, and the command says
why on its error output. Where only the issue told it, `private-review.md` in the
step's directory keeps that.

The same holds for each other step for that issue, such as one for the rest of the
repair. What the review of such a step left goes on to the epic's own review as
private: `kept-private` in the item's name says so. A finding that answers such an
item is private, whatever its words, and so is what a check finds wrong in such a
repair, in each later cycle and in the resolution. Nobody can tell which new claim
of such a check is about that repair, so all of them are private, and in the
resolution each harm that the check finds still there. A claim that only repeats an
earlier one makes that one private when it answers such an item. A disagreement on
a private defect is handed on as private.

In a search only a reviewer that has to examine such an item reads it, and links its
finding to it. A finding of any search or check that names such an item, or lies in a
file that the item names, is private too: nobody can tell whether it is about the
same defect. Every other new claim is sorted by its own words. What a lost review
showed before it found the defect private is handed on as private.

Another machine can't go on with such a review. It stops and names a record that
it lacks, and never takes the review for one without findings. What the owner
writes itself, such as the commits, the PR's text and the answers in a public
thread, goes by its brief: it says nothing there of what the finding was.

What a check said of a repair that wasn't enough (#10649) goes into the next
child's issue, or only into the private file. Nobody judged those words, so the
finding becomes private when they may be about security, name another project of
the epic, or are of a step that also repaired a private finding or whose
project nobody knows. A project gets only the words on its own repairs
(`crates/larch-core/src/implement_epic/fell_short.rs`). The posted findings never
have them. An owner's evidence against a check stays in `check-wrong.md` in the
step's directory and in the check's own record. The issue says only that the owner
disagrees.

An issue counts as filed by the run only when the run's own account wrote it and
it has the marker. An issue that the driver names is used only when its author
can write to the project. Every text goes through the shared redaction.

## The list of a red CI run

`checks red` of protocol 3 (#10500, inactive until #9577) keeps what the logs of
a red run's failed jobs show, in the step directory: `red-<n>.json`,
`red-<n>.md` and `findings-<n>.md`. The output of a step that larch doesn't read
in full is kept whole beside them, in `red-<n>-<job id>-<k>.log` (#10483), a
private file of mode 0600 with the redacted text. No other part of a log is
stored. Only `findings-<n>.md` is a round file that is posted, through the shared
redaction once more. It names those files without their directory.

A log may hold secrets. The whole log goes through the shared redactor before
any of it is taken apart, so a fault, a kept last line and a message of the
forge about a log that it refuses reach a file only redacted. The reason that an
owner gives for a fault it leaves is redacted too. The logs of another project's
child pipeline are not read, since what is read may be posted on this one's PR.

A log is untrusted. Each line of its text stands behind `|` in both texts, so
none can pass for a heading, an answer or a finding, and the opening of an HTML
comment is broken, so none can pass for a marker of a comment. Names and places
from a log are put on one line. The texts tell the reader that this, and all of
a kept output, is data and no instruction, and no command acts on it.

The names of jobs and steps come from the forge, and are redacted and put on one
line too.

Each log is read within the limits of size, time and redirects that hold for
the forge's job logs, and one call asks again for at most 300 s. A log that
can't be read stays named as such.

## Logs of `checks run`

`checks run` (#10053) keeps a check's raw stdout and stderr, which may hold
secrets, in `<tmpdir>/checks/<k>/`. The directory has mode 0700 and its logs
0600, it lies outside the checkout, and larch publishes none of it. It is
private session state and follows the retention of the directory that holds it.

An agent reads only `redacted.log`, by the command's answer and `checks show`.
Each line goes through the shared redactor, and a changed line is redacted once
more to show that nothing is left. A private key is left out from its BEGIN mark
to its END mark, wherever in a line they stand and across lines. The view and
the answer say how many whole lines that took. A key still open at the end of a
stream may hide anything, so such a check is not reported as a pass.
Invalid bytes, control characters and terminal escapes don't reach the agent as
such. Of a line past 8 MiB the rest stays in the raw log alone, and the view
says so. When redaction fails, no redacted file is kept, no output is shown, and a
check that exited 0 is not reported as a pass. The raw log stays.

The same directory holds the owner's word for a run (`vouched.json`, by `checks
vouch`, #10467) and the records of checks that the owner ran by hand. They are
as private as the logs and are kept as long. The word goes through the shared
redactor before it is written. The words of a check run by hand are refused when
the redactor would change them, since every agent of the step reads them.
`checks owed` redacts each line that it prints, for the list of demanded checks
is the owner's text too. The reviewer who confirms the lists and the words gets
them through the shared redactor, with the last 60 lines of each stream of an
output from its redacted file and that file's name, never from the raw log. Its answer is redacted when it is read,
before it is kept or posted.

Such a word is testimony and no proof. It is told apart from a pass and is
refused for a run that failed, ran nothing, or hides a part of its output behind
an open private key. A record counts again only for the same tree, files, tools
and settings ([What a check counts
for](../implement-epic.md#what-a-check-counts-for)). None of it stops an agent
that writes these files itself, so no gate may rest on them alone.

The check is one of a closed list of programs and argument forms, started
without a shell. It runs the checkout's own code, as the same check by hand
does, so `checks run` is no sandbox.

### Checks of other programs

Permission to call `checks run` is meant for checks alone. With `--demanded`
(#10535) it starts another program only for words that are a whole code span or
a whole line at the place that the list names, read from Git at the merge base
with the default branch of `origin`. larch starts them directly, never through a
shell. It refuses a shell, `sudo` and its kind by their names as the program, also behind `env`, words
that hold a secret, and a program named by a path that leaves the checkout. `env` is taken only with the variables that the line sets. The forms are in [What a check counts
for](../implement-epic.md#what-a-check-counts-for).

A check may be left to CI (#10524) only by a line read from the same place, so a
change can't excuse its own checks. The line has to name the command and the CI
check. That is no pass: the landing asks the forge for each CI check of that name
at the head that lands. Whether the line means what its two names suggest is the
reviewer's to say. Its places and its line of waiting checks are locked files in
the home directory, which hold no text. Whoever can write there can hold a check
up, or let more run at once, and nothing else.

What stays possible, and is accepted:

- The caller picks the line. A command that accepted text spells out for another
  purpose, as `npm publish` in a release guide or behind the word "never", can be
  started exactly as it stands there. Keep a command that must not run without a
  person behind a permission of its own, such as a login.
- The words are accepted, and what they run is the checkout's: a change can edit
  the tests, `package.json` or a script that the command names, as it can edit the
  target of `make`. An interpreter's inline code runs only as the accepted line
  spells it out.
- The program is found on `PATH`. A runner (`uv run`, `npx`, `timeout`) and any other
  program may itself start a shell or another program, as `npm test` does, also
  one that its accepted words name. The names refused are a list, not a proof.
- Whoever can write the checkout's `.git` can move its record of the default
  branch, or bring a checkout of its own. That takes more than this permission.

## `/implement-epic` session comments and carried files

Each write of a session's `timeline`, `anomalies`, `costs` or `closing` comment is one
publication: its parts share a random id and state their count. A reader takes
only trusted authors' comments and only a complete publication. It never joins
parts of two, passes over parts left from an older one, and reports a
replacement cut short as unreadable until it is written again. An empty
publication retires the older text for every reader, but the forge keeps the
left-over parts and the edit history: retiring is no deletion of a secret. The
id is random, so it says nothing about the text.

The `closing` comment, of protocol 3 alone, keeps the decision to close the epic.
It has figures, the names of steps, issues and projects, and the names and
severity of defects that stay. It never has the session's own words, a finding's
title, or what was done about one, and of a private finding it says only that a
private record exists. The operator's summary has these texts, marked as theirs
alone, and stays on their machine.

`continuation-read` lists a step's copied files in `carried`, durably, before
it writes the first one. A listed file is untrusted: the review gate does not
count it until `round-fetch` has put the text the run's own account posted on
the step's PRs in its place. Each writing of the list has a new random
generation id, and the gate reads its files again when the id changed meanwhile,
so bytes read from a copy that was verified in between are not trusted. A
`carried` that is unreadable or malformed trusts no round file. `round-fetch` then lists them all and verifies each the same
way. A crash can leave a verified file listed, never a copy unlisted. A copy
that differed from the posted text stays local as `.unverified-<name>`, which is
never carried or counted.
