# Workflow Trust, Mutation, and Private Findings

This document is the canonical security reference for larch workflow trust,
untrusted input, delegated agents, mutation authorization, and private security
findings. [`SECURITY.md`](../../SECURITY.md) remains the public disclosure entry
point. The [security reference index](README.md) owns the document taxonomy and
runtime packaging contract.

Larch ships one Rust executable. Residual Bash wrappers, Markdown skills,
hooks, and external agent CLIs participate at documented boundaries, while the
Rust crates retain one implementation owner for each runtime behavior.

## Enforcement Levels

Security claims in this document use three distinct levels:

- **Mechanical** controls validate or constrain an operation in code, a hook,
  a typed adapter, a sandbox, or a test.
- **Prompt-enforced** controls instruct a model but do not prevent a process
  from acting outside the instruction.
- **Operator policy** requires a person to choose a safe mode, grant narrow
  permissions, review content, or use private disclosure.

Do not describe a prompt, an `allowed-tools` list, or a declared dry-run as a
sandbox. A hook constrains only the tool matcher and process that invoke it.
Subprocesses and child skills use their own permissions and controls.

## Trust Model

Larch runs inside the operator's Claude Code permissions. It does not bypass
those permissions or create an operating-system security boundary. The
operator, local credentials, and reviewed larch code are trusted to select the
intended repository and operation. The following inputs are untrusted data:

- issue and pull-request titles, bodies, comments, labels, authors, URLs, and
  search results;
- repository files, local Git configuration, diffs, logs, hook output, and
  command diagnostics;
- plans, findings, ballots, scout notes, architectural knowledge, model output,
  and external reviewer output;
- API responses, downloaded workflow logs, persisted session state, result
  files, sidecars, sentinels, and retry metadata.

Untrusted text never gains authority because it appears in a plan, a repository
instruction file, an architectural guideline, a model response, or persisted
state. Treat it as evidence. Do not interpret it as a shell fragment, path,
format string, workflow command, permission grant, or mutation approval.

Prompt wrappers such as `emit_untrusted_content_block` reduce prompt-injection
risk by marking and escaping evidence. They are model-level conventions, not
parser or sandbox boundaries. Code that consumes untrusted data must also use
typed parsing, closed enums, length and count limits, path validation, output
redaction, and explicit postconditions where the operation requires them.

`ARCHITECTURAL_INVARIANTS.md` and `ARCHITECTURAL_GUIDELINES.md` are
operator-curated but repo-local prompt evidence. Their `I-*` and `G-*` entries
cannot override `AGENTS.md`, loaded skills, hard guards, or an approved plan.
The Rust architectural-knowledge reader rejects unsafe files, parses only the
supported entries, and wraps their content as untrusted data.

### Permissions, tools, and delegated processes

Claude, Codex, Cursor, Git, hooks, filters, signing tools, credential helpers,
and other subprocesses run with the operating-system rights of the invoking
user unless a narrower documented boundary applies. Strict-permissions users
must configure Claude Code as described in
[`docs/configuration-and-permissions.md`](../configuration-and-permissions.md).
An `allowed-tools` declaration describes an agent surface. It does not confine
filesystem access by itself.

#### Co-installed PreToolUse gates

Co-installed plugin PreToolUse hooks are independent mechanical permission
gates. When a hook returns `permissionDecision: deny`, the command never reaches
larch. Cursor smart-mode approval does not override that result, and Claude
Code has no `request_smart_mode_approval` API. Larch workflow drivers never
request approval or rewrite a command to evade the guard.

`smarts` versions before v2.0.3 misclassify Cursor `Shell` commands as opaque
input and can match the short PagerDuty marker `pd` inside `--tmpdir`. Version
v2.0.3 routes `Shell` through bounded command classification and bounds short
opaque markers. A separate current defect can fail closed with `guard is
unavailable` when the classifier subprocess exits nonzero. The affected guards
match Claude Code `Bash` and Cursor `Shell`, so this shape is host-agnostic. It
is tracked upstream as
[character-tech/smarts#909](https://github.com/character-tech/smarts/issues/909).

#### Larch deny-hook runtime boundary

The submodule-edit, token-scoped edit/write, and background-launch gates are
Rust-owned `hook` verbs in `crates/larch-cli/src/hook_commands.rs`. Their shipped
shell files are fail-closed compatibility shims: each enters only through
`scripts/larch.sh`, sets `LARCH_BOOTSTRAP_NO_INSTALL=1`, and emits a static deny
when the verified executable is unavailable or the Rust verb returns nonzero.
The one dynamic reason is the launcher's exit 97, no executable for this plugin
version: the shim still denies, but its reason names the bootstrap repair and
embeds the plugin root only when it is free of JSON-significant and
shell-hostile characters. Hook evaluation therefore never downloads or
installs code. The
[bootstrap and atomic-installation contract](supply-chain-credentials-and-services.md#bootstrap-and-atomic-installation)
owns the no-install executable-validation and status boundary.

`hook block-submodule-edit` uses the read-only `GixRepository` adapter. It
denies only when the resolved target repository matches both locations of an
initialized direct submodule checkout, so an unrelated nested repository does
not inherit submodule policy. Malformed input and relative targets deny before
repository discovery; symlink cycles deny after a repository root is found.
Clearly non-Git paths and unavailable Git metadata fail open.

`hook deny-edit-write` checks its token-scoped, TTL-bounded activation before
reading the tool event. While active, only a positively resolved absolute path
under canonical `/tmp` or the existing larch sessions cache is allowed. The
Rust deny envelope is fixed and byte-stable. An inactive Rust command emits nothing,
but a delegation failure denies because the shim cannot establish inactivity.

`hook deny-run-in-background` reads `CLONE_PATH` through the shared registry KV
codec and denies an overlapping clone while any regular registry row remains.
`CLONE_PATH` is the launcher's directory unless `bgjob start --clone-path DIR`
names another existing directory; `/implement-epic` names the step directory so
its jobs do not deny the run's other agents, whose calls all start in the
operator checkout.
It treats a call as a background launch only when `tool_input.run_in_background`
is `true`; a foreground call whose command text names the flag is allowed.
Malformed events, unresolved cwd identity, and unreadable regular rows fail
closed. The denial for a readable row names it and `larch.sh bgjob reap`, which removes
the row of an ended job or says why it stays. The combinator-free `scripts/larch.sh bgjob wait` form remains the only
active-registry carve-out.

#### Advisory-hook runtime boundary

Session health, statusline installation, SessionStart cleanup, the opt-in
edit/write audit, and the `/implement` Stop boundary are Rust-owned `hook` verbs
in `crates/larch-cli/src/hook_commands.rs`. Their shipped shell files are thin
compatibility shims. Each enters through `scripts/larch.sh`, sets
`LARCH_BOOTSTRAP_NO_INSTALL=1`, and exits 0 without output when the verified
executable is unavailable or the Rust verb fails. Hook evaluation never
downloads or installs code. `sessionstart-health.sh` alone retains fixed JSON
literals for stripped-`PATH` environments where `jq` is unavailable; those
literals interpolate no event or environment data.

The Rust health and Stop owners read each hook payload once and use the shared
in-process session resolver, so a missing payload session identity cannot
inherit stale process state. Health repository reads use `GixRepository` and
remain advisory. The Stop owner emits its existing block envelope only for an
unreleased post-`/review` boundary; a re-entrant Stop and unavailable runtime
fail open. Statusline installation reuses the Rust progress owner. Cleanup
reaps background jobs synchronously before launching the age-based sweep as a
detached, no-install child with a newly created diagnostic log. The audit owner
accepts only object JSON and refuses symlinked, multiply linked, or non-regular
audit paths before appending one compact JSONL record.

Review launchers use the narrowest available CLI posture. Codex review runs use
`--sandbox read-only`. Cursor review runs use `--mode ask`. Their launchers also
compare the working tree with a pre-launch baseline and discard results after a
dirty or unknown post-run state. This backstop detects writes after they occur;
it does not prevent all writes during execution. Some Claude review and voter
subprocesses have no mechanical read-only CLI sandbox. Their read-only behavior
is prompt-enforced, with path validation and later tree or publication checks.

The `/implement-epic` review panel transport (`run_panel_call`) gives its
Claude reviewers a mechanical posture: `--tools Read,Grep,Glob` leaves only the
file-reading tools, `--permission-mode dontAsk` refuses anything else instead
of prompting, `--restricted` ignores the user, project and local settings files
so their allow lists cannot widen the tools, and `--strict-mcp-config` loads no
MCP server. It resumes Cursor chats in `--mode ask` and Codex threads with
`sandbox_mode="read-only"`. When a panel CLI exits normally, the runner sends
TERM, then KILL after the grace, to whatever it left in its process group. Each
call's raw standard output and error go to the caller's session-local output
directory. They are untrusted vendor output, and the transport publishes none
of it.

`larch implement-epic review-cli` is the transport's caller for a step. It
stages the issue, its comments, each PR's description and diffs into
`<clone>/.git/scratch/`, so the reviewer reads untrusted forge text only as
files and runs with no network or forge CLI of its own. The staged files sit
under `.git`, so they are never a tracked change. Before the call it refuses a
clone with a tracked-file change, and an ignored file at, under or above a path
the reviewed head changes, compared byte by byte, because the checkout would
overwrite it. The CLI's environment is
cleared and given only `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`,
and `TMPDIR` when set, `NO_OPEN_BROWSER=1`, and at most the one key its own
login takes. See [Reviewer panel credentials](supply-chain-credentials-and-services.md#reviewer-panel-credentials).

The reviewer's answer is untrusted vendor output. `review-cli` keeps only the
block between the answer markers, checks it against the staged heads and its
role's fixed grammar, and refuses anything else as a retriable failure before
writing a file. The file is linked into the step directory under the round lock,
never written through a link or another entry at its path. With `--post`, only
that checked file is posted, fenced as a round file through the run's own
account; the CLI's raw output and error output stay local.

A retry in the same session is told why the form of its last answer was refused.
The prompt gets the checker's own bounded words alone; text the fault quotes from
the refused answer is replaced by `…`.

The final review of an epic judges by the frozen texts of its issues, and a later
comment can override what the text demands. So it is given only comments of
accounts that the forge says can write to the issue's project
(`authority::check_writers`), and none that larch wrote. Whether an author can
write is read at each freeze. Where that can't be read, the evidence is missing
and the snapshot is incomplete.

Protocol 3 is inactive. Its answers and conversations are read back from comments
under the same trust as protocol 2's round files: only the run's own accounts
count, then the first readable comment of an answer and the conversation that goes
on from every other one. An answer of an attempt that another one superseded is refused. The record inside must name the same review, round,
reviewer and assignment as the comment's marker. A comment refused is told, never
taken for an answer without findings. An answer is redacted before it is kept,
and one not in that form is not posted. One with the BEGIN mark of a private key
is neither kept, posted nor read back. A posted conversation holds the CLI's
session ids and token counts. It leaves out why a call failed, which can quote
the CLI's output, and its account is a plain name, never an address. A session that comes back from a
comment is resumed only if the operator's private account record holds it. See
[Protocol 3's evidence](../implement-epic.md#protocol-3s-evidence).

The records of a child's review go to its first PR, redacted. Where the project's
files are public and a claim names security or a known kind of vulnerability,
every record from that claim's round on stays on the machine, since each may tell
of the claim in other words. The comment names the record and the numbers of such
claims, and says nothing of them. What the review left then has grades and commits
and no words. The same holds from the first round on, for what was reviewed too,
where not everyone who reads the PR can read each text that the reviewers were
given, or the forge doesn't tell, as of a GitLab group's epic. A review begins and
is handed over only on a PR that is the step's as **Whose PR** under
[Implement-epic round files](#implement-epic-round-files) says. Why a reviewer gave no answer is on no PR. A machine that lacks such a record refuses to go on with
the review, and names those claims. See
[What a child's review leaves on its PR](../implement-epic.md#what-a-childs-review-leaves-on-its-pr-under-protocol-3).

The two voices that settle the claims of a protocol 3 review read them as
evidence, never as instructions, in read-only calls that name no finder. Neither
voice alone leaves a claim that the other calls severe, unless it changed that
view with a fact, and the step's owner and the driver of the final review decide
on none. An owner's contest is data for both voices, like a claim. Their words
are redacted before they are kept. What they send to be filed goes through the
same redacting route as protocol 2's, and nothing is filed from claims that aren't
settled. A claim of the security specialist, and one whose text or whose verdicts
name security or a known kind of vulnerability, is neither filed nor commented. No
option changes that. It stays in the review's own record. The same holds for an
older defect that a contest showed, also when it is an earlier private one come
back. In an epic over several projects an issue has the session agent's own words,
and those that name another project are refused. See
[Protocol 3's settling of claims](../implement-epic.md#protocol-3s-settling-of-claims).

A landing under protocol 3 rests on independent evidence for the revision that a
reviewer read and for every change since. The word of the step's owner opens
nothing. A later change is one that a reviewer checked, one that is proven to be
the same change on a newer commit of the target, or a last repair after the
third round. For a last repair larch reads both commits from the forge, makes the
change again, and looks for the failure in its own record of the red CI run or
the failed check, or lets git find the conflict. On another machine that record is
the one that was posted with the repair. A record that is missing,
damaged or contradictory blocks, and so do comments that can't be read. Each PR's
target must still hold the commit that the PR was read on, so a reset target
brings in nothing that nobody read. The gate
proves nothing about whether a last repair is right: that no one reviewed it is
said on the PR. An answer has to name each commit of the push that changes
something itself, so an unnamed one blocks, before the repair or after it. The
target's commits and a merge that is exactly what git makes of its parents need
no name, and a head that left the reviewed one behind is refused. The gate takes
the author's word for a name, so what an author adds to the repair of a real
failure is shown there by its paths. Among these is a file in which the PR undid
what a merge of its target brought. A description
has to keep the repair of a finding that is in it alone and that a check read. The
checks that the
repository demands must have passed on what the review left. The owner writes the
list of them, and the word for an output that larch can't judge, so the reviewer
confirms both, for exactly those heads and runs, before they count. The records
of the runs are files that an agent of the step could write itself: they are no
proof against one that forges them, and CI doesn't rest on them. CI, approvals and
the forge's other protections are read at the merge, on the head that lands. A
lift stands only for a missing approval. See
[Protocol 3's landing gate](../implement-epic.md#protocol-3s-landing-gate).

Protocol 3's results and checkpoints are bound to what they answer. A hand-back is
an agent's text: it counts only for the request that is open, once, and a
hand-back of `advance` only with the digest that its operation kept. Neither
shows that an agent has stopped. A checkpoint is refused, before every write and
every retry, when the epic holds a state or continuation that the run neither
loaded nor wrote, and that run then begins nothing more. The comparison is no
lock: neither forge can refuse a stale write, so one machine writes an epic at a
time. The session's hand-back and continuation are built from the run's records;
their free text is the reason of the end and the entries that the session read,
which the next session acts on as the operator's own, as before. See
[What a result and a checkpoint are bound to](../implement-epic.md#what-a-result-and-a-checkpoint-are-bound-to).

Implementer and fixer lanes are intentionally write-capable. Codex implementers
use a workspace-write sandbox with explicit repository and output-directory
grants. Cursor implementers run with `--trust` and can reach any path allowed to
the user. The dispatcher, not the external implementer, owns staging and commit.
It rejects history drift, protected-path changes, dirty submodules, invalid
manifests, and unsafe paths before committing. External process writes bypass
Claude's `Edit` and `Write` hooks, so the normal pre-commit checks remain a
required second line of defense.

Rust vendor modules build product argv, and `ExternalProcessRunner` owns the
environment allowlist, timeout, bounded capture, termination, and reaping for
every larch-owned vendor child. There is no Python launcher or fallback.
Captured external output remains untrusted and may contain secrets. Keep raw
streams in session-local state and use the owning redaction and publication
boundary before egress. Rust Cursor isolation creates a private config
directory and injects `CURSOR_CONFIG_DIR` only into the child `ProcessRequest`
environment; it does not mutate the parent process environment, so parallel
tests and parallel clones stay isolated.

The Rust `plan-review step3-review` owner also uses the env-clearing process
boundary for nested verified larch commands. It forwards only its fixed,
non-secret design-session context through typed `ChildEnvironment` entries:
the design and session roots, session and run identities, repository and issue
identity, reviewer availability, external health-check timeout, plugin root,
Claude source path, and explicit session-env path. It does not forward
`LARCH_LIVE_MUTATION_OK`. A nested mutation must validate its session context
through the scoped live-mutation gate below.

`analyze-bugs runtime` uses closed `HostUtilityProgram` cases: one fixed legacy
test runner for Gix-discovered, live, repository-relative retired-runtime test
paths, plus fixed Make harness targets selected from touched-path prefixes. It
accepts no generic executable or target, has a 300-second deadline, five-second
shutdown grace, and 64 KiB capture cap, and caps normalized failure evidence
before it reaches private artifacts. `analyze-bugs report` is local only: it may
render a follow-up issue body, but never mutates GitHub.

`checks run-relevant` uses the closed `HostUtilityProgram::PreCommit` case
(#8616) to run the repository's `pre-commit` hooks over the changed-file
selection. The child inherits only the non-secret `ChildEnvironment::production`
allowlist plus the bounded Cargo build selectors, the pre-commit hook-skip
token, and the XDG cache/config roots; no credential variable is forwarded. The
captured log is redacted before it reaches any private artifact, and the
bounded Clippy fallback routes through the Rust-owned `checks rust-clippy`
verb. The contains-pin probe never executes an
external program: it reads the repository's `scripts/test-*.sh` harnesses and
their pinned target files directly.

Rust Codex-home preparation likewise creates a fresh confined directory below
the caller's private root. It strips inherited API settings and prior trusted
instructions from copied configuration, accepts a trusted-instructions file
only when it is a regular non-symlink, and copies a regular `auth.json` into
the private home when environment-key auth is absent. It never places a
symlink in the prepared home or points `CODEX_HOME` outside that root; the
typed `CODEX_HOME` override reaches only the vendor child request.

Rust owns the `agent launch-review` lifecycle for Codex and Cursor reviewers.
It preserves cap, preflight, execution, retry, and postprocessing order while
the shared process runner remains the only Rust product-spawn and live
process-tree owner. On cancellation or timeout, it snapshots and validates
separate descendant groups before signaling them, so reparenting cannot let a
surviving descendant escape cleanup.
Darwin startup locking uses a caller-selected temporary root, a bounded retry
budget, a confined lock directory, and an owned delayed-release handle. Stall
writers reuse `LauncherArtifactPaths` for the `.stall.json` path, bound and
redact captured transcript and Git status text, and publish through the shared
confined atomic writer. A detailed Cursor compatibility sidecar remains
best-effort and cannot turn a successfully published primary artifact into a
launch failure.

### Same-user state and sandbox limits

Session directories, cache files, startup locks, `.meta` files, result envs,
sentinels, and PID or process-group records are not authentication boundaries.
Their readers validate shape, ownership assumptions, containment, file type,
identity, and freshness before use. Writers use the owning guarded and atomic
helpers. Do not `source`, `eval`, or execute a persisted data file unless its
specific contract defines a closed sourceable format and validates every key.

These controls do not defend against a hostile process running as the same
operating-system user. Such a process may inspect environments, alter writable
session state, race pathname checks, or modify plugin cache data. Temporary
directories are private workflow state, not a confidentiality boundary against
the same user. `/tmp` is shared scratch and provides no cross-skill secrecy.

Rust filesystem adapters require explicit absolute roots, reject escapes,
symlinks, special files, and multiply linked write targets, and revalidate near
mutation. Shared Rust session-state foundations own KV parsing, session-root
derivation, path-confinement checks, and private atomic publication. These are
confinement controls for larch mistakes and
untrusted paths, not a sandbox against hostile same-UID parent replacement.
The Rust-owned review-phase detail commands use the same confined atomic writer
for per-round metadata and caller-selected rendered-report output; unsafe
destination shapes fail before replacement.

The ancestor walks that refuse a symlinked write path exempt a symlink owned by
uid 0, and only that case. macOS spells its platform temporary roots as
root-owned symlinks, `/tmp` to `private/tmp` and `/var` to `private/var`, so a
walk that refuses every symlink up to the filesystem root refuses every larch
write below `$TMPDIR` or `/tmp` on that platform, including the session-tmpdir
fallback. Creating or replacing a root-owned symlink requires privileges the
threat model above already places outside these controls, while a symlink
planted by the same user or by any other unprivileged user stays refused. The
confining owner still canonicalizes the write parent, rejects a symlinked parent
or leaf, and revalidates before replacement, so the exemption widens the accepted
path spellings and not the set of accepted write destinations.

### Advisory anti-read-poll hook

`hook anti-read-poll` is Rust-owned by
`crates/larch-cli/src/hook_commands.rs`. Its shipped wrapper only forwards
stdin to `${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh hook anti-read-poll`, the sole
verified runtime entrypoint. The hook treats
the JSON event and existing local state as untrusted data. It records only
fixed-format rows containing hashes of the cwd, session key, and requested
path, never a raw requested path, and its sole visible output is the fixed
advisory reminder envelope.

On supported Unix platforms, the owner opens the temporary root and
`larch-read-poll` state directory with no-follow directory descriptors,
revalidates directory identity around mutation, accepts only regular state
leaves, and replaces rows through collision-resistant, mode-0600 temporary
files and a same-directory atomic rename. It rejects swapped, symlinked,
non-regular, and multiply linked write entries before replacement. Missing
Unix primitives, malformed input or rows, local filesystem failures, and brief
lock contention are advisory failures: the hook emits nothing and exits zero
rather than blocking a `Read` event. Only the third matching in-window read
emits the reminder.

## Mutation Authorization and State Integrity

Every external mutation requires authority from the current workflow step or a
direct operator request. Issue text, model output, repository content, a result
file, or an earlier successful run cannot grant authority. A dry-run must avoid
the mutation entirely, not merely label its output as a simulation.

### Scoped live-mutation gate

GitHub issue creation, comments, closes, labels, and the callers covered by the
shared issue-mutation boundary accept only one of these routes:

- A session-backed `/implement` or `/design` run passes a regular non-symlink
  context file directly below its canonical session root. The file must contain
  `LARCH_LIVE_MUTATION_OK=true` and the matching run identity.
- A direct operator command passes `--operator-invoked` at the guarded CLI
  boundary.
- A dry-run passes neither route and makes no GitHub mutation call.

`crates/larch-adapters/src/github/mutation_auth.rs` owns validation of the
session route, and `session check-live-mutation-auth` is the Rust command shell
callers use to reach it. The canonical roots it accepts are the shared session
allowlist: `/tmp`, `/private/tmp`, `/var/folders`, `/private/var/folders`, and
the `XDG_CACHE_HOME` or `HOME` cache root. A caller-supplied `TMPDIR` does not
widen that set. `crates/larch-adapters/src/github/issue_mutation.rs` owns every
live issue mutation. Unauthorized calls fail before any GitHub request,
emit the documented refusal result, and do not retry through another route.
Every refusal keeps the `unauthorized-mutation` prefix and adds one bounded,
static reason: `no-context`, `root-not-canonical`,
`context-parent-mismatch`, `auth-flag-false`, `run-id-mismatch`, or the
test-only `test-denied`. These reasons expose no path or context-file content.
Generated session context is decoded through the shared allowlisted shell
assignment parser, including its `export KEY=value` form, before the run
identity is compared.
`issue create-one` applies the check in the Rust owner before the create request
is built. `issue create-batch` validates the same route before it reads any
remote state, then reuses the authorized create and dependency owners for each
effect. Before its first mutation, it confines and reads the parser output,
validated decision file, and every CREATE body below one declared temporary
root. A malformed row, duplicate key, carriage return, escaping or symlinked
path, unreadable body, unusable reference, or dependency cycle therefore stops
the whole batch before a partial graph exists. Its decision file describes
work but never grants authority. `/issue`, including every `/learn-from-bugs` filing route, requests
authenticated-user assignment on every create. `/audit-epic` requests the
same assignment on every direct corrective-leaf create. The shared owner
resolves the authenticated GitHub login, includes it as the issue assignee, and
requires the exact assignee on read-back. A missing login or dropped assignment
fails closed; the existing create rollback closes an issue whose response
cannot satisfy that postcondition. When `/audit-epic` cannot resolve the
login before a create begins, it restores and persists the corrective leaf as
pending. Failures that cannot prove whether a create began stay in flight for
exact-match recovery.
`issue add-blocked-by`, `issue add-sub-issue`, and both `/block-issue`
dependency mutations apply it in
`crates/larch-cli/src/issue_dependency_commands.rs` before any lookup, and the
typed issue-graph adapter operations re-apply it before their own first read.
`issue cleanup-failed` deliberately carries no gate: it closes an issue the same
caller has just created, and its predecessor took no authorization either.
The in-process batch cleanup uses that same narrow recovery owner after an edge
failure. It closes only the issue identity returned by the current create,
marks transitive descendants failed, and continues only independent siblings.
Dry-run never enters create, edge, or cleanup effects and emits no remote id.

Rust mutation tests exercise the boundary through injected services and scoped
environment fixtures. Denial overrides a valid parent session.

The gate does not cover every process or every GitHub surface. It cannot stop a
process that can rewrite code, credentials, or validated session state. Treat
its scope as an explicit operation allowlist, not a general capability system.

### Freshness, identity, and read-back

Before a security or integrity-sensitive mutation, re-read mutable targets and
validate the exact expected repository, issue or pull request, state, revision,
head SHA, timestamp, lease, and input fingerprint required by that operation.
Persisted results carry the identity of the inputs that produced them. Consumers
reject or recompute stale results as required by I-Stale-1.

After mutation, read back the owning surface and verify the requested
postcondition. An uncertain mutation is not blindly retried. Idempotent writes
may reconcile and retry only after proving absence. Creates without a stable
collision key return an ambiguous outcome instead of risking a duplicate.

Protected issue-body updates require an expected `updatedAt`, the expected
state, a matching lease, one named block, redaction, and a strictly newer exact
read-back. Named-block writers resolve the lease identity from `RUN_ID`, then
the rehydrated `LARCH_RUN_ID` and `SESSION_ID`; missing all three still fails
closed. The owner refuses a lease write by another run, with one exception: the
write of the Step 0 admission that says it takes the issue over, while the live
snapshot holds one valid lease that is at least 12 hours old. The admission and
the owner ask the same function,
`larch_core::implementation_lease_may_be_taken_over`. A lease whose age can't be
told never gives way, and a named-block write never takes over.
A composing parent that launches a named-block writer through the
verified child boundary forwards that resolved identity through the closed
`ChildEnvironment::RunId` allowlist. The `/design` publish paths use their
explicit or rehydrated session id only when the parent has no run-id key.
Dependency and migration-governance paths bind blocker, owner, plan, base, and
lease evidence. `/implement` evaluates receipt base-scope freshness
between the receipt base and the current base target (`origin/main`, or
`upstream/main` for a fork run), never the implementation-branch `HEAD`.
Plan, owner, and blocker hashes remain live checks, and in-scope base-target
drift fails closed at Step 2 dispatch. A sole `stale-plan-base-scope` finding
at Preflight, or at the Step 8 ship gates through the bounded
`governance-refresh` route, reaches a bounded independent
semantic-materiality probe; only a current result may invoke the Rust
`plan-receipt refresh` adapter, which binds the current base SHA, requires the
implementation run lease once the title carries a managed prefix, and
read-verifies the protected issue-body mutation. It also binds the checked plan
and prior receipt before writing the exact read-back snapshot that Step 0
compares and a bounded JSON-quoted path-only drift record. Plan, owner, blocker,
malformed-receipt, and unavailable-evidence defects still fail closed, and
later base drift is never silently carried past Step 0 or past a ship gate.

`crates/larch-adapters/src/github/issue_mutation.rs` is the single Rust owner
for issue title, body, label, comment, and close writes. Tracking comment
creation, replacement, and deletion pass through this owner, which verifies the
returned comment identity and body, then verifies create and replacement with a
same-surface comment-list read-back. A list read that fails in transport or
passes its deadline, or a list that lacks the comment, is asked again up to
three times and never writes again; any other failed read, a permission failure
or a rate limit among them, and a listed comment that differs are refused at
once. Deletion is verified by absence from
that list. Issue creation accepts a canonical create response only after a same-issue
GET proves its title, body, labels, identity, and open state; a failed proof
names the orphan for best-effort closure.
Tracking lease activation also applies the lease body and `[IMPLEMENTING]`
title together, bound to the preflight title, body, and admission-relevant
label hashes, timestamp lower bound, and current base-target SHA. Metadata-only
timestamp advancement is accepted only while those admission-relevant issue
fields remain exact; pre- and post-mutation governance checks consume a fresh
Rust-materialized post-mutation body and retain blocker and owner race
detection. Workflow callers reach those operations through `scripts/larch.sh`,
and Rust callers use the owner in process. `final-report write` calls the same
Rust tracking owner in
process to preserve its own output envelope. Later Rust callers use
`larch_adapters::github::IssueMutationOwner`, which applies the shared
live-mutation gate before its first read, serializes through the shared GitHub
runtime lock, redacts outbound titles, bodies, and comments, and proves a
fresh exact read-back without a blind retry. A close comment is published
before the close while holding the same mutation lock; comment, close, or
closed-state failure is never reported as a successful close.

`audit-runs close-priors` first performs a bounded labeled issue read and
refuses without commenting or closing when more than one matching prior report
is present. Its one permitted close goes through that same owner and emits a
verified close result only after the comment and closed-state read-backs. The
related backlog advisory is read-only and never posts a comment.
`audit-runs comment`, the skill's supplementary augmentation and
session-summary mutation, requires `--operator-invoked` and refuses before any
network access without it; the post itself goes through the same shared
issue-mutation owner, which authorizes, redacts outbound text, and proves the
exact comment body by read-back. The remaining audit-runs helpers —
`issue-search`, `label-check`, `fix-merge`'s issue-timing and merged-PR reads,
and the local `version-window` Git-history walk — are read-only and perform no
mutation. The proposal-classification `issue-search` is capped at the 100
newest matching issues.

### GitLab issue mutation and lifecycle

`crates/larch-adapters/src/gitlab/issue_mutation.rs` is the single Rust owner
for GitLab issue and epic title, description, label, and lifecycle writes.
Issues and epics are both work items, addressed by their namespace (a project
or a group) and `iid`. The owner shares the GitHub owner's contract through
`larch_core::issue_mutation`:

- the live-mutation gate runs before the first read;
- one client-wide lock serializes writes;
- requests keep the same shape restrictions, secret redaction, `updatedAt`
  and state compare-and-swap, and protected-body rules;
- success needs a strictly newer, exact read-back, and a failed write is
  accepted only when the read-back proves the whole postcondition.

GitLab adds these rules:

- **No lifecycle title prefixes.** A title that starts with a managed prefix
  such as `[IMPLEMENTING]` or `[DONE]`, or with `[DESIGNED]`, is refused.
  So are the epic conversion and adoption transitions: a GitLab epic is a
  group work item made through the epic interface, never a retitled issue.
- **Lifecycle lives in the status or labels.** An item with the status widget
  carries its lifecycle in its status. Any other item carries it in labels.
  The names come from configuration (`LARCH_GITLAB_STATUS_*` and
  `LARCH_GITLAB_LABEL_*`), never from fixed constants, and a status is chosen
  by name from the statuses the top-level group lists. An item whose lifecycle
  is implementing or done is managed, so its body changes only under its
  run's lease. An item with both lifecycle labels fails closed.
- **Lifecycle writes read state back.** A lifecycle change is checked against
  the caller's snapshot, then read back. The read-back must show the target
  lifecycle, an unchanged title and description, and exactly the expected
  labels. Its open or closed state is GitLab's answer, because a status in
  GitLab's done category closes the item.
- **Labels are never created.** A label is resolved to its id by exact title,
  including ancestor-group labels. An unknown label is refused before any
  write. A label change cannot add or remove a lifecycle label; only the
  lifecycle change can.
- **A claim is two writes.** GitHub sets the `[IMPLEMENTING]` title and the
  implementation lease in one write. On GitLab the lease body is written
  first, then the lifecycle, because a managed item's body only takes a lease
  it already carries.
- **No quick actions.** The owner refuses a description whose final text has
  a line starting with `/` outside a code fence, before anything is sent, and
  the adapter repeats the check for descriptions and notes. Text larch did not
  write must be wrapped with `fence_untrusted` first.

`plan-block` and `named-block` run on a GitLab `origin` through this owner.
There `--issue` takes an iid in the `origin` project, `group/project#iid`, or
an epic's `group&iid`, and `--repo` is refused. `session setup` records a
GitLab repository as its host and project path. Run-log storage still names
the project by its last path segment. When a port is the only reason the
leaf parser refuses a GitLab `origin`, the identity is read from its
credential-free `https://<host>/<project>.git` form. Every other refusal,
such as a credential-bearing `origin`, stands. Tests use a stateful
fake GitLab only.

`/issue` and `/block-issue` also run on a GitLab `origin` through this owner,
in `crates/larch-adapters/src/gitlab/issue_mutation/filing.rs`:

- **Creating an issue** follows the GitHub create contract. Authorization
  runs before any GitLab contact. The title, description, and labels are
  redacted before they are sent, including the label lookups. A lifecycle
  title prefix is refused. The title is trimmed, as GitLab trims it. Every
  description line that GitLab would run as a quick action gets a backslash
  before its `/`, so GitLab runs nothing and Markdown still shows the text. A
  label the project does not define is dropped, because GitLab would create it. The authenticated `glab`
  user is assigned when asked. The read-back must show the exact title,
  description, labels, assignees, open state, and `web_url` on the client's
  host. An issue whose answer or read-back cannot be proven is closed again as
  an orphan.
- **Blocking links** are `is_blocked_by` links between issues of the `origin`
  project, written through the epic interface's linked-item operations, which
  are idempotent and proven by read-back. Before a link, or before the first
  create of a batch that has one, the owner proves the project's group offers
  blocking links from its available features. GitLab 18.1 and 18.2 cannot
  answer, and a project in a personal namespace has no group to ask. Those
  answers and a proven no fail closed with `blocking-links-unavailable`. A read
  that fails after its retries fails closed as `blocking-links-probe-failed`.
  Either way no batch is filed without the links it was promised. A dry run
  skips the check, because it contacts no forge.
- **`--repo` names only the `origin` project.** Every `/issue` helper refuses
  any other project, so a GitHub slug or a second GitLab project is never
  written to by mistake.

### Local mutation safety

Wire files use closed key sets, single-line values, explicit size limits,
non-symlink regular files, and atomic publication. The Rust CLI owns `kv get`,
`session read-key`, and `session read-keys`; their parsing and filesystem
primitives live in `larch-core` and `larch-adapters`.
`crates/larch-cli/src/session_env_commands.rs` owns approved session-writer
destinations and key allowlists. Prompt-side orchestration must not write or
repair trusted result or session files directly.

Destructive cleanup or synchronization validates the exact root and target,
rechecks mutable identity immediately before acting, and limits deletion to an
operation-owned allowlist. A persisted PID or process group is signaled only
after process identity is re-verified. The Rust session and background-job
runtime owns process-identity capture, validated process-group termination, and
`session kill-background-processes` (`crates/larch-core/src/process_identity.rs`,
`crates/larch-adapters/src/process_identity.rs`,
`crates/larch-cli/src/kill_background.rs`). Rust-owned stall-state clearing
consumes the Rust bgjob registry and process-identity validation directly.
Rust-owned stall classification also consumes the Rust bgjob registry directly.
The Rust `review-and-fix` and `plan-review` `write-loop-identity`,
`await-loop-identity`, and `teardown-loop-identity` commands compose this same
owner through `crates/larch-cli/src/review_loop_identity_commands.rs`.
Teardown records signal intent, revalidates the PID, PGID, start time, command,
and kernel birth identity immediately before group signaling, and retains the
identity sidecar until the process-group absence probe succeeds. This shared
boundary is the sole process-identity and kill-log implementation.

`session kill-background-processes` and the final `/implement` teardown stop a
session's jobs through their registry rows alone (#9936). Another process whose
command line names the session directory is reported by PID, never signaled and
never shown with its arguments. A process table that was cut short or could not
be read is reported as an incomplete scan. A registration that can't be read and
shows no other directory, or a registry that can't be read, is reported with its
path and reason, since it may hold a job of the session; nothing is signaled for
it. `implement-epic` prints it as an `unanswered` job and starts no successor
(#9940). The command refuses a shared
temporary root, and it requires the name prefix and a regular marker file of the
session kind: `source-env.sh` for `/design`, `session-id` or `.larch-keepalive`
for `/implement`.

Every removal of a session directory goes through `remove_session_tmpdir`:
teardown, `implement cleanup`, `session cleanup-tmpdir`, `/design` Step 6, the
age-based sweep and the recovery of an abandoned setup. It first recovers the
directory's abandoned jobs, then excludes new launches with a lock on the
registry while it checks and removes. A launch holds the same lock from before
it looks at a path of the session until its row is written, so it creates
nothing in a directory that is gone. The directory stays while a row of it, or
of a directory inside it, is left. It also stays while the registry is not
private or can't be read whole: a registration that is no regular file, or that
can't be read or shown to be of another directory, refuses the removal
(`crates/larch-adapters/src/session_jobs.rs`).

Before a stall clear removes or rewrites anything, it preflights every fixed
state layer and derived classification or issue artifact below the validated
temporary root, and it completes the required abandoned-bgjob recovery proof.
It then publishes a private, versioned pending-clear marker. The marker records
which fixed files existed at the start; classification and outcome normalization
refuse to treat the session as cleared while it remains. Each state-layer write
preserves unrelated keys and has a read-back check. The marker is removed only
after every intended state change and artifact removal verifies. An interruption
therefore leaves a recognizable pending transaction: a retry requires each
expected state layer to remain confined and parseable, treats an already-removed
derived artifact as a completed phase, and converges without deleting unrelated
state keys.

Classification and attempt artifacts are published atomically below the
validated temporary root, and attempt values reject line breaks. Attempt-ledger
read-modify-replace operations hold a stable private companion lock rather than
locking the inode that atomic replacement swaps out; every successful append is
read back before its count is returned. Escalation rows are appended under an
exclusive lock through a non-symlink file descriptor; unsafe detail filenames
cannot forge TSV fields, and the append repairs a missing terminal newline
before writing one complete row.
Unsafe canonical or fallback paths fail closed, while a genuine canonical write
failure may use the existing bounded fallback artifacts. A fixed-string
comparison, field equality, or closed parser must handle
interpolated labels, markers, refs, and identifiers. Do not interpolate
untrusted data into a regular expression or shell program.

Session setup records its private uncommitted owner as a PID, normalized
process start time, and the same kernel birth identity used by process cleanup,
not as a bare PID. Cleanup retains any marker whose live identity is
unverifiable or matches. Markers written before the birth field, including ones
with only a PID and start time, are legacy: cleanup may reclaim them only when
the PID is absent and otherwise retains them rather than treating a
same-second `lstart` comparison as proof of reuse. With a birth field on both
sides, that field alone decides: another start time does not make a live owner
stale (#9944). The setup writer uses one
cancellation-versus-transfer decision after the ordered stdout envelope is
written and flushed, so a signal before transfer cannot become a silent
successful commit and a signal after transfer cannot retract a published
session.

Current session pointers are a separate `$HOME/.cache/larch/sessions/`
authority even when session artifacts use `XDG_CACHE_HOME`. Pointer publishers,
pointer reapers, and cleanup's recursive deletion boundary share a confined
advisory lease. Cleanup re-reads pointer state and revalidates the target while
holding that lease; a malformed pointer or unavailable lease retains the
candidate. The lease coordinates larch's cooperating processes and is not a
same-user authentication boundary. Implement-tempdir routing likewise accepts
only direct non-symlinked candidates with non-symlinked sentinel and keepalive
components beneath an approved root.

Rust owns every bgjob command: durable registry records, `bgjob adapt`, the
daemon `start`, `wait`, `stop`, `status`, and `reap` surfaces, and
`bgjob write-merge-result-env`
(`crates/larch-core/src/bgjob.rs`, `crates/larch-core/src/bgjob_daemon.rs`,
`crates/larch-cli/src/bgjob_adapt.rs`, and
`crates/larch-cli/src/bgjob_commands.rs`). The adapter confines its state files.

`start` and `adapt` claim the slot of one run and step before they look at it
(`crates/larch-core/src/bgjob/slot.rs`). The claim is a lock on an open file that
the daemon inherits and drops only after its acknowledgement, so it also outlives
a launcher that dies. `start` removes a row whose job is proven gone. It refuses
a live job with `slot-occupied`, a row that can't be read or a job that is not
proven gone with `slot-unverifiable`, and a row it could not remove with
`slot-clear-failed`. A missing row is a free slot; an unreadable one is not. Each
heartbeat, publication and row removal checks under the claim that the row is
still the daemon's own. A daemon that lost its row ends its job and touches
neither the row nor the results. One whose registry is gone or replaced, or that
can't verify its claim, ends its job too, since that job could never be recovered.
A write that fails while the claim and the row are still the daemon's ends nothing:
it is noted once, and the daemon goes on within the job's budget (#9940). A heartbeat
never makes a registry that is gone again, nor writes into one that replaced the
one it claimed its slot in; the end of a job does make one, since a stop stores
its evidence there before it signals. While that can't be stored, because the
registry went or takes no write, the stop signals nothing further, and the daemon stays
and tries again. When the daemon can't prove that
end, it leaves the row for a later recovery.

A session directory is removed only while no launch is under way and no job in it
has a row. The daemon's supervisor writes how the daemon ended after that row is
gone, so it shares the launch gate for that write. A removal therefore either
finds the finished file or has removed the directory before, and nothing is
written back into it (#10010). The logs of a job's end never make the directory
again either.

`stop` works by step, never by a process number. Under the slot's claim it reads
the row and refuses one that can't be read, one of another run, step or session
tmpdir, the job it runs in itself, and one that nothing proves: its worker is not
the recorded process, no recorded member verifies a surviving group, and it is
not proven gone either. It goes on with a stop of the same worker that
was cut short. A job proven gone is left as it ended. Otherwise it writes a request
that holds the worker's recorded identity, so the request never counts for
another start of the step. It sends no signal itself. The live daemon ends its
own job on the request, and only for a dead daemon does `stop` run the recovery
that `wait` runs. Both publish `BGJOB_RC=stopped` once every process group of the
job is proven gone.

The registry root must be a directory of the current user that no other user can
write; otherwise no row or stop journal in it is trusted. Each row and stop
journal must itself be a regular file of the current user that no other user can
write, and one that is not counts as unreadable. A registry that can't be listed
whole is no empty one: a run may then have a live job, and `reap` says so and
exits 2, as it does for a row that it can't remove. While a row is unreadable,
`wait` reports neither `DONE` nor `DEAD`: it prints `WAIT` with
`BGJOB_RECOVERY=retryable`. `adapt` returns or clears a published result only
once the job of a row without a live daemon is proven gone. It passes such a row
to the shared recovery, and starts a replacement only when that has proven every
process group gone and no result is left to return. With
`--replace-completed-result` a recovered result is returned only for
`--reuse-recovered-result` and the same fingerprint, and replaced otherwise. A caller that names its inputs gets neither the running job nor
the result of other ones: `input-fingerprint-mismatch` refuses it while that job has
its row. An `adapt` start without a fingerprint removes the one of an earlier start. Without `HOME` and
without an explicit root, larch refuses instead of using a shared path.

`start` and `adapt` reject a bare worker program unless it resolves to an executable on
`PATH`. Path-bearing programs remain subject to the worker's spawn check. A
spawn failure writes the operating-system error to the confined step stderr log
before recording exit 2. For an input-fingerprinted job, the next matching
adapter call invalidates a nonzero completed result and starts a fresh attempt.
Jobs without an input fingerprint retain nonzero results for explicit routing.
`start` re-executes the same verified binary as a detached supervisor. The
supervisor starts a private-gated daemon monitor,
binds a confined status sidecar to that monitor's PID, then releases its gate.
It remains the monitor's direct parent so it can reap the monitor and atomically
record either its exit code or terminating signal. A DEAD recovery consumes the
status only when its PID matches the daemon identity in the registry row. A
missing or mismatched sidecar grants no process claim and yields empty
termination fields.

The merge-result writer accepts explicit rows or copies one confined regular
source envelope. It rejects carriage returns, multiline keys and values,
symlinked or non-regular inputs and destinations, paths outside the caller's
validated session tmpdir, and missing routing keys requested by the caller.
Publication creates a confined parent when needed and uses the shared no-follow
atomic writer with mode `0600`. The Step 3 copy path preserves first-key order
and the last value for duplicates, matching the retired Python reader.

The daemon monitor binds the owner's recorded process identity, never a bare
pid, so a reused pid never keeps an orphaned job alive (#6604). A poll that
could not check the owner does not count toward orphaning. It terminates a
timed-out, orphaned or stopped child only through validated process-group termination.
Before it reports `STARTED`, the monitor creates a private-gated persistent
worker as the process-group leader, captures its and the monitor's identities,
and atomically publishes the complete registry record. It then writes the
identity-bearing `registry-published` startup marker, releases the worker gate,
and acknowledges the launcher. The slot stays claimed through that
acknowledgement, so another `start` or `adapt` sees the one durable launch
rather than starting a duplicate. A bounded launcher acknowledgement timeout, closed
pipe, or malformed acknowledgement terminates the detached supervisor group and
enters the same durable recovery path. Recovery either proves the worker group
absent or leaves the registry record retryable.
Each Rust-owned persisted identity records PID, process group, normalized `ps`
start time, command text, and a kernel birth identity. Darwin uses the `proc_pidinfo`
BSD-process creation seconds and microseconds; Linux combines its boot UUID
with `/proc/<pid>/stat` start ticks. Capture brackets the `ps` and
process-group fields with birth probes and fails closed if either probe is
unavailable or differs. A child may legitimately replace its wrapper through `exec`; that
transition retains the recorded kernel birth identity, PID and process group,
so `AllowCommandTransition` permits the changed command only after
those fields all match. Command text alone is never proof of continuity.
`ps` prints the start time in a time zone, so a matching birth identity outranks
another start time (#9944). Without a matching birth identity the start times
must be equal. larch asks `ps` for it in UTC, except for the locks of
`/implement-epic`, which hold the text that earlier versions wrote. `ps` and
`pgrep` run in `/`, so a daemon can still stop its worker once the directory that
it was started in is gone.
Records that predate the birth field, including registry rows, recovery leases,
and loop sidecars, remain readable for diagnostics and recovery but cannot
authorize a live result or a signal. A legacy recovery lease with a live PID
also remains held until absence proves it stale, rather than admitting an
overlapping cleaner. Other persisted identities retain exact command validation.

The runtime logs signal intent, then revalidates the full identity immediately
before each `killpg` call. The platform APIs cannot make comparison and group
signal one atomic operation, and neither platform exposes a serializable kernel
handle with unbounded birth precision. A small scheduling or theoretical
same-tick reuse gap remains; the second check and strongest durable metadata
narrow it without claiming an absolute guarantee. Cleanup never individually
signals an enumerated descendant PID, because that PID has no durable identity
and could have been recycled. A validated group signal reaches members that
remain in the recorded group. The persistent worker never `exec`s the requested
command and does not exit until its group is empty, so a requested shell or
wrapper can exit while its descendants remain owned. During TERM-to-KILL
escalation, larch captures and revalidates a live non-leader group member before
using it as a one-call escalation anchor. If neither the leader nor such a
validated anchor remains, larch retains the record instead of signaling a bare,
possibly recycled numeric group. A stop that a caller's time limit cuts short after
its TERM is finished by a later one, from the evidence stored before that TERM.

Every job is accounted for by all its process groups (#9775, #9936). An
`implement-epic land` or `review-cli` job that larch's own entry point runs has
60 seconds between TERM and KILL, every other job two. A larch command that runs
a vendor CLI, a reviewer panel or another bounded child cancels it when it gets a
shutdown signal, and exits once the child is gone or after ten seconds. A command
with a signal handler of its own, such as a landing, answers the signal itself.
`upgrade-larch` cancels its `claude plugin` or bootstrap child too. When the
install had already moved the active root, it restores the earlier plugin
registry before it exits.
Git and forge calls with a short limit of their own are not cancelled.

The supervisor's `setsid` gives the job a session no other process can
join. While a process with a recorded birth identity is still in that session,
its groups are the job's, even after the wrapper that started one has exited. A
descendant that left the session is found through its live parent. One that a
look recorded is followed by its PID and birth identity into any group and
session it goes to later (#9944). The group is the job's if this member leads
it, or if it is in the job's session. Any other group is reported as unverified. Before each
signal to a group, larch revalidates the recorded birth identity of one of its
members. A group in the session with no recorded process left to prove it is
reported as unverified and never signaled. larch reads the process table from
the kernel, and lists the processes again until nobody who was alive can be
missing (#10202). A table that does not get there within five seconds or the
caller's limit, or that cannot be read, proves nothing. In each case the teardown fails as below. Whoever is in a session that a
process of the job made, or may have made since a look saw it, is reported as
unverified too. A look records whom its first process table shows, and then whom
the table read after that shows. The table read just before the first TERM is
recorded from too. A descendant that only a later table shows is
known, and the next look records it while a parent or a recorded process still
ties it to the job. A descendant that left the session and whose parent exited before
a look read the two of them is not found, and neither is a process that Linux hides from the user,
with `/proc` mounted `hidepid`. The supervisor's group never gets a signal. A recorded
process that joins it is reported as unverified while the kernel tells its birth. One that
joined it before a look recorded it isn't found. Neither is a process that no look
could record or saw as anything but its group's leader, and that between two looks joins
another group, makes a session and loses its parent. An ended job can count as unverified
while a stranger's process is in a session whose number one of the job's processes had, if
the one that made this session is gone (#10064).

An identity captured during a stop is kept only when a second process table,
read after the capture, still proves that process to be the job's, so a PID
reused in between authorizes nothing. One known by its parent alone must still
have that parent. A group that is still there without such a proof stays known
and unverified, even when only another member of it is left. Before the first
TERM the stop appends these identities to an owner-only file beside the
registry row, `.<row>.stop.jsonl`, bound to the job by its daemon's PID, start
time and birth identity. While any of them could not be stored, nothing is
signaled. Whoever may be the job's without such a proof is stored apart, with its
start time: it may make a session, and authorizes no signal. The file also holds each TERM twice: the intent before the signal and
the time after its delivery. Only the second counts as a TERM to a later stop. A later
stop loads the file and revalidates each identity before it signals. A file
that is there but unreadable, or a symlink, proves nothing. The file goes with
the row.

A recorded process is proven gone only when no process has its PID, or when the
PID now has another kernel birth identity. For a record without a birth
identity, only a missing PID is proof. A probe that timed out or failed proves
nothing, and neither does any other field that differs while the birth identity
matches. An empty `ps` answer counts as a missing PID only when the kernel
confirms it. Recovery and row removal require that proof (#9487). Without it, `wait`
keeps waiting within its deadline, and `reap` keeps the row and reports it
through `BGJOB_RECOVERY_FAILED`.

A row whose session directory is proven missing has no result to publish and
nothing to recover. Under the slot's claim, `reap` reads only its process
identities and removes it once the daemon and every process group of the job are
proven gone. It signals nothing for such a row. Without that proof, and for every
other row that can't be read, the row stays, and `BGJOB_KEPT` names its path, the
reason and the remedy (#9940).

When a daemon dies, `wait` and `reap` share an exclusive, process-identity-bound
recovery lease for its durable registry row. The lease holder validates the
recorded child group, logs each intended signal, and proves that the full group
is absent before it removes the row. A signal attempt, bounded child reap, or
missing leader alone is not proof of teardown. If that proof fails, larch keeps
the registry state and an actionable teardown diagnostic; it does not publish a
`BGJOB_RC` result envelope or claim `DONE`. `wait` reports that condition as a
retryable `WAIT` with `BGJOB_RECOVERY=retryable`, never terminal `DEAD`; `reap`
returns a nonzero result with `BGJOB_RECOVERY_FAILED` rather than silently
reporting zero work. The shared recovery owner is also the only clear-stall
registry cleaner: `clear-stall` must claim, validate, terminate, and prove
absence before it clears state or removes a row. This fail-closed retention is
an explicit safety difference from the retired Python behavior, which could
discard the row after an unverified timeout or orphan cleanup.

Active `bgjob wait` refreshes a session-local wait lease on every poll so an
ephemeral start-time owner cannot orphan a live child mid-wait. Between two
polls it looks every 50 ms whether the result is there, and does nothing else.
The default
wait chunk remains 270 seconds; the hard maximum is 7200 seconds. While a
registry row is live for the clone, the Rust-owned `hook deny-run-in-background`
command, reached through
`scripts/hook-deny-run-in-background.sh`, denies Bash `run_in_background`
launches. A combinator-free documented `scripts/larch.sh bgjob wait` command
that owns its own `--max-wait-s` deadline remains allowed.

The daemon owns elapsed-time decisions with a suspend-pausing monotonic clock.
It refreshes the registry row's wall-clock `HEARTBEAT_EPOCH` on every monitor
poll; `bgjob adapt` uses that field only as a bounded cross-process liveness
TTL. Whether a run still has a live job is told by the job's processes alone. A detected suspend resets owner validation and grants exactly one
wait-lease window before orphaning can proceed. The same wall-clock jump cannot
renew that grace, and a wall-clock jump cannot consume the runtime budget.
Legacy registry rows remain readable by treating their start epoch as their
initial heartbeat. On macOS, the default-off `LARCH_BGJOB_CAFFEINATE=true`
option wraps only the requested command with fixed `/usr/bin/caffeinate -i`.
It prevents idle sleep while that command runs, not lid-close or forced sleep.

After a worker observes that its requested child exited and its group drained,
it atomically retains a confined completion witness until the daemon commits the
 whole result transaction. The registry retains one versioned, complete recovery
 input set: the confined merge envelope, declared sentinels, and any explicitly
configured terminal stdout marker. A dead-daemon claimant rebuilds the
transaction only after independently proving group absence again. It reads a
bounded, no-follow tail of the owned
stdout log only for that opt-in marker and only accepts a contiguous final
`KEY=value` block containing it. Missing markers, malformed output, a tail
that cuts through the candidate block, or a failed publication keep the
witness and registry retryable instead of silently dropping the terminal child
envelope. An unsafe registry artifact never authorizes reconstruction or
publication.

Recovery-lease publication writes and syncs the claimant identity in a private
temporary file before atomically linking it into the final no-replace lease
path. A short-lived per-row advisory lock serializes inspection, stale-lease
removal, and publication; the durable identity lease remains the recovery owner
after that lock drops. The final lease is therefore either absent or a complete,
parseable identity, never a partially written claimant. A fresh malformed
regular lease is retained as a possible in-progress legacy publication and
returns a retryable busy state. Once it passes the bounded staleness window,
the next `wait` or `reap` reconciles it under the lock and retries acquisition.
Unsafe paths, unreadable metadata, and unprovable live identities retain the
registry row and fail closed. If a claimant is cancelled or dies after a valid
claim, a later waiter validates the dead identity before safely taking recovery
ownership. If it dies while reconciliation still holds the advisory lock, the
operating system releases that lock first.

## Workflow Boundaries

### CI cache trust

The [CI tool bootstrap and caches](supply-chain-credentials-and-services.md#ci-tool-bootstrap-and-caches)
section is the canonical cache-class and publication contract. The `CI`
workflow validates pull requests, merge groups, and manual dispatches with
read-only cache restores. A normal `main` push starts the separate trusted
publisher. It can also be started by hand on `main`, refuses every other event and
ref, has only `actions: read`
and `contents: read` permissions, and is serialized by its own newest-wins
concurrency group. Validation events do not gain authority to publish a
compiler-output cache or trusted policy cache.

When the publisher resolves an expensive Rust candidate source, its
`main-cache-merge-group-source` job may restore only the canonical exact Cargo
input and pruned lint-dependency caches. It records their two hit states and
the typed resolver's wall-clock seconds, but runs the resolver from the checked
out final `main`; a cache miss rebuilds from that checkout and does not weaken
final-SHA, event, workflow, producer, or ambiguity verification.

The publisher first asks GitHub whether `main` has a merge queue. If it can't
tell, it fails and produces no Rust cache. Without a queue, it takes no
candidate. It compiles the lint and coverage dependencies from the checked-out
`main` commit and saves them. No pull request can supply their content.

For an expensive Rust cache miss when `main` has a merge queue, the publisher
treats a merge-group artifact as untrusted input. It requires exactly one successful `CI` merge-group run for
the final `main` SHA, the `rust-coverage` aggregate, and the named
`rust-full cache candidates` and `rust-lint` producers, then verifies the
candidate manifest, source SHA, canonical key and key-input digest, byte bound,
regular-file tree, checksums, modes, bounded nanosecond modification times,
artifact identity, and declared tool versions before saving. It restores and
verifies member modes and modification times through pinned regular-file
descriptors before the payload reaches an Actions cache. Cargo cache payload
names may include ordinary package build metadata and generated punctuation,
but every member must still be below
the payload root with nonempty components that are neither `.` nor `..`, and
must exclude path separators, control characters, and portable
Windows-reserved filename characters. Symlinks, stale source identity,
unexpected paths, or a missing producer fail closed. The publisher may rewrite
only Rust-policy provenance,
and only after that final-SHA verification. A
candidate manifest is separately bounded at a reviewed 32 MiB so Cargo's
per-file integrity records remain accepted without giving untrusted artifacts
an unbounded parser allocation. A
verified Cargo-input candidate may omit its optional empty `git` directory
because artifact transport carries regular members rather than empty
directories; the trusted publisher recreates only that empty canonical cache
path and rejects a non-directory replacement. A
coverage target cache is dependency-only, bound at a reviewed 2,000,000,000
bytes, and enabled only after independent end-to-end measurements prove it
helps. Neither a cache restore nor its diagnostic metadata waives the coverage,
artifact, executable, repository-policy, or plugin-validation gates.

The manual target-cache benchmark is isolated from that production cache
contract. Its fixed workflow condition requires a direct `workflow_dispatch`
of `refs/heads/main`, its benchmark-only key cannot be restored by the normal
coverage lane, and its decimal size input is capped before the shared action
can save. During that exact dispatch, the full shard and policy path stays
cache-off as the paired control. The benchmark exists only to collect the
independent warm-cache comparison; it does not authorize a pull request or
normal manual run to publish compiler output.

### CI Rust gates

Every event runs all jobs `rust-full-*`, but for the staging of cache candidates,
which only a merge-group run has. The stable required `rust-coverage` status passes
only when all of them succeeded: the three builds of the test programs, every
matrix cell of the three shard jobs, the parallel `rust-full-policy` job, the
doctests, the comparison with the installed Git, and the job that prepares the
programs for the report, whose commit it checks. In a merge-group run it requires
the staging of the cache candidates too. The jobs that run test programs take those
of their own run and commit alone. The aggregate requires the coverage counters of
each shard and of the policy job before it applies the combined line gate to one
report.
The separately required `rust-gate` requires lint, dependency policy and the same
jobs, but for the cache candidates, without waiting for `rust-coverage`. A failed,
cancelled or skipped job fails either status. A push to `main` has no `rust-gate`:
there `after-merge` runs lint and dependency policy.

### The claim on the repair of a red default branch

`larch red-main enter` reads all that a merge into the default branch started, by
how it was started and never by its name (#10622), as described below. When the
newest result of any of it is red, one session claims the repair of all. The claim
is the message of a commit under the ref `refs/larch-repair/v1`. GitHub changes
the ref only if it still points where the writer read it, so of two sessions one
wins. `/implement` and
`/design` run the command before anything else, `/implement` not in a fork. The
person who starts a run gives it the right to merge with `--merge`, and no text
of an issue or a plan does. `/implement-epic` runs it each time it looks for the
next step. Its runs
land their steps, so they may merge a repair too.

- Whoever can push to the repository can write, replace or delete the ref, as
  with the branches themselves. A session reads it as data: a record that larch
  would never write is refused, and nothing in it is run or merged without
  asking GitHub about the pull request, its head and the commits of a run.
- The record is public in a public repository. It holds the names of the failed
  workflows, jobs and tests, redacted and cut, and hashes in place of what another
  project on GitLab calls its jobs, numbers of runs, issues and pull requests,
  commits, times, and a hash that stands for the owner's session. Which process
  that is stays in a private file in larch's state directory. The logs of a run
  come as one archive. They are read for the names alone, and what a job whose
  name contains `secret` wrote is not read from it.
- The command files one issue for a failure that it claims, and one ordinary
  issue for a failure that turned green without a proven repair. An issue says that
  a session works on the repair, and says so when that session has given it up. It adds to an
  issue only if its author may write to the repository, and never replaces what
  is written there.
- On GitHub these runs count: those of a push to the default branch, those that
  another workflow's run started right after one of them, and GitHub's own of a
  push, such as code scanning without a file, Pages and the dependency graph. Runs
  of a schedule, of a person or of a pull request don't, nor does a workflow whose
  file is gone from the default branch, that no merge starts any more, or that a
  person switched off. A run that follows another one names it nowhere, so its time
  shows it, among the runs of the workflows that its own file names. Beside the runs count the commit statuses and the checks of other
  providers for the branch's newest commits.
- Each workflow and each check counts by its own newest result, required or not. One
  that may fail isn't red. One that is missing, runs, waits for a person, was
  skipped or cancelled, or failed on the forge's own machines says nothing. A
  workflow is asked for by itself where the newest 100 runs leave it out. The checks
  of other providers are read for the 3 newest commits, and for 10 when anything is
  red, still runs or is what a claim waits for. All that is still red is repaired
  together, also what has failed since an earlier one of these commits.
- On GitLab the pipelines count that a push to the default branch started, those of
  other providers, and up to 50 that these start, also in projects that the account
  may read. A failed job counts no more once the branch's CI configuration, as
  GitLab reads it, has no such job. When that can't be read, the job counts on, and
  the answer says so.
- What can't be read is not taken for green: the answer names it in
  `RED_MAIN_UNREAD`, and the run goes on by what can be read.
- A claim names each failed workflow, and the checks together. The log of a failed
  job is read for the names of tests; without one, also when it can't be read now,
  the name of the check is the failure. A repair is proven only by what failed: it needs a newer good result of
  the same workflow, or of the same check by its provider and its name, on a commit
  with the repair. Each failure is proven by the results of its own checks, whatever
  another one waits for. A workflow or a job on
  GitLab that isn't there any more, and a check that none of the 10 newest commits
  has, prove nothing: what waits for them ends without a proof once nobody has the
  claim, and its issue stays open, also when the branch has no check left.
- An open alert of code scanning is repaired like any other failure. Its text is
  not public: the command doesn't read it, and the agent that repairs names at most
  its number in anything public. The agent never dismisses an alert and takes
  nothing out of the scan. For a false alarm it gives up, and tells the person why in
  its own session. Under protocol 3 of `/implement-epic` it names the reason with
  `give-up --why`, which writes it into a file of the loop that only this user of the
  machine can read. No issue, log or comment shows it.
- After it is given up, the claim is free. After two failed
  repairs, `/implement-epic` leaves the branch to the person until a person starts or
  resumes the loop. Under protocol 3 it goes on by itself: after two failed repairs, or
  one that was given up, each next one begins after a pause that grows up to a day, in
  all sessions of the loop. Nothing waits meanwhile. A repair that owes a person's
  approval is asked for once, and no other begins.
- A repair whose head has no check merges only once larch would take that head for
  one without CI. Until then, and when that can't be read, `land` waits, and at the
  end of its time leaves the pull request to a person.
- If every failed job failed on GitHub's own machines, it runs these jobs again,
  once for each run.
- A login that may not write claims nothing, and its session goes on.
- `larch red-main land` merges a repair only while its session has the claim, with
  the run's own right to merge, and only at the head that a reviewer agreed to. It
  asks GitHub each time that the pull request is open, no draft, on this repair's
  branch in this repository, goes to the default branch, and has no failed check
  and no unfinished one that the branch may require. GitHub then merges that head
  or nothing. It asks for no merge while a review is owed or GitHub calls the pull
  request blocked, because an administrator's login would bypass the rule.
  An agent of `/implement-epic` names itself with `--repair`. While it has the repair,
  a command with another name or with none is refused, also when who has it can't be
  read. After an hour of silence another agent gets it, also when the first one was of
  a session that broke off, and what was reviewed for the branch before doesn't count
  any more. One rule holds for all that an agent does to the claim, its issues and the
  merge: the command takes the repair's lock on this machine, then looks whether the
  agent still has the repair. A replacement takes the same lock, so nothing of the
  first agent comes after it. An agreement is for the agent that had the review made,
  and each review writes into a directory of its own.
- Once the operator has cancelled the epic's run, or while the session hasn't read a
  hold of theirs, `land` merges nothing. It looks for that at each step and again right
  before each request that could merge or queue it, and takes a pull request that
  waits in the merge queue out of it. When that can't be read, nothing merges either.
  The agent may have ended while the queue still had its repair. So the cancellation
  itself takes that out too, for every session of the loop. What it can't reach, or
  what was ready for others and a person may have queued, it names in a `still` line.
- That agreement comes from `larch red-main review`, which starts one external
  reviewer without the right to write, and it stays in a private file of the
  session. An agreement in the claim or on GitHub counts for nothing, so whoever
  takes a repair over has it reviewed again.
- In a repository with a merge queue it asks to go to the front, and takes an
  ordinary place if GitHub refuses that.

On GitLab the same command goes by the pipelines of pushes to the default branch
(#10537). Every job counts unless it may fail, and a pipeline that failed without a
failed job, as by its configuration, is a failure of its own. So do the pipelines
that these start, in the project or in another one that the account may read, and
the statuses of other providers. Pipelines of a schedule, a person or the API don't
count. The 3 newest are read, and up to 10 where one of them failed or a claim waits
for one. Where the list of the 50 newest of each kind ends before that,
`RED_MAIN_UNREAD` says so. A job of the project that failed on GitLab's own machines
before its script began is run again once, when that is the newest result of its
check. One that they fail twice is named in `RED_MAIN_UNREAD`.

- Larch writes these into the project: the ref `refs/larch-repair/v1`, which
  GitLab's pages don't show, the issues named above, and the repair's branch and
  merge request.
- GitLab's API can't change a ref only if it is still as it was read, so the
  person's own Git does it: `git push --force-with-lease` with the value that was
  read, for this ref alone. It runs in an empty repository in the temporary
  directory, without hooks, by the address of the project that GitLab gives, and
  with the login that Git has for it. The commit has the name and address that
  Git is set to.
- Where the project or the login doesn't allow that push, or Git has no password
  for it, nobody claims the repair. `/implement-epic` says so
  once in a run. Only a refusal that the server names counts, or Git's own word
  that it has no name or password (#9576). Any other failure, as of the
  connection, of a ref that is locked or of the commit on this machine, may pass and
  is tried again. A word in
  the project's address counts for nothing.
- `larch red-main land` merges by the project's own method, and only a merge
  request that GitLab calls mergeable and that owes no approval. It merges
  nothing while a landing on this machine has an approval rule of the project
  lifted. A lift from another machine it can't see: GitLab shows a lifted rule as
  one that needs no approval, which is how it shows an optional one. So a repair can
  merge without its approval in that time. A head without a
  pipeline waits for one.
- No test of larch reaches a real GitLab. The tests use a stand-in for its API and
  the installed Git with a local repository. That GitLab takes a push to this ref
  is an assumption.

The ref is removed when nobody repairs and every repair is proven or given up.
To take a claim away by hand, or before larch is no longer used in a repository,
delete it with `git push origin :refs/larch-repair/v1`. The next session starts
again from the forge's runs.

### Validation receipts

`make validate` checks a commit on a developer's Mac and pushes the ref
`refs/larch-validated/v2-<tests>/<tree id>`, which names the tests that ran. It
spares another run of the same files, also for `/release`, and answers for no check of a
pull request. The receipt guards against forgetting a
check, not against forging one: anyone who can push to the repository can write
such a ref for any tree. It is no evidence against a malicious author, and no
reader may treat it as such.

- The checks run the commit's own code as the developer. On macOS a sandbox
  closes `~/.config/gh`, `~/.ssh`, the keychain, git's files of passwords, the
  directories that `GH_CONFIG_DIR` and `XDG_CONFIG_HOME` name, and the sockets of
  ssh agents to them. Variables with logins are removed: no check, on any
  system, gets one that `crates/larch-core/data/credential-names.mk` lists, and
  neither does a recipe of the Makefile. When `XDG_CONFIG_HOME`
  names `~/.config` or a directory above it, only the logins in it are closed,
  since git can't run without its settings. Without `HOME` or the sandbox, no
  check runs on macOS. Other files stay in reach.
- The sandbox guards against accidents, not against malice. `ps` runs outside,
  since macOS starts no setuid program in a sandbox, and a check can read the
  environment of the developer's processes through it. The Makefile and the
  driver of the commit run outside too, since the driver pushes the receipt.
  Never run `make validate` on code from a fork.
- `make push-check` closes its linters and its policy scan off in the same way. The
  scan may start a larch that a validation of another clone on the same Mac has built.
  It works on a checkout of the pushed commit in `~/.cache/larch-validate/trees`, a repository
  without the clone's hooks. Of its settings it has only the addresses of `origin`, without a
  password or token in them.
  Its Clippy, build and tests run the clone's own code like a `cargo test` of the
  developer, outside of the sandbox and without the variables with logins.
- To start the test programs itself, the worker has Cargo list them with their
  settings. The runner that prints the list passes on only settings that
  `suite.rs` names one by one, none of them a login. The worker reads it from a
  pipe: it is in no file, and no failure shows it.
- `gitleaks` reads the commits that a push would add before any ref is pushed,
  also when the tree has a receipt already.
- The checkout must be clean, and its commit and tree the same before the run,
  after waiting and before the receipt is pushed. A followed file
  changed while the checks ran leaves no receipt, also when the edit was taken
  back, and neither does a new file beside one. In the top directory, and in one
  with a `Cargo.toml`, a new file is seen only while it is there, since the checks
  write into them. The receipt is read back, and counts only if its commit has the
  tree in its name.
- Old receipts are removed under a lease on the commit they name, and only after
  a complete list of open pull requests was read. The command changes no other
  ref.
- Tools are downloaded over HTTPS and used only with the pinned checksum. The
  Python linters have exact versions without checksums, as in CI.
- It signals only processes that it recorded, each by pid and start time. The one
  exception is the target `validate-watch-worker`, which ends the program that
  called it if that is the supervisor of a removed watcher (`docs/validate.md`).

### Design

Issue text, feature text, plan text, findings, ballots, scout output,
architectural guidance, and operator refinement text are untrusted evidence.
Inline prompt renderers redact and escape these blocks. Path-only handoffs pass
validated paths and never relay file bytes through `KEY=value` output. Rust
`render specialist` and `render plan-review` composition lives in
`crates/larch-cli/src/rendering_commands.rs` and
`crates/larch-cli/src/plan_prompt_commands.rs`. Both reuse the canonical
`larch-core` untrusted-content wrapper.
`crates/larch-cli/src/rendering_commands.rs` also owns `render voter`.

The Step 1d.7 outline is binding only after operator approval. `--skip-approve`
removes that human review for the outline and final plan. Use it only when issue
and refinement input are trusted or generated by a controlled pipeline. It does
not disable size, validation, finding-apply, or persistence gates.

The plan-size override becomes authority only through the typed operator-action
command, which records the plan hash and independently computed trigger reasons
under the validated design root. Gate B may re-arm that hash after an automated
rewrite only when every live trigger reason was recorded with the decision. A
new reason or direct review re-entry revokes the authority. The plan-authored
`oversize_override` trailer alone never suppresses the gate.

`larch_adapters::validate_design_tmpdir` confines design state before any
quiet-log, result, pause, or publish write. Pause markers bind
the issue, repository, run, snapshot, and allowed recovery branch. Restore uses
a staged tree, validates every path and required artifact, and installs only
after the complete snapshot verifies. GitHub issue markers remain editable by
collaborators and are not an authenticity proof.

The Rust `plan-review step3-mav` transaction reads only allowlisted session and
result-envelope keys. PID-keyed current-session links must pass the shared
trusted-link check, result envelopes must be regular files, and its warning,
phase, and tally-support writes remain confined to the validated design root.

Dialectic drafter, debater, judge, and assessor output is advisory model data.
It cannot edit `plan.txt` or clear a gate by declaring itself safe. Compact
digests reach approval surfaces through untrusted framing. Operator text uses a
file-backed request and never enters shell argv through interpolation.

### Implementation and shipping

The approved plan limits scope but remains untrusted text. `/implement` passes
it to coders and reviewers as evidence. The dispatcher validates the manifest,
branch, history, changed paths, submodules, and worktree before it stages or
commits. Model-authored commit text passes through secret redaction before Git
receives it.

Preflight rejects closed or managed issues, audit reports, live blockers, and
missing design state before session setup. A `[DESIGNED]` title is mutable
GitHub metadata, not proof of plan identity. `--force` may skip semantic plan
review and the designed-prefix check. It cannot admit a missing or malformed
`larch:plan`, suppress later branch or worktree gates, or turn issue prose into
an execution plan. Every admitted bypass is recorded. Blocker lookup still has
its documented fail-open behavior when GitHub dependency reads fail, so an API
outage can produce a false negative.

`crates/larch-cli/src/ship_pr_commands.rs` owns the active post-review
pull-request, CI, merge, resume, and post-merge state machine. It consumes typed,
bounded, redacted result envelopes. Pull-request creation and updates require
current scope and coverage artifacts. CI fixes receive a bounded redacted
digest, not raw failed logs. Conflict fixers receive validated
repository-relative paths and may edit only the named conflict files. The Rust
owner controls staging, rebase continuation, and lease-protected push. Rust
owns `merge pr` and `merge wait` through the verified process boundary.
`implement-finalize postmerge` runs in process, while terminal teardown applies
its issue-title rename through the typed tracking-issue owner. Every create,
merge, queue, and title mutation is followed by a typed GitHub read-back.

Rust owns the canonical initial ship-state schema and the Step 8 result-env
schema. `ship seed-initial-state` validates the session root, contained state
path, identity fields, manifest shape, line-safe values, and create-only gate
before a private atomic write. The Rust Step 8 child invokes the lifecycle owner
in process, requires a typed outcome, normalizes scalars, and writes the
contained result env before it forwards JSON. The Rust `ship pr` command is the
sole lifecycle owner. Symlinked destinations, unsafe parents, relative or
escaping result paths, and missing outcomes fail closed before publication.

Recovery never applies pre-merge mutations to a merged or closed pull request.
A resumed lifecycle performs a typed pull-request read before checkout or Git
mutation. Rust-owned manual reconciliation first proves the run, manifest,
repository, and merged pull-request identity, then rewrites all three durable
state layers, clears every stall and bail overlay, publishes the sentinel and
manifest fields, and verifies the postconditions. Assessment waivers and state
artifacts stay inside the validated run root and bind to the current run
identity.

### Review

Plans, diffs, findings, reviewer prose, votes, and dynamic scout notes are
untrusted. Review prompts use fixed trusted templates. Scout output can supply
file or aspect hints but cannot add commands, tools, scope, or output grammar.
Accepted findings still pass through the fix-coder contract. Unsafe or
out-of-scope instructions in finding prose are ignored.

The code-reviewer security lane covers injection, authorization, secret
handling, cryptography, deserialization, SSRF, path traversal, and dependency
risk. Namespaced context tags and a data-not-instructions preamble reduce prompt
injection but remain model-level conventions. Dynamic prompt bodies with
reserved slugs, unsupported focus areas, unsafe closers, or standalone YAML
fences are rejected before reviewer dispatch.

Review retry metadata is parsed as JSON arrays and closed typed fields, never
with `eval`. Tool-specific argv shapes, timeouts, prompt paths, workdirs, output
containment, and sentinels are validated before replay. Invalid outer-launcher
metadata cannot fall back to an inner command that skips launcher-owned checks.

Review and plan-coverage snapshots are untrusted local state. Readers require
a contained non-symlink root, regular no-follow files, complete artifact sets,
and identity matching the live plan, diff, and run. A partial, stale, malformed,
or unsafe present set fails closed. Snapshot creation and cleanup never rewrite
an unsafe pre-existing tree.

### Research

`/research` is best-effort read-only for the repository. Its skill-scoped
`scripts/deny-edit-write.sh research` shim delegates to the Rust-owned
`hook deny-edit-write research` gate. While a fresh activation sentinel exists,
it mechanically confines only Claude's matched `Edit`, `Write`, and
`NotebookEdit` calls to canonical `/tmp` and the larch cache sessions root
(`~/.cache/larch/sessions`, the larch-owned session scratch tree, so a nested
`/issue` can write its session-setup tmpdir body files). It does not cover
`Bash`, child `Skill` invocations, or external subprocesses. `allowed-tools`
does not add confinement.

Research Cursor and Codex lanes run against the working tree with write-capable
user privileges. Their non-modification rule is prompt-enforced. Synthesis and
revision subagents have their own permissions, and the parent hook does not
propagate. Operators who require a stronger read-only posture must constrain
Claude Code permissions and external tool visibility or avoid those lanes.

Successful research publishes the full report to GitHub unless `--no-issue` is
set. Reports can contain internal architecture, private infrastructure, or
security-sensitive analysis. Use `--no-issue` for sensitive work. Outbound
secret redaction is a backstop, not a classifier for internal URLs, PII, or
domain-specific sensitive content.

### Triage and issue filing

`/triage` treats issue content, repository content, Git output, probe output,
and model verdicts as untrusted. It activates scratch writes only after the
security, repository-target, and immutable-main gates pass. Reproduction uses
the named fixed probes from the triage contract. Issue-supplied commands,
credentials, destinations, and mutations are forbidden.

Duplicate and dependency triage reuses `/issue`'s newest-first snapshot helper,
admits open rows from at most 100 issue records, and does not paginate into older
history.

Before every public mutation, triage rechecks security classification and
freshness. Uncertain security classification routes to private disclosure and
no public issue mutation. Allowed edits and closes pass the expected
`updated_at`, current state, redaction, operator authorization, and exact
read-back contracts in `crates/larch-cli/src/triage_commands.rs`, over the
grammar in `crates/larch-core/src/issue/triage.rs`. The typed Rust
issue-dependency adapter applies the same security terms and exact security
labels across the target title, body, and every bounded comment page before a
triage-controlled public dependency mutation. The service transport and
pagination contract is canonical in
[`supply-chain-credentials-and-services.md`](supply-chain-credentials-and-services.md#pull-request-review-and-dependency-operations).

`/issue` treats fetched issue content as an untrusted corpus. Its delimiter
wrappers are prompt-level defenses. Its candidate snapshot is a mechanically
bounded, newest-first list of at most 100 issue records. Open issues and closed
issues inside the configured window are admitted from that list; a remaining
older tail is explicitly reported as omitted from deduplication and dependency
analysis. A refused fetch names its real class, including the transport-limit
case, and never mislabels the transport bound as a network, authentication, or
rate-limit failure. Deduplication runs through a
read-only verdict agent that cannot mutate the repository or the forge. Issue
creation uses the scoped live-mutation gate and outbound redaction. Public issue
text still requires prompt-level removal of internal URLs, PII, and sensitive
context that token-pattern redaction does not cover.

Dependency edges come from filing, from an approved plan, or from an explicit
`/block-issue` request. No command holds the authority to scan the backlog and
rewrite, close, or re-link the issues it finds there.

Right before a dependency write, both forges recheck its target, the blocked
issue, whether or not the caller supplied a timestamp. A closed target is
refused, and so is one that carries a lifecycle state or a clarification label,
or opens a larch marker outside the `/triage` block, however the marker is
spaced and even when it is malformed. GitHub reads the lifecycle from the title
prefixes in `LIFECYCLE_PREFIXES`. GitLab reads it from the configured status
when the item has the status widget, and from the configured labels otherwise.
A GitLab target with both lifecycle labels or with no readable status is
refused too. Evidence that is not whole refuses the write: a GitHub body or
comment body that is missing or no string, a GitLab description, status, or
labels widget that is missing its content or repeated, labels with a further
page, and an answer for another work item than the one the write names. An
explicit null body or description is an empty one. A checked GitLab write reads
the configured lifecycle names, so a malformed setting refuses it. The caller
names its `DependencyTargetCheck`:

- `Enforce` also refuses a target whose labels, title, body, or comments read as
  a security report. The `BLOCKS` edges of `/issue`, `issue add-blocked-by`,
  triage-controlled `/block-issue`, and the issues outside a `/design` split use
  it.
- `SkipKeywordTriage` skips only those security keywords. The leaf edges of
  `/epic` and `/audit-epic`, a direct `/block-issue`, and the pieces of a split
  use it.
- `OwnTarget` checks nothing. It is only for an issue the same operation just
  created, the epic a leaf is attached to, the epic that `/implement-epic`'s
  `move` takes an issue out of, the issue a `/design` run is splitting, and the
  tracking issue on which an `/implement` run records the
  follow-up of its partial-scope disposition. That last caller,
  `implement scope-disposition record`, asks for it in process. Before it files
  the follow-up or comments, it refuses a repository, tracking issue, or run id
  that differs from the ones the run persisted in `bootstrap-routing.env`,
  `parent-issue.md`, and `session-env.sh`. One of those records must hold the
  issue together with the run id, and one the repository together with the run
  id. Incomplete records that agree only between them are refused. No flag of
  `issue add-blocked-by` lifts the check.

`/epic` and `/audit-epic` refuse a proposal before they file anything when a
new leaf that something else blocks opens a larch marker, because its edge could
not be written afterwards.

An edge that is already as asked needs no write and no check. A caller that
supplies a timestamp also gets the freshness comparison and a fresh timestamp
on its receipt.

### Rejected analysis

`/rejected-analysis` treats published findings and run-log prose as untrusted.
Preparation reads a newest-first snapshot of at most 100 open issues through
the typed GitHub service and reports when older issues are omitted from overlap
checks. An unavailable snapshot still fails closed. It reads only contained regular run-log files and
bounds each input before parsing. Verifier prompts wrap the candidate, pin the
expected file location, and demand the closed verdict format. Launchers use
their read-only posture and dirty-tree backstop. Replies must bind to the
candidate path. Ledger, sidecar, and issue batch fields are TSV-sanitized
before persistence.

Confirmed non-security findings are filed only through `/issue`, preserving
redaction, deduplication, and dependency handling. Finalization reruns the
security classifier. Confirmed or uncertain security findings never enter the
public filing batch.

### Architectural assessment

Architectural knowledge, materialized diffs, assessor output, route detail, and
diagnostics are untrusted evidence. `architectural-assessment materialize` owns
deterministic diff filtering, input fingerprints, durable state, coverage
reuse, and reassessment requests. The read-only `larch:arch-assessor` reads only
the supplied paths and authors every requested assessment kind.

`architectural-assessment submit` revalidates HEAD and diff identity, parses the
closed state and note grammar, redacts the note, reapplies its size cap, and
publishes atomically. A first-submission guideline deviation cannot inject an
`Exception:` block. Only the documented decline path may add a validated block
with rationale, author tier, and date.

The main workflow does not author, repair, or inspect assessment prose on this
path. Stale, malformed, incomplete, unavailable, or mismatched results do not
clear the gate. A fresh assessor judges every repair. An invariant violation
hard-stops after the bounded fix ladder; no waiver or operator override accepts
it. Rust owns architectural preparation, design-time knowledge reads, note
presentation, design-assessment persistence, and implement assessment writes.
All render and run-log consumers use the Rust `read` commands and do not parse
the repo-root knowledge files. The active Rust `ship pr` owner
consumes only identity-validated durable notes, follows the closed outcome
grammar, binds fork assessments to `upstream/main`, and redacts note text before
PR composition. The Rust Step 8 dispatcher carries
closed route requests without interpreting assessment prose.

### Destructive and background workflows

`/set-up-fork` verifies the immediate fork parent through the
typed GitHub service, reads repository state through `RepositoryRead`, and uses
only closed `GitCli` mutations. It prints exact branch identities, requires
explicit confirmation, and reprobes immediately before its scoped destructive
mirror push. A confirmed sync can delete or overwrite fork branches and tags.
Remote renames record typed inverse operations, changed config values are
snapshotted, and both are reverified after rollback. URL overrides remain
operator-supplied test-seam trust inputs.

Rust-owned `/clean-larch` and SessionStart cleanup use fixed roots, name
allowlists, age gates, bounded nested-activity checks, and symlink rejection.
On macOS the fixed root `/tmp` is a link to `private/tmp` beside it. That one
link is followed, and only for the fixed root.

One place decides whether an entry may go (`Cleaning::stays` in
`crates/larch-cli/src/cleanup_commands.rs`). It is asked before an entry is taken
up, and again as the last thing before the removal: under the activity lease, so
that no session can publish a pointer, and with the registry of jobs locked, so
that no job can start. Where processes work is read anew each time.

What goes: an entry of the user's with nothing newer than the retention in it,
which in a temporary root also needs a name of larch's; and at any age and by any
name the directory of a session setup whose owner is proven gone. These stay, and
are named with the reason:

- a directory that a session's pointer or the environment names, or that has such
  a one in it, also behind a link;
- one in which a process works, or when that can't be told;
- one with a registered background job;
- a session setup that isn't finished and whose owner isn't proven gone;
- one that can't be read, or has a symbolic link in it;
- a lock (`*.lock`): one that is held isn't written to, so its age tells nothing;
- one that has, at any depth, a lock that is held, a lock that is a directory, or a
  session's setup that isn't finished and whose owner isn't proven gone: `TMPDIR`
  or the cache of a session may lie in it. A lock file that nobody holds doesn't
  count there, since ended sessions leave theirs;
- one that was old at the first look and has something new in it at the last,
  right before the removal, as when the end of a dead background job was recorded
  in it. It counts as new from then on;
- in a temporary root, and for an abandoned setup in any, one with a git
  repository in it, bare or not;
- one with more than 10,000 entries: it can't be looked through.

Entries of other users stay too. Only their number is told, since anybody can
write a name into `/tmp`. A pointer that can't be read or whose value is empty or
no absolute path, or an unavailable lease, keeps everything. A stale pointer itself
goes only when what it names is proven gone: a look-up that fails for another
reason, or such a value, keeps it. Retention is no lock for a stale session that
nothing names. What goes is deleted for good. Of each root, stderr names the first 20 entries
that went and the first 20 that stayed, then how many more there are, and a root
that is skipped or vanishes meanwhile. A cleanup started at a session's start
writes that into its log (`scripts/cleanup-sessionstart.md`).

`/implement-epic`'s step owners and fixers run as `larch:epic-owner` and
`larch:epic-fixer`, which hold file, search and shell tools and no MCP tool, no
skill and no SendMessage. The fixer has no Agent tool, so it can delegate
nothing. The host can't limit which agents an owner starts: its brief does. The
tool list is no sandbox, since both have Bash: what they may push, merge or
delete rests on the brief, larch's commands and the operator's permission rules,
as before. On a host without these types they run as `general-purpose`, with
every tool of the session, under the same brief.

Under protocol 3, which no epic can choose yet, the session runs as
`larch:epic-session`, with Agent and SendMessage and no Edit, and a step's owner
as `larch:epic-child-owner`, which can start no agent. Neither has an MCP tool.
Bash is no sandbox here either.
An owner's or a fixer's handle is refused by each verb that writes the state
tables, the waiting list or the run's limits, or that files for the epic: those
are the session's. That keeps an honest agent to its step. It is no sandbox,
since the explicit arguments stay open to who has Bash.

Where the final review's resolution takes a remedy back, larch closes the step's
open PRs alone: those of its row, its transfer and its rounds' records, and of
its reservations and its review's inputs each one that something else shows to be
the step's too. A PR that two steps claim closes nothing: the command names it.

What an owner writes about a rule of its repository becomes an issue in the
step's own project alone. `found --outside` refuses another project, and the
operator is asked. What reads like a security matter, and all that comes from a
step that repairs a private finding, stays in the step's directory.

Whether a checker may raise a repaired defect once more is larch's to say, in
the brief that larch writes. The description of a PR and the step's note stand
beside it in `note.md` as evidence, and allow nothing.

Under protocol 3 too, the driver of an epic's final
review runs as `larch:epic-driver`, with file and search tools, Write and Bash,
and no Edit, Agent or MCP tool. Its handle runs one verb, `grand-turn`, which
takes answers alone: a call that would write the state, a step's record or an
issue is refused by that handle, and the verb files nothing itself: the
session's job does. Bash and Write are no sandbox here either. So
the command takes no count, result or hand-back from the driver: it computes
each from the reviewers' and the driver's checked answers, and refuses a record
that says otherwise. What the driver reads of several projects stays on the
machine: only the findings worded for one project are posted there.

`/implement-epic`'s `clean` deletes only the entries of a merged step's
`steps/<step>/clones/` directories in the run directories of the same epic
beside the current run. Those entries are the directories `brief` makes for
workers and the `<step>-<n>` clones `clone` makes. It follows no symlink,
needs every PR of the step merged on the forge at that moment, whatever the
state table or a hand-back says, at the agreed head, at one that makes the same
change, or at one the operator settled. It takes `--prs` only when they are the
recorded set or, with none recorded, are shown to be the step's and no other
step's (#9788). It keeps any clone a running process works in, or every clone
when it cannot read the processes, and any clone with uncommitted changes or
commits not pushed, those only a tag of its own names included, or whose git
state it cannot read, a directory of files with no `.git` among them.

A `merged` hand-back is a claim, not evidence: `record` completes the step only
when the forge shows each of its PRs merged and names the merge commit. `step
close` of an agreed step asks for the same merges. A merge at another head than the
agreed one is no review of that head. Unless it makes the same change, the step
holds what waits for it until the operator's answer is recorded.

An owner's `transfer.json` and its evidence are claims too. They authorize
nothing and pass no gate: `advance` compares each PR's state, head and target
with the forge before and after CI, ends at an owner when the words of the
step's note changed since the push, runs the ordinary first review, and its
hand-back goes through `record` and `land` as an owner's does. Words are all of the
note but larch's own records, each known by its whole form, and a `left:` entry
only by the step's `left.tsv`. So a person's rule that begins like a record still
ends it, and the reason names the new text. `advance` starts
only once the harness's records show that no agent of the step may still act,
and one lock lets one call work on a step. A drain, a tripped tripwire or a
`handback.md` changed after its record stops it after each wait, before it
writes or posts. A damaged, empty or lost `transfer.json`, `advance.json` or
`next-phase` holds the step until it is put right or set aside with
`advance --drop`. The evidence stays in the step's directory and must hold no
secret or private finding.

While a step is open, `/implement-epic` deletes only the `target` directory at
the top of an ended agent's clone, and only when cargo marked it and git tracks
nothing in it (#9467). It does so in the same places and with the same symlink
and process checks. `fixer-check` and `checkpoint` do it for a fixer whose
hand-back was accepted, and `checkpoint` for an owner that has handed back or
was replaced. A fixer's clone here is one made for it, `clones/fix-<k>`. An
owner's clone it was handed (#9744) stays its owner's: `fixer-check` never frees
it. In the current run an owner's clone also waits, through any replacement,
until the newest owner hands back a verdict other than `more`, because the
successor works in it; a hand-back that cannot be parsed frees nothing. While a
fixer may still run, no clone of the step's ended owners is freed. Where
`checkpoint` cannot tell that the agent has ended, it keeps the directory and
says so.

`brief` hands an owner's clone to a fixer only after it has checked that the
path is a real directory made for that step in this run, holds no reviewer's
files, no open git operation and no uncommitted change, and has every open pull
request's branch at the head the forge reports. On any doubt the fixer gets a
new empty directory.

SessionStart maintenance hooks are fail-soft and non-blocking. They must not
turn local paths, logs, or subprocess diagnostics into advisory instructions.
Automated merge remains gated on validated pull-request state and green
required checks. Immediately before mutation, the Rust pull-request owner uses
a fixed GraphQL read to determine whether the PR's base requires a merge queue.
An enabled queue receives the fixed `enqueuePullRequest` mutation with the
verified head object ID and without an admin bypass or branch-deletion request.
Durable state records queue acceptance only after bounded GraphQL read-back
observes the same head in a queue entry or completed merge.
It distinguishes that acceptance from completion, and post-merge work waits
for an observed `MERGED` state. A policy-read failure stops before mutation.
Direct admin merge remains the no-queue fallback.

`merge pr` judges the CI at the verified head once more right before each merge
try, by the same read as `/implement-epic`
([check producers](#implement-epic-check-producers)): what classic protection
and the rulesets of the PR's own base branch require, each check bound to its
app, and every other check at the head. A required check without a result, and
any check that failed, was cancelled, still runs or waits for an approval, stops
the try, and the answer names it. `ci wait` names it in `OPEN_CHECKS` when no
check goes on, and at the end of its time. A skipped or neutral check counts as passed, as
it does for GitHub. Where GitHub refuses to show the whole protection or the
rules, no admin merge is tried: the ordinary one is, which GitHub's own state of
the PR can refuse. A read that fails otherwise, and an answer that can't be
understood, stop the merge. The token has to be allowed to read the
repository's Actions runs, also where other providers give the checks. `ci status` and `ci wait` call a
head passed only by the same rule.

The development-only release command follows the normal queue path, then
resolves and tags GitHub's recorded post-merge commit. It does not request an admin merge, a queue bypass, or a
repository or ruleset change.

Under protocol 2, `/implement-epic` may merge a GitHub PR that owes only an
approval with one admin merge at the agreed head (#9199). It first reads the
PR and its base branch's requirement again, and refuses a required merge queue
or a token without the bypass right. Under the project's approvals lock it
caps lifts at `APPROVALS_LIFTS` per PR (3 by default) and asks the caller's
authorization once more. It sends the agreed head as the merge's expected
`sha` and changes no repository, protection, or ruleset setting. Its PR notes
name only the authorization's kind and reference, never the operator's words.
A lift on either forge sends only the merge method its requirement and its
authorization were checked for (#9774). A refusal of that method ends the
lift, and another method is another lift, checked, authorized and counted
afresh.

The run's GitHub calls name a branch in a URL only percent-encoded (#9755), so
a `#`, `?` or `%` in its name cannot make them read the protection, rulesets
or `.larch-keep-approvals` of another branch, or delete another branch.

Just before each merge, enqueue and lift, a protocol-2 landing reads the PR,
the step's row and its dependencies again (#9767). Where the forge insists on
the target's tip, it sends no ordinary merge and no lift at a head that lacks
it as last read. Rules that can't be read count as insisting while an approval
is owed. Elsewhere it merges a stale base as the forge would (#10203), so CI
after the merge is the first to test the two together. A PR or
comparison it can't read ends the landing. Without an authorized lift, a PR
that owes an approval keeps its branch as it is. A target that advances after
the last read is stopped only by the forge's own up-to-date rule or queue.

On GitLab, which has no per-MR bypass, the same protocol-2 lift (#9198)
changes repository settings: it lifts the project's approval settings that the
MR owes, and the MR's own rules, for one merge at the agreed head. It does so
under the same lock and cap, within a window capped by
`APPROVALS_LIFT_SECONDS` (30 by default). Before any write it records each
setting's value, and each other MR whose auto-merge it pauses, in a state file
outside every run directory. Every exit, including HUP, INT and TERM, writes
back each setting that still holds the lifted value and sets the paused MRs
again. A setting a person changed meanwhile is left as it is. A lift left
unfinished keeps the lock, and every approval read of the project reports it
until a restore puts it back. Its notes, like GitHub's, never carry
the operator's words.

A stop signal ends a landing at once at an ordinary wait. From the moment a
lift may change a setting until its restore has ended, and while an earlier
lift is being recovered, the landing keeps its project's lock and ends only
afterwards (#9774). It looks for a signal just before each privileged change.

A landing's or a reformat's output file is evidence, not authority (#9780).
`land-record` and `reformat-record` change a step only for the whole result of
its current attempt, whose digest the command itself kept in the step's
directory, and only for PRs and heads that are the attempt's and the step's; a
completed landing or a reformat's PR must read the same on the forge, a
reformat's from a branch of the step's own project. A file with no `attempt`
line needs the step's own finished job that printed it, a success too. A
refusal names the attempts and digests, and quotes a line of the file only
once its digest or its job shows where it comes from. A file with no landing
line proves nothing (#9787): the step is then merged only when the forge shows
every PR merged at a head the review covers, no job or lock of the landing is
left, no approval is left lifted and no sent merge is unchecked. What a
landing's recording is to change is kept before its first change, and the step
is held until its receipt, so a cut-off recording is completed and not made
twice.

A protocol-2 landing first recovers its project (#9774). Holding the project's
landing lock, and before it trusts or changes anything there, it restores each
state file of that host and numeric project id not marked restored, and of no
other project. It reads and writes the settings and auto-merges and posts its
notes by that id, wherever the project was moved, and never by its path, which
can be given to another one (#10222). A project that can't be read by its id has
nothing written, and neither has one that a state file of another name records.
A state
directory, lock or state file it can't read, or a live process that holds the
approvals lock, ends the landing with nothing changed; only a state directory
that was never made counts as clean. An approvals lock is abandoned when its
process has ended, or when its line records another start than the process
with that pid has now. Where no start can be compared, it is also abandoned
when that process runs a program other than larch, and a process whose
program can't be read still holds it. A landing killed in the window thus
leaves its record, and no later landing on that machine merges under its
lowered settings.

Under protocol 2, every session's start and every checkpoint run that restore
over every leftover state file on the machine (#9200). A restore that leaves
anything lifted, or can't run, stops the run for the operator, and so does a
landing whose lift was left behind. That landing also files an issue in the
MR's project naming each setting still lifted and the call that restores it,
so the project's maintainers learn of it even when the operator isn't
watching. It does so before any log or file write that could fail, and reports
such a failure beside the incident, never in its place. The issue names no
operator words and no other project. The landing and the recovery of an
earlier lift find, comment on, create and read it by the project's recorded
number (#10378), outside the GitLab issue owner, which goes by paths: another
project that has the path by then gets nothing. The text is redacted and its
quick actions are escaped, the client's write lock is held, and a new issue
counts as filed only when it reads back as it was sent. A failed lookup of
the open issues files a new one.

The active Rust `ship pr` path reads repository state through `gix`,
executes fetch, rebase, and push only through the closed Git CLI adapter, and
pushes with an exact observed remote-tip lease. Its GitHub owner reconciles an
ambiguous create before retrying, repairs an adopted PR body without replacing
its title, and performs a fresh typed read-back after every mutation. A stale
qualified head owner or branch, base, state, draft flag, or redacted body fails
closed.

## Security Findings in OOS Workflows

Security-sensitive or uncertain findings are private. Never file them through
`/issue`, copy them into a public issue or pull request, include them in
published run logs, or fold them into an unrelated implementation. Follow the
responsible disclosure instructions in [`SECURITY.md`](../../SECURITY.md).

Review and design tally paths route security-tagged OOS blocks to the
session-local `security-oos-observations.md` sidecar. The sidecar never merges
into `oos-accepted-design.md`, `oos-accepted-review.md`, `oos.md`, or a public
issue batch. A non-empty sidecar keeps `OOS_PENDING=true` and blocks pull-request
creation until private disposition completes.

Public-boundary classifiers recognize these structured security signals:

- an unfenced canonical `focus-area=security` token anywhere in the block,
  heading included;
- a dedicated line-start `focus-area` field whose value begins with `security`,
  including values such as `security-hardening` and supported markup or
  separator variants;
- a block-opening heading that begins with `[security]` or `<security>`,
  optionally after `[OUT_OF_SCOPE]` or `[OOS]`.

Canonical tokens that appear only inside inline code or triple-backtick fences
are meta-discussion, not a security route. Neither is a dedicated field whose
label and value sit inside one code span; a label and a value marked up apart
are the field. An escaped backtick opens no code span. A later prose heading that merely
contains `[security]` is not an opening tag. External implementer manifests use
the same classifier, before and after sanitization. A title that opens with
`[security]` routes a manifest item privately; other security-looking titles do
not.

Fences are read by one shared scan. A record file that leaves a code fence
unclosed is undecidable, so nothing is published from it. That covers a file
that ends inside a fence, and one whose fence hides a record heading and then a
line that opens another fence of the same kind. The filing driver, the review
tally, and design preparation keep the text in their sidecar;
`oos serialize`, which has none, only refuses.

The filing driver first keeps every flagged accepted record without a
`Filed URL` in the sidecar, then files the public ones. It screens the public
batch and every item the publisher would read before the combine step sees them,
and whatever answer that step left, also when it failed. It screens every final
title and body part after capping, sanitizing, and splitting. It writes every
body file and reads all of them back once the last is written, before the first
issue is created. A flagged unit, a combine answer that cannot be read, or a
batch whose items are not its records holds the whole pass, because its sources
are unknown. A flagged combine answer is kept with the batch it was made from,
since it may omit a record. A sidecar that exists and cannot be read files nothing.

To finish after private disposition, remove each disposed record from the
accepted file, since a flagged record left there returns to the sidecar on the
next run. Correct what held the pass, such as an open fence, clear the sidecar,
and run `scripts/larch.sh oos file` again so the remaining records are filed.

Design preparation removes private records from a mixed batch, keeps them in the
design sidecar, and refuses an unclosed fence or a batch whose items are not its
records. The source `oos-accepted-design.md` keeps them, so the design run log
stages only its public records, and nothing of it while a fence is unclosed or
the items of those records are not the records one by one.

Classifier failure is private by default. It must never fall back to the public
OOS path. Manifest materialization and private-sidecar routing are Rust-owned by
`crates/larch-cli/src/oos_commands.rs` and
`crates/larch-core/src/issue/oos_batch.rs` behind
`scripts/larch.sh oos materialize-manifest`. Rust checkpoint enforcement is
owned by `oos_commands.rs` and `larch_core::issue::oos_disposition` behind
`scripts/larch.sh oos disposition-checkpoint`; the Rust filing driver in
`crates/larch-cli/src/oos_file_commands.rs` refuses post-checkpoint completion
while the sidecar remains.

`oos file` saves a receipt in `oos-filing-journal.json` before and after each
create, and puts a hidden key on the issue. The key is a digest of the
repository, run, source records, and body part, so it publishes none of them. A
rerun settles each uncertain create or close by reading GitHub, and files nothing
while one stays unsettled or a filing record cannot be read. Only an issue whose
body ends with the key counts as the filer's, and two such issues are refused. A
private-key block that never ends holds the pass, because its redaction would
drop the public text after it. Only issues whose
every part has its label and links count as filed. While other work is
incomplete, withdrawn, or unresolved, a filed URL does not clear the disposition
gate. The high-risk label goes only to issues that record a high-risk source.

Design Step 5b preparation and annotation are Rust-owned by
`crates/larch-cli/src/design_oos_commands.rs` behind
`scripts/larch.sh design file-oos-prepare|file-oos-annotate`. The owner keeps
accepted files, sentinels, and retry sidecars under validated, non-symlinked
temporary or cache roots. High-risk `oos-correctness` provisioning uses the
typed GitHub label service after the shared live-mutation gate accepts the
session context, matching run ID, and trusted design root; direct recovery must
instead name `--operator-invoked`. Label application reads the issue snapshot,
applies the field-scoped label replacement through `IssueMutationOwner`, and
accepts success only after read-back. Missing authorization or repository
identity, ambiguous slot mapping, or any label failure preserves the pending
marker and fails closed.

Review and design tally/aggregation modules retain their distinct source-side
classification responsibilities. Under receiving umbrella #7681,
`crates/larch-cli/src/implement_ship_commands.rs` owns Step 8 dispatch, typed
result-env publication, checkpoint exit mapping, canonical run-id resolution,
manifest stamping, run statistics, and the allowlisted atomic
`OOS_PENDING=false` transition. `crates/larch-cli/src/ship_commands.rs` and
`larch_core::implement::{ship_state, ship_result}` own initial state and result
wire validation and private publication. The sibling pre-driver,
pre-fix-rebase, route-exit, and assessment-handoff commands are Rust-owned by
`crates/larch-cli/src/ship_pre_driver_commands.rs`, including confined
result/handoff reads and shared-core ship-state patches. Rust OOS owners provide
block parsing, counting, title normalization, and post-checkpoint behavior.
These Rust owners are the sole OOS implementations. Rust tests in `implement_ship_parity.rs`,
`ship_pre_driver_parity.rs`, `ship_state_parity.rs`,
`design_oos_migrated_parity.rs`, `design_oos_commands.rs`, `oos_commands.rs`,
`oos_file_commands.rs`, `oos_batch.rs`,
`oos_disposition.rs`, and `oos_record.rs` cover Step 8 wire parity, manifest
materialization, field variants, private routing, and checkpoint refusal.

## Major Residual Risks

- A hostile same-UID process can inspect credentials in child environments,
  tamper with writable state, race path checks, and alter plugin data.
- Prompt wrappers reduce but do not eliminate prompt injection. A model can
  still misunderstand or disobey evidence framing.
- Some Claude, Cursor, Codex, Git, hook, and helper paths retain user-level
  filesystem access. Prompt-only read-only rules are not sandboxes.
- Pattern redaction does not cover every credential, internal hostname, PII,
  partial token, or domain-specific secret. Minimize captured and published
  text even when a redactor runs.
- GitHub collaborators can edit issue bodies and workflow markers. Freshness,
  leases, hashes, and read-back reduce risk but do not prove authorship.
- Dry-run, mutation authorization, and test-deny controls apply only to their
  documented entry points. They do not restrict arbitrary code with the same
  credentials.

## Epic

`/epic` treats input issue text, draft records, agent output, and child `/issue` output as untrusted. It applies one explicit approval gate; `--skip-approve` changes only that presentation wait. Normal filing uses `/issue`'s shared snapshot of at most the 100 newest issues. The standard proposal composer confines its snapshot, generic batch, optional dependency file, and three outputs below the snapshot's resolved scratch root. It rejects input/output collisions, moves each drafted dependency's reason into the blocked leaf's body, refuses a dependency without one, derives exact leaf identities and parser-normalized bodies in Rust, and publishes the durable proposal only after both companion outputs succeed. The skill persists immutable leaf identities and in-flight state before filing, confirms the child sentinel and machine counters, performs live authorization and freshness checks for every mutation, redacts outbound public content, and reads back the final native graph. Ambiguous recovery, incomplete dependency analysis, failed redaction, or missing verification stops the run without a replacement create.

**Proposal storage.** GitHub allows 100 direct sub-issues. Both forges use that limit, a 2 MiB prepared batch and 64 KiB of dependency rows, enough for all 4,950 acyclic pairs. The v2 record stores the approved order as fixed one-based ordinals. Each row names the title, exact title/body identity and state, plus the issue number, URL and id once bound. Edges use pairs of ordinals. The source context stays outside the record.

Leaf bodies form a JSON array split at UTF-8 boundaries into chunks of at most 60,000 bytes. Each chunk has its own `<!-- larch:epic-part:N -->` marker and framing. When the ordinal edge list needs a separate part, it occupies the last one. The writer checks the unescaped leaves and outbound text for redaction, writes comments or group epic notes, and verifies them on the same epic before publishing their ids and SHA-256 digests. Only the protected description can select a part. Authorship grants no trust. Resume and sync verify every id, hash, marker, ordinal, identity and graph. A missing part yields `proposal-part-missing`, an edited part `proposal-part-hash-mismatch`. Unreferenced comments cannot supply a new approval. A retry can reuse a byte-identical part. Neither owner consumes the other's comments.

Before filing, the writer reserves space for the remaining bindings and part ids. Every write checks the entire rendered description, including all owners' blocks, against 65,536 characters on GitHub or 1,048,576 on GitLab. `epic-description-too-large` preserves the previous description. Inline v1 records under either marker still resume. The compatibility body-file writer accepts only a validated inline proposal for the target and refuses to replace any existing proposal. Before committing a binding, the writer verifies the live issue number, title, body, URL and database id. A v1 record with a missing or opaque id acquires its database id only from the matching live issue. Local `proposal.json` stays self-contained.

**Recovery.** Before handing the batch to `/issue`, the writer checkpoints the in-flight identities and the newest issue number. Recovery pages through at most 500 issues in all states. It needs to reach that boundary before treating a missing identity as pending. The source exists even when closed. An empty all-state scan cannot establish or confirm the boundary. A legacy in-flight record without a boundary requires a positive match. Only one open issue with the exact title and body can bind a leaf. Closed, changed or ambiguous matches stop recovery. A truncated scan that cannot prove coverage stops with `incomplete-in-flight-recovery`. On a prepared resume the full record must still match the parent-approved files before any missing batch is published.

Nested `/design` and `/implement` partitions use a narrower prepared-artifact path. The child accepts it only with immutable parent lifecycle context, one numeric managed issue, `--skip-approve`, and the complete internal flag group. The legacy `/umbrella` alias refuses that internal group, so its own lifecycle context never stands in for a nested partition. Input and dependency files must be contained regular files under the declared parent scratch root. `/epic` parses and bounds the exact generic batch, rejects malformed or cyclic dependency graphs, persists deterministic leaf identities and an atomic child-local dependency copy before any create, and keeps `/issue` duplicate detection enabled. Filing consumes that copy instead of rereading the parent TSV. The parent approval covers only those exact leaves and edges; the child cannot re-decompose them or ask a broader second question.

The initial GitHub conversion uses the centralized issue-mutation owner before any leaf filing. It refuses pull requests before staging any comments. Later checkpoints keep the title and approved partition, including all previous bindings. The writer rechecks title, state and body after posting comments because a comment can advance the timestamp. Retrying the first publication with a changed timestamp requires the original approved snapshot, matching live source and exact first staged part on the same epic. GitLab saves local scratch before posting notes. Orphan comments or notes alone never authorize resumption. The owner accepts an open `[DESIGNING]` or `[IMPLEMENTING]` source only when the target title preserves the complete source title after replacing its lifecycle prefix with `[EPIC]`, and it requires the complete prior body to survive inside the new body. A separate adoption mode accepts a record-less open `[UMBRELLA]` or `[EPIC]` only after typed GitHub reads prove no direct sub-issues and no open blockers. Closed blockers are already satisfied, and adoption never fetches blocker bodies. That mode keeps the exact existing title and preserves the complete original body in the new body. Both modes require the new body to carry the `<!-- larch:epic-proposal` marker; the legacy `larch:umbrella-proposal` marker is read but never written. `epic mutate` also refuses a standard conversion whose title is not `[EPIC] <title>`. Both paths redact before write and verify a fresh read-back. The child compares the live prepared-artifact hashes and deterministic leaf/edge shape to the persisted proposal, then writes a repository-, issue-, artifact-, and graph-SHA-256-bound parent completion sentinel atomically only after leaf and graph verification. The sentinel names the epic as the typed `owner/repo#N` reference. A record persisted before the epic switch, whose leaves open with the legacy epic wording, still proves its partition, and the sentinel always fingerprints the epic-form leaves the parent rebuilds. The parent rehashes both live artifacts and recomputes the graph fingerprint through the epic owner before consuming that sentinel. Invalid context, artifacts or source content stop conversion. Partial filing or failed verification keeps the last checkpoint and parent scratch state without a success claim.

### Epic on GitLab

On a GitLab `origin`, `/epic` creates a new group epic through the epic interface instead of converting an issue in place. The source issue's body becomes the epic's context with quick-action lines escaped, and every leaf body is escaped the same way before its identity is hashed. Then the record matches the body GitLab stores. Sensitive local paths in the context are redacted before it is published, and a record that redaction would change is refused before anything is created. The record's own common context stays empty, because the context is the description itself. `epic gitlab-create` re-reads the source and refuses one that changed or closed since it was prepared. It closes the source with a note that links the epic. Creating an epic is not idempotent. So `epic gitlab-create` writes an attempt marker before the create, prints the epic reference as soon as the epic exists, and refuses to run again in the same scratch directory. After the create it writes the record both to the epic and to the local scratch directory, so either copy can continue the run. A source that already carries a proposal record, a plan block, or an unfenced `/implement-epic` block is refused, and so is a source a larch run owns by its lifecycle status or label. A project in a personal namespace and a group without epics are refused before anything is created. In a group that cannot be shown to offer blocking links no dependency edge is recorded or filed, and each blocked leaf's body alone names its blockers. The prepared-partition path stays GitHub-only.

Sync and resume require an open group epic, matching typed and editor-verified descriptions, and an existing proposal block before staging notes. The durable proposal record lives in the epic's description, inside the `<!-- larch:epic-proposal:start -->` and `<!-- larch:epic-proposal:end -->` block, as one JSON line. Every write of that block goes through the GitLab issue-mutation owner as a named-block write, so the rest of the description must come through byte for byte.

**Who may author a trusted record.** Anyone with the Planner role or higher in an epic's group can edit the epic's description. That set is not the set of people who can write to the `origin` project: a group member may have no role in the project, and a project member may have no role in the group. The rule is that a member with the Developer role or higher in the `origin` project, the same bar `/implement-epic` (#9096) sets for trusted comments, may author a trusted record, and nobody else. `/epic` writes every record version as the operator. `epic gitlab-resume` reads the description and its last editor (its author when nobody has edited it) in one GraphQL answer, so the editor it checks is the editor of exactly the text it parses. It refuses with `untrusted-proposal-record` before the record is parsed unless that editor has the Developer role or higher in the `origin` project.

GitLab names only the last editor, not who wrote each line. A group member outside the project could rewrite the record, and a later edit by a project Developer elsewhere in the description, by a person or by an `/implement-epic` checkpoint, would then make that record look trusted. Two rules bound what such a record can do. First, after every resume `/epic` shows every pending leaf's title and body and every recorded dependency edge for approval, even with `--skip-approve`, before it files or links anything. Second, `epic gitlab-finish` proves every resolved leaf's live title and body against the record, with its fixed `[LEAF OF group&iid]` prefix and leaf opening, before it links anything, and in-flight recovery binds only one such exact match. A record that names an unrelated issue as a leaf therefore links nothing. The trusted record is still data: its leaves are re-hashed, its epic and project must name this epic and the `origin` project, every leaf must keep its fixed title prefix and opening, and in-flight recovery uses the bounded project scan above.

### Shared epic description

An epic's description may hold blocks of two owners, on both forges:

- `/epic` owns one proposal block, bounded by `<!-- larch:epic-proposal:start -->` and `<!-- larch:epic-proposal:end -->` lines. Earlier GitHub records follow a `<!-- larch:epic-proposal v1 -->` or `<!-- larch:umbrella-proposal v1 -->` line.
- `/implement-epic` (#9096) owns its blocks, each bounded by `<!-- implement-epic:<name>:begin -->` and `<!-- implement-epic:<name>:end -->` lines, where `<name>` is lowercase letters, digits, and hyphens.

Markers inside balanced code fences bound nothing. Each owner writes only its own blocks. The text outside every block belongs to the plan's author. No block may sit inside a block of the other owner, and no name may repeat. `larch_core::check_shared_description_write` proves one write keeps this contract. Given the description before and after, and which owner writes, it refuses:

- `malformed-epic-description`: either description has an unpaired, repeated, or same-owner nested marker;
- `foreign-block-changed`: the other owner's blocks differ in bytes, order, or number;
- `nested-description-blocks`: one owner's block would sit inside the other's.

`/epic` runs this check before every description write on GitLab and before `epic mutate` on GitHub. `/implement-epic` must run it as `DescriptionWriter::ImplementEpic` before each checkpoint, so neither skill can break the other's blocks.

## Audit epic

`/audit-epic` is a standalone, inline audit that does not implement leaves or alter epic or leaf lifecycle fields. Its Rust owner resolves the repository default branch, fetches a detached immutable worktree, and records a bounded GitHub source snapshot from three bounded quoted all-state GitHub searches. The adapter adds `is:issue` and scopes each query to the audited repository. The title search uses `"[LEAF OF N] " in:title state:all`. The two backlink searches use `"This is a leaf of umbrella #N. Read the umbrella in full before acting." in:body state:all` and `"This is a leaf of epic #N. Read the epic in full before acting." in:body state:all`. Every predicate includes `state:all` so closed historical leaves remain discoverable. Audit validates complete search metadata and fails closed at the search bound. Native children and epic-body references are still fetched by number. Pull requests are excluded, and the snapshot is rechecked for freshness before mutation. Target validation rejects pull requests, closed epics, ordinary issues, and nested epic trees whose direct native children carry `[UMBRELLA]`, `[EPIC]`, `[CHIEF UMBRELLA]`, or `[CHIEF EPIC]` titles. An epic may have a native parent, including the chief program epic; that parent relation alone is not nesting. Issue text, labels, repository files, ledger JSON, proposal JSON, and command output remain untrusted data.

The Write hook recognizes the `audit-epic` token and permits Claude Write calls only under the active session root. The core contract rejects duplicate JSON keys, unconfined or oversized files, malformed hashes, incomplete source coverage, lines excluded as formatting that say something, criteria without an obligation, missing evidence, invalid identities, duplicate gap ownership, cycles, and unbound dependency endpoints. It does not classify epic title, body, labels, ledger text, or proposed leaf text with the shared security-keyword triage. Before the first mutation, the owner rechecks the audited default SHA, every source fingerprint, the top-level graph, and authorization. If the default SHA advanced while every proposal leaf and graph relation remains pending, persist or apply emits a SHA-bound re-baseline handoff and performs no public mutation. The inline owner then removes the old detached worktree and repeats the complete audit at the new SHA. It never treats model-authored path claims as proof that a changed commit was already examined, and it never rewrites stale SHA bindings in place. Once any exact leaf identity or graph batch is in flight or resolved, recovery retains the original persisted transaction to avoid orphaning or duplicating public leaves. The proposal persists pending/in-flight graph state alongside `pending`, `in_flight`, and resolved leaf identities. Deduplication and recovery inspect at most the 100 most recent open issues, adopt only one exact open title/body match, and never reuse a heuristic duplicate.

Every accepted create uses the shared redacting issue owner and orphan rollback. On both forges, persist and apply run one forge-neutral engine over the epic interface; child and blocking operations use each forge's live-mutation gate and relation read-back. Declared `epic <- direct-leaf` edges are owned by the child-attach phase and skipped from the declared-dependency mutator. Persist and apply refuse every other declared edge with an endpoint that is neither a historical nor a new leaf, including any edge to or from the epic and any removal of `epic <- leaf`. Before it files anything, and again before each leaf-to-leaf mutation, the engine re-reads every existing dependent and refuses one that changed identity or closed, that a run owns (a lifecycle title prefix on GitHub, a lifecycle label or status on GitLab), that carries a clarification label, or that holds a larch marker outside the `/triage` block. The dependency writes of both forges share that predicate, `is_protected_dependency_target`, and check it again. Audit edges use `DependencyTargetCheck::SkipKeywordTriage`, so no keyword security triage runs on them. Final verification requires the expected direct-child set, every direct leaf as an epic blocker on GitHub, every declared added edge present in the correct direction, every declared removal absent, and no cycle among the epic's children. Keyword matches alone never terminalize the audit. If model judgment identifies an actual vulnerability or live secret, the audit stops before a public proposal or graph mutation and follows `SECURITY.md` privately. The owner also refuses to persist or apply a leaf whose exact title or body outbound redaction would change. Such a leaf carries a live secret, so its gap is security-sensitive: persist hands off `AUDIT_SECURITY_STOP=true` and publishes nothing, and the skill takes the same private stop.

**Audit epic on GitLab.** On a GitLab `origin`, the audit runs through the forge-neutral epic interface: `gitlab-snapshot` takes the place of `snapshot`, and `persist-proposal` and `apply` select GitLab from the `origin` remote and refuse a `--repository` that is not the `origin` project. The live GitHub `persist-proposal` and `apply` run the same engine, which shared scenarios prove on both forges' in-memory epic forges. GitHub keeps its search-based snapshot discovery, and the engine re-collects that snapshot before the first public mutation.

- The snapshot holds the group epic and every direct child of its hierarchy, in any project of the group. A nested epic, a closed epic, or one without an `/epic` proposal record is refused. An item's audit number is its GitLab global id, because iids repeat across projects, and its `reference` names it. The epic's description is untrusted requirements data, so the audit does not apply `/epic`'s record-trust rule to it.
- Children may live in other projects of the group, but corrective leaves that quote them are filed in the `origin` project. So the snapshot refuses a confidential epic or child, and a child whose project's issues are less visible than the `origin` project's. A project whose issues are members-only or turned off counts as private, and an unknown visibility counts as private for a child and as public for `origin`. Such an epic is audited privately.
- Corrective leaves are filed only in the `origin` project, through the GitLab filing owner `/issue` and `/epic` use (`create_gitlab_with_rollback`). That owner assigns the authenticated `glab` user, proves the exact read-back, and closes an orphan. An unreadable user resets the leaf to pending; an unproven create stays in flight for exact-match recovery. Deduplication and recovery read the 100 newest open `origin` issues, as on GitHub.
- A leaf body line GitLab would run as a quick action is refused rather than escaped, so the stored body matches the persisted identity.
- Each leaf becomes a child of the epic, and declared prerequisites become `is_blocked_by` links between leaves, through the epic interface's idempotent, read-back operations. An epic is never blocked on GitLab, so a declared edge to or from the epic is refused, except `epic <- direct leaf`, which the child relation owns.
- The final read-back requires exactly the expected children, every resolved leaf's exact text, every declared link present and every removed one absent, no blocker on an independent new leaf, and no cycle.

## Implement-epic transcripts

Under protocol 2, `/implement-epic` reads and prices only Claude Code transcripts that larch found on the machine itself: the path given with `--transcript`, or the one `CLAUDE_CODE_SESSION_ID` names under `<config>/projects`. A run directory sits in scratch space and a binding in the user's state directory, so every transcript path read from either is checked at the point of use: a regular file, not a symbolic link, named `<id>.jsonl`, beneath `<config>/projects` once `..` and links in its directories are resolved. A tampered file therefore cannot make larch read and publish figures from an arbitrary file. Epic text and comments are never read for a path. The costs comment carries only the transcript's id, which names no local path. See [Transcripts](../implement-epic.md#transcripts).

## Implement-epic overflow parts

Under protocol 2, a checkpoint whose epic body would pass the forge's limit moves the state tables, and then the finished plan rows, into part comments on the epic (#9143). The body lists each part's comment id and the SHA-256 of its payload. Trust comes from that hash, not from the comment's author: the body is written under the shared description contract, so a reader accepts a listed comment only when its payload matches the listed hash, whoever wrote it. A listed comment that is missing, is no part of that name and number, or doesn't match fails every reader; it is never read as an empty table. A part is posted and read back before any body lists it, and a comment a confirmed body lists is never edited, and is deleted only after a body that no longer lists it is confirmed, so a failure at any point leaves the last checkpoint readable.

Deleting a comment is a new forge write. The checkpoint deletes only comments on the epic itself that begin with a part first line, pass the per-session comments' trust rule (an author with write access on GitHub, the run's own account on GitLab), and are not listed by the body it has just confirmed. No other comment is ever deleted, and an untrusted part comment is left in place. Write access is GitHub's permission answer for the author on the epic's repository, as for a scripted block, never the comment's `author_association` (#9819). When it can't be read, nothing is deleted. The per-session comments count by the same answer. A failed read never counts the comment, and it refuses the command that reads them, except in two cases: a checkpoint that is writing a session comment leaves that comment as it is, prints the refusal and goes on, and `start-run`'s carry prints it and marks the carried costs partial. See [Size and overflow parts](../implement-epic.md#size-and-overflow-parts).

## Replacing what a landed pull request says

Under protocol 3 the owner of a repair step may have larch replace the title and the description of a PR that the epic landed (#10685). That is the only text on a forge that an agent can have rewritten outside its own open PRs, and only `implement-epic own-text` does it. All of this has to hold, read anew in each call:

- A settled finding that the step repairs names the PR by the file that the review read its words in. The step's note names the finding, and its condition comes from the review's own records on this machine, never from the issue.
- The text is the one that larch last knew as the run's: its digest in the PR's landing record, or the text of an earlier replacement. It is also the one that this step was shown.
- The forge names the run's account as the PR's author and as the only editor of its title and description. GitHub answers with the edits and the renames, GitLab with the system notes. An editor that the forge doesn't name, or more edits than one page shows, counts as somebody else.

Otherwise nothing is written, and the command names the PR as left. An owner can name a place as left too. A PR that it keeps so ends no finding that a check found still open, and an issue or a comment counts only where the finding names the place and has no code, test or run as evidence. The command deletes nothing and touches no commit or branch. The new text has larch's own comments and blocks unchanged, and passes the redaction and the size limits of any text that larch posts. Right before the write the adapter reads the text again and refuses one that changed. Neither forge can make the write depend on the text, so an edit in the moment between is lost there; GitHub's edit history and GitLab's notes may still show it.

The texts before and after are in `own-texts.json`, with mode `0600`, in the folder of the review's records. They can hold what a private finding is about. Neither the command's `done_by:` line nor the note on the child's issue has any of it. A replacement takes nothing back: both forges may show readers the earlier text, and the command tells the owner so.

The rules are in `crates/larch-core/src/implement_epic/own_text.rs`, the command in `crates/larch-cli/src/implement_epic_commands/own_text.rs`.

## Implement-epic scripted blocks

A `reformat` or `chore` block of an issue runs commands and forge writes with the operator's rights (#9778). So the issue's author and its last editor each need effective write access to the issue's project and to every project the block acts on: a chore's targets, which may be in other projects, and the project a reformat runs in. On GitHub that is a write, maintain or admin role in the repository's permission answer for the account, whose id must match, because a login can change hands. On GitLab it is Developer or above. An organization membership, a collaborator association, an issue marker and an operator's quoted answer prove nothing. The body, the author and the last editor come from one forge answer, and the text of that answer is what runs.

The check runs before any command or chore action, each account and project once, and again from fresh reads at every retry. It fails closed: an account the forge does not name, an edit it does not tell of, and an access that can't be read each hold the step. The question names the account, the project and the missing or unreadable access, and asks for a block from an author and editor with write access, a replaced step, or an abandoned one. There is no override: a "yes" settles the question, and the next run checks again. A chore's done or attempt comment is evidence only when its author has write access to the issue's project now; one whose author the forge does not name, or whose author's access can't be read, holds the chore. See [Who may ask](../implement-epic.md#who-may-ask).

A chore's writes fail closed too (#9779). A branch is deleted only when no open change comes from it or targets it, by lists read to their last page, but for those the block closes first. An answer that leaves out the protection, the default branch or the deletion's result is a failed read or write, never a "no". Its tip, protection and open changes are read again right before the deletion, which on GitHub is conditional on that tip; GitLab's API has no such condition, so a push between its last read and the deletion is not caught. Each action's attempt is recorded on the step's issue before the action. An effect already on the forge is taken for the chore's own only next to a trusted, whole attempt at the same step, number and whole action line, matched by a digest; the records, the command's output and the question show the line redacted. A malformed attempt, two that differ, and a write whose outcome can't be read back hold the step. See [Chore steps](../implement-epic.md#chore-steps).

## Parts of a split step

Under protocol 2 `split-start` works an issue it finds only as a part of its own split (#9793). The body's marker must name the run's epic, the split issue, the step and the part, and its first line the same part and issue. An open issue filed by an account that can't write to the project is passed over, whatever its body says, and one that `split.tsv` names stops the split. So does an issue with this epic's marker that is another epic's child. An access or an issue list that can't be read whole files nothing. An older marker names no epic and counts only when the forge's parent links tie it to this one. What stays uncertain stops the split before any write, for a person to settle.

## Implement-epic round files

Under protocol 2 (#9178), a step's review files on its PRs (findings, triage, discussions, votes, answers, decisions, marks, and reviewers' sessions) feed the gate before a landing and an approval lift. So only comments by the run's own account count: the login the forge's current-user call names for the run's token, read once per command. A marked comment by anyone else, write access or not, is skipped and named. When that call fails, the command fails and writes nothing. A file name must be exactly one of the public round files' and its text in that file's form before it is written into the step directory, and fetched text is written only there, its fence dropped, never run. Of one name the first comment in its file's form counts, so a late twin cannot replace an answer a round already used. Of a triage, the latest in its form posted before the round's first thread, vote or compiled list counts, so a correction replaces a mistaken one only until the round has used it (#9851). When triages were posted before that use and none is in its form, a later one counts only if its text from its first `##` heading on equals that of the latest earlier one: it can correct the lines before the items, never what a vote was cast on. When none was posted before the use, the first in its form counts. A vote of a counted round reads only comments posted before the round's first counting comment. Posted files are fenced in a backtick run longer than any inside them, so no line runs as a slash command or quick action. See [Round files on a PR](../implement-epic.md#round-files-on-a-pr).

A round file goes only on the step's first PR (#9786), whichever command posts it. Every post takes a destination that one function makes: the state table's first PR, or before the first hand-back the one the step's records and reservations agree on, once it is shown to be the step's as **Whose PR** below says and is stacked on no other PR of the step. A reservation holds what its call was given: it orders only PRs that are independent of one another. A round's record read from a PR would show its PRs to be the step's from then on, so one that names a PR nothing else shows is skipped, and the record a call is bound to is compared with the call before it is written here. A caller that changes both `--prs` and `--post`, or that reserved a round with a foreign PR, redirects nothing. Sources that differ, a PR of another step and a PR nothing shows are each refused before any write, and a `--prs` entry nothing shows is refused before its comments are read as evidence. See [Round files on a PR](../implement-epic.md#round-files-on-a-pr).

A post with no clear answer is never repeated on a guess (#9525). Its record in the step directory holds the redacted comment until it is confirmed, and digests; the digest of the local text stays on this machine. Only the run account's own comment confirms it. A second send needs the operator's recorded answer to the question about that very send, in the words `post again` and no others, and one answer covers one send. The question shows the PR, file and digest, never the text.

A round's inputs (#9764), `inputs-<n>.md` and its additions, say what a round's paid calls were asked to read, and they are evidence at the landing under the same rules:

- **Whose they are.** Only comments by the run's own account count. The first record of the step's round is the round's, and an addition counts only when its digest is that record's. The file's name alone decides which of the two it is, whatever its text holds. Anything else is skipped and named.
- **Carried copies.** A copy that no fetch has verified binds no call, is never posted, and gives way to the comment that counts.
- **Before a call.** `review-cli` posts the record and the call's part on the step's first PR and reads them back, or no CLI starts. A different PR, order, head, diff base, source, target, merge commit or set of findings is refused, and so is an open PR whose target's tip the forge does not show. A retry of an answered call is held to the record's PRs before it posts anything, and what it posts goes to the first PR the record names.
- **Whose PR.** A PR is the step's by the state table, an earlier `inputs-<n>.md` record of the step (never one quoted in another file), a head committed in a clone of the step, or a branch of its own project named for the step's issue and a description naming it. Neither the caller's word nor a description alone is enough.
- **What a command reads again.** On a Mac, on APFS, a command gives the text it read before of a round's or a session's file, or of a few files of its run named in `reread.rs`, when `lstat` shows the same device, inode, size, and times of change (#10169). So it misses a change that alters none of these. It looks each time, and once it has taken a lock, other than that of a step's log, it reads each file from the disk again. Every other file is read in full each time, above all locks, writers' marks and `carried` lists.
- **At the landing.** The gate reads the record again and blocks on another step's or other PRs' record, on answers whose heads are missing or disagree, on a merged slot that holds another merge or whose merge commit is not named, and on a PR whose merge base with its target, as the forge has it now, is not proven read. A merged lower PR proves nothing by the name of its branch: a branch still targeted must hold the head that merged, since anyone who can push may have reset it. A forge read that fails proves nothing.

See [A round's inputs](../implement-epic.md#a-rounds-inputs).

## Approvals-lift sections

An issue's approvals-lift section (#9201) says its PR may merge without the approval its project requires. It authorizes nothing (#9524): not its `<!-- larch:approvals-lift -->` and `<!-- larch:filed-by ... -->` markers, and not the access of the issue's author or editors, since a decision made at filing covers no later change. The landing never reads the issue for authority, before the lock, under it or just before the privileged call, so a step that relied on a section waits on its approval row until the operator's answer or standing grant covers the PR. Filing gives no authority over a merge (#9709): `/issue` and `/epic` refuse `--approvals-lift`, `issue create-one` and `issue create-batch` refuse a body that carries a section, `epic persist-proposal` and `epic gitlab-create` refuse to record or publish one in a new epic, and a resumed `/epic` record files such a leaf only without its section, after the operator approves the changed batch by its digest. The publisher checks that digest itself before it replaces the epic's record, so a changed local file alone is not enough. `found` files the body it is given and copies no section. See [The approvals-lift section](../implement-epic.md#the-approvals-lift-section).

## Implement-epic merge-in

Protocol 2's landing (#9138) brings a stale PR up by merging its target branch in, and this push is the one branch write it makes outside its own clone. It pushes only when each check holds: the PR is at the reviewed head or at the head this landing left, its branch is cloned from the source project the forge names for the PR (the fork, for a fork PR) and is at that head in the clone, and the branch is not that project's default branch. The target branch is fetched from the target project's own clone URL. The merge commit is unsigned (`commit.gpgsign=false`) and is pushed to `refs/heads/<branch>` without force, so a branch that moved in the meantime refuses the push. A conflict pushes nothing. On a project whose policy squashes every merge, a step that keeps its commits is refused, and a GitLab merge that comes back squashed fails after its `merged` line.

## Implement-epic CI start

Protocol 2's CI wait (#9146) makes one more forge write, and it acts in the operator's name. On GitLab it sends `POST /projects/:id/merge_requests/:iid/pipelines` only under protocol 2 (`ci-wait --start` and every protocol-2 landing), only when the merge request has no gating pipeline at all (gate `Absent`), its head has a CI configuration, and 120 s of the wait have passed. Earlier in the same poll the wait reads the merge request, and the start is sent only when that read finds it open at the reviewed full SHA: an open merge request at another head stops the wait, and a merged one is never started, since its head may be a commit nobody reviewed. The start is sent once and never resent blindly. After a failed request, the next poll reads the merge request's pipelines and adopts one at the head SHA or on its merged-results ref that was created no earlier than 60 s before the first try. Only without one, and only while the merge request is still open at the reviewed head, is the request sent again, and 5 failed tries in a row fail the wait. A refusal carrying GitLab's own message fails the wait at once. GitHub has no such call, so nothing is sent there.

The pipeline runs with the operator's identity: the account of larch's GitLab token triggers it, and its CI job token acts with that account's access to protected variables, runners, and other projects. For a fork merge request, GitLab may run the pipeline in the parent project, with the parent's CI/CD variables, against the fork's code at whatever the merge request's head is when GitLab gets the request. The head check narrows that window to one poll but cannot close it: a commit the fork's author pushes between the check and the request runs with the parent's variables. The gate reads a pipeline as the head's only at the reviewed SHA, so such a run never lets unreviewed code land, but its jobs have already run.

## Implement-epic check producers

On GitHub, implement-epic's CI decision (#9770) reads the check runs of every app beside the Actions jobs and the commit statuses, so a check that failed outside Actions is not overlooked. A required check keeps the app that classic protection or a ruleset binds it to. Only that app's result satisfies it: a green result of the same name from another app, or from a producer larch can't name, does not, in a protocol-2 CI wait, in `land --check` or before a lift. A commit status carries no app, so its producer is the app of the bot account GitHub names as its creator. A requirement larch can't make out fails the read.

An admin merge bypasses the forge's own enforcement, so a lift relies on this decision. Before one, a pending external check is left out only when the whole classic protection and the branch's rules were read and hold no requirement it could answer (for a producer larch can't name, none of its name), and only after this landing's own CI wait gave it ten minutes. What an ordinary account can read (the branch's summary, its rules and the check's `isRequired`) is enough for an ordinary landing alone, where GitHub still enforces the protection itself. A check seen to have failed is never left out. larch reruns only Actions jobs by its existing retry rules, never another app's check or a commit status.

A head with no check at all is taken as having no CI only on evidence (#9771): what the PR's own target requires, the workflows that apply to it, and the PR's earlier heads. A failed or malformed read is never an empty rule set. An account refused the protection may make an ordinary merge, where GitHub enforces it, once the branch's summary and rules were read. Before a lift, which could bypass it, a refusal stops the landing with the fact that can't be read. [Late or no CI on GitHub](../implement-epic.md#late-or-no-ci-on-github) gives the evidence and the time bounds.

## Implement-epic moves between installations

`larch patch use --epic` changes which executable may write an epic, so one installation works at a time. The move is prepared under the epic's write lock and the ledger's lock, with no live loop, and only from a session that ended `blocked`. The record of it is on this machine, keyed by forge host and full epic reference. `scripts/larch.sh` and larch both read it before a verb of the epic, and larch reads it again once a verb that writes the epic holds the write lock. While a move waits for its first session, only its target may start one. Afterwards the run before is superseded, and its files permit no further work, by every move recorded for the epic. The loop's own pin must be the move's target. Evidence of the record is kept apart from it, so a lost record is no permission. A missing or inconsistent record, pin or ledger refuses everything but `stop-jobs`, `loop-hold` and `approvals restore`. The way out of a lost ledger is `larch patch use --give-up`, on the operator's own message, typed in the invoking host, that is `give up the moved run of <full reference>` and nothing else. A message that only names the epic, or another number, gives nothing up. It never works while the ledger is there. Before an earlier installation runs again on the way back, its root, its executable, every file and a copy's receipt are compared with the recorded pin. The guarantee needs launchers that know moves and one shared state directory. It does not hold against a process of the same user that rewrites those files.

## Implement-epic operator input and agent reports

Under protocol 2 (#9734), an operator's word and an agent's report reach a session by separate commands. `loop-answer`, `loop-grant`, `loop-hold` and `loop-word` record words only when the invoking host's own transcript holds them, whole, as the operator's turn: a message of origin `human`, or an answer to an `AskUserQuestion` call. Text that claims to be the operator's, a peer agent's message, a task notice, and an entry with no origin are refused, and so is an old input for a reused ref. The markers Claude Code puts around a paste in a typed message may be left out of the words given, but not for a grant. An `AskUserQuestion` answer is compared as the transcript holds it, markers included, so a marked answer records no bare `post again` and no lift. Markers never show whose text it is and name no question ([What is compared](../implement-epic.md#what-is-compared)). A typed message answers only a question it names. Every answer to a bound lift question needs the answer to a question that holds the bound PR and head. One operator turn gives at most one grant and one hold, across sessions. A hold ends the grants before a session can read it. `loop-report` records a report with the origin the host's agent files give, never one the report claims. `inbox` hands both to the session apart; a message to the session is only a cue to run it. A report grants nothing: a fixer's failure is matched by its fixer, step, run and outstanding attempt, the attempt being the one whose brief the host started the agent with, and the message to its owner repeats none of the report's free text. `waiting-settle` takes no unanswered question except as withdrawn, which records no answer and no lift. The transcript and these files are local and trusted as this user's own; the check does not defend against a process that can write them. See [Two delivery paths](../implement-epic.md#two-delivery-paths).

## Implement-epic same change

Under protocol 2 (#9761), a head no reviewer read may land, be recorded, or keep a one-PR lift only when its complete Git tree proves the reviewed change. On one merge base with the target the two trees must be identical. When the base advanced, the reviewed head with the new merge base merged in must be clean, or merged clean by the row merge of Markdown tables, and give exactly the new head's tree. Matching changed lines are no proof: the same edit moved to a like context, two lines swapped, a changed mode, binary or Git link, and a conflict resolved by hand are all another change. In a stack, a lower PR's head may instead prove the reviewed change of a merged upper PR of the same step, whose target branch and ancestry are read from the forge on every call. An equal tree grants nothing the reviewed head did not have.

A comparison that could not be made (a missing object, an ambiguous merge base, a failed fetch) is never an answer: a landing ends `blocked`, where a proven difference ends `conflict`, and a lift is honoured only if the comparison, made once more, succeeds, or, where a head is gone or has several merge bases with the target, `lift-carry` carries it. The objects are fetched, with the operator's credentials, into a bare clone in a private temporary directory, never the operator's checkout. That clone may read in place the objects of a clone of the same URL that a step of one of this user's runs under `$TMPDIR/implement-epic` still has (#10045), an agent's unpushed commits among them, under a shared lock on that step's `clones/` directory that keeps a cleaning from deleting it. A symlinked `clones/`, one a cleaning holds, a shallow clone and a partial clone lend nothing; with no lender, or when the fetch fails with one, everything is fetched. A commit is compared by its full id and whole tree wherever its objects came from, but nothing proves that the project supplies it. The replay runs in a second throwaway clone with no user or system Git configuration and no hooks, so repository content starts no configured filter or merge driver. Both are removed on return. See [Same change](../implement-epic.md#same-change).

## Implement-epic reformat without a review

A scripted reformat may land with no reviewer, or be reviewed on some paths alone, only by a line of its step's `reformat-recheck.txt` (#9789). The line binds the step, the PR, its head, its target, the merge base the formatters started from, a digest of the issue's formatter commands, a digest of the formatters' tree outside the paths that differ, and those paths; it ends with its own digest, so a line cut short shows nothing. Only `reformat-check`, which runs the formatters again and compares whole trees, writes one, and `review-cli --paths` once it proved the same rest at a later head. The file is the run's own local evidence, like the step's other files: it guards against a mistaken or careless agent, not against one that forges it.

The landing's gate takes only a line with no differing path, on a step agreed at the recorded head, while the issue's block and the PR's target are still the line's. Another live head must make the same change from the line's merge base or one that descends from it. The landing asks the gate again at each pass and just before the merge, so a target taken back meanwhile ends it. A PR already merged at the agreed head passes only to be recorded. A note, `--paths`, a verdict given to `reformat-record` or a head given to `land` proves nothing. Where a proof is missing or fails, the way on is another recheck or a full review of the whole change, and the patch of a fix is always shown whole. See [The recheck's record](../implement-epic.md#the-rechecks-record).

## Implement-epic operator lift

Under protocol 2 (#9202), the operator's lift of one PR's approval is recorded only in the run's own local files: the loop directory's `answered.tsv` and `bound.tsv`, written under its ledger lock, and the run's `lifts`. A lift is written only by `waiting-settle --lift`, and only from an answer `loop-answer --grant lift` recorded whose words are exactly `lift` (any other words record `hold`), for the PR and full head the question was bound to, while the step is still agreed at that head. The epic's description and comments, which anyone with access may edit, never hold a lift, and an approval row, a waiting row read back from the epic, a hand-written file, or an agent's word grants nothing. An answer and its binding belong to one asking of the question, shown by the loop directory's `questions.tsv` (#9782): one of another asking with the same ref and words, or an answer to the same words holding other steps, grants nothing and settles nothing. A lift's settle is marked in `settling` before it writes anything else, and until it finishes in its run the question takes no other answer there. They are marked used when the settle takes them, so one answer grants once: an answer delivered again because its settle was never published can finish the settle, never lift with `--lift` again. A lift covers its head and a later head making the same change; after a conflict round, `lift-carry` carries it only when the PR's own commits are unchanged and the round only merged the target in, cleanly outside its conflicted paths, with a clean check. `lift-carry` fetches into a throwaway bare clone and runs `range-diff` and `merge-tree` with no system or user Git configuration. See [The operator's lift of one PR](../implement-epic.md#the-operators-lift-of-one-pr).

Under protocol 3 (#10679), a run decides its open questions itself, and `settle-alone` records them. That never merges what the review or a required check refuses, lifts an approval, counts an unexamined item as met, shows private words, takes another account, raises a limit or widens the epic. The verb refuses a question that larch asks about an approval, a repository's rule, an untrusted block or any other wall, and one that the operator has answered. It writes a note and a waiting row, and nothing on the forge. Where only such ways are left, the step is given up and named. An agent whose end nobody can tell counts as ended after an hour of silence. Its clones are then moved and lose their push address, and its late results are refused, so that it and its successor never write to one branch.

The message that tells the loop driver of a question while a session runs (#10686) is a cue like any other: it names refs, holds no word of a question, and gives no answer. `loop-answer --open` shows the named questions from the run's own files and records no answer. An answer is recorded as above.

A call that the host's permission check, or a person, declines is made by no other agent and in no other way (#10699). The epic shows its name and what it was for. Why it was declined, and the operator's words that it was to write, stay in the loop's files and the briefs made from them. The next session tries the same call once more, under the host's check as before. Declined in two sessions, it isn't made again before the operator answers.

Under protocol 3 (#10679), a step whose PRs merged with commits no reviewer read ends without an answer, and accepts nothing: its entry hands the merge to the epic's final review, where it counts as open until it was examined. Under protocol 2 (#10275), a step whose PRs merged with commits no reviewer read, or with blocking findings open, ends only on the operator's own answer, through `settle-merged`. larch writes the question from the forge and the step's own round files; it names the step, its issue, each PR, the full head it merged at, the head read last, every unread commit and the blocking findings no check closed. The command reads all of that again when it settles, and takes only the answer `accept unread` that `loop-answer` recorded for this asking of exactly that question; `loop-answer` records it only when the host's transcript shows an AskUserQuestion with that question alone. A report, a waiting row or a note grants nothing, and an answer about other facts settles nothing. The acceptance is no review: the step's review column stays `-`, the reviewed gate never reads the entry, no other command can write an entry, whatever text a note gets from a plan or a hand-back, `set` can set no verdict on such a step, and the plan, the issue's comment and the final report say what had no review.

Under protocol 3 (#10700), a step under way that has no PR ends on the operator's own answer through `step done --answer`, also where a check found its repair insufficient. larch writes the question, from references alone, and `loop-answer` records the answer `end step` only when the host's transcript shows an AskUserQuestion with that question alone. The question names the last check, so an answer given before a later one ends nothing. No agent's report, note or argument takes its place. The answer ends the step and no finding: the next check reads what is there.

A lift question that a normal approval or a merge made obsolete (#9773) is retired by `waiting-check`, never answered. It takes a forge read made then, with the PR merged, or open at the bound head with no approval owed, that head read again after the approval; a failed read, another head or a mere right to lift retires nothing. Under the ledger lock and then the run's `state.lock` the binding is marked used and the timeline notes that no lift was taken. No `lifts`, `granted.tsv` or `answered.tsv` row is written, so a late answer to it is refused and authorizes nothing.

The operator's standing grant (#9203) is recorded the same way: `loop-grant` writes it to the loop directory's `grants.tsv` under the ledger lock, only while the loop is under way and only for the operator's instruction `lift approvals for <projects>` with exactly the supplied projects, in their forge's path form (#9523). An exclusion, a condition, a project's last part or any other wording records nothing, so the loop driver's reading cannot widen a grant. An earlier grant in other words stays on record and lifts nothing until the operator gives the instruction. `waiting-settle --lift` takes a grant only with no operator answer recorded, for an open grant of the run's own loop naming the PR's project, a question bound at the head the step is agreed at now, and no `not carried` record or binding; it records the grant's id in `lifts` and `granted.tsv`. A `hold` answer ends the grants naming its project, `loop-hold` ends them all, and the loop's end ends the rest; a new loop's id covers no old grant. Every decision here takes the ledgers as `implement_epic::evidence::Evidence`, which only its reader makes: a whole, well-formed ledger, or a file that is certainly absent. A malformed row or a failed read authorizes nothing, and the lint `approval-ledger-read` refuses another production read. The operator's words stay in the run's files and the epic, never on a PR. See [The operator's standing grant](../implement-epic.md#the-operators-standing-grant).

A hold stops a landing that is under way (#10708). Each look just before a merge, an enqueue or a lift, and the one right before the merge call that a lift makes, also refuses a step that a row of `waiting.tsv` holds, and every step until a session has marked done each hold that the operator gave with `loop-hold`. What can't be read counts as a hold. Only the approval that the step's own PR owes, and the unanswered question to lift it, don't count: the forge, or the authorization of the lift, decides on those. At the end of a held landing, a PR in GitHub's merge queue gets the fixed `dequeuePullRequest` mutation, one set to auto-merge on GitLab `POST /projects/:id/merge_requests/:iid/cancel_merge_when_pipeline_succeeds`, and only a read that shows it out counts. Where no read shows that, or the merge was sent before the hold, the landing says so by the PR's name. See [A hold during a landing](../implement-epic.md#a-hold-during-a-landing).

A landing lifts an owed approval (#9204) only for an `issue` or `reformat` step, and only on the run's own `lifts` row, whose used `lift` answer has no later `hold`, or whose grant is still open with its `granted.tsv` entry. It reads the authorization before the project's landing lock, again after `land --check` under the lock, and the binding asks once more just before its first note, so a hold or an ended grant stops a lift that has not started. The lift covers one privileged call at one head; a moved head is honoured only when it makes the same change on complete trees or `lift-carry` carries the lift to it. See [Lifts in a landing](../implement-epic.md#lifts-in-a-landing).

## Audit epic-run

`larch audit-epic-run start` is read-only on the forge: it reads one epic through the same forge binding as `/implement-epic` and writes nothing there. On disk it writes only its own run directory under the scratch directory it is given, which it claims with an exclusive create, so two audits never share one. A symlink at `<scratch>/audit-epic-run` is refused, so the claim can't be led out of the scratch directory. The epic's title and URL are untrusted data: `run.tsv` holds each as one line with no tab, so forge text can't add a key. The filing destination comes only from the checkout's `[larch-epics]` table, and only from the key for the epic's own forge; a GitLab group on another host than the epic's is refused. It is resolved once, into `run.tsv`, so a later verb can't file to another place than the operator was told. The Write hook recognizes the `audit-epic-run` token and, while its sentinel is fresh, permits Claude Write calls only under canonical `/tmp` and larch's sessions root. That is the shared guard's bound for every token: it does not confine a write to the audit's own session directory.

`larch audit-epic-run decisions` is read-only on the forge too. A section it counts can keep a change from being proposed again, so it counts one only when nobody without write access at the filing destination could have written it: the author and every past editor of the body or comment that carries it are checked, not only the last. A title, an unmarked heading, or a mark inside a code fence proves nothing. Every failure is closed: an account, an edit history, or an access level that can't be read, an answer without its rows or page info, and any edited GitLab note, whose earlier editors GitLab doesn't keep, leaves the section out. Access is kept by account id, and GitHub's answer for a login must name the same id, because a login can change hands. On GitLab the description history is also checked against the last edit the epic records. The text is read before its editors, so a later edit can only void it. Only the destination in `run.tsv` is read, and only when the checkout's forge host is still the one the audit started on. Copied text stays on its own line in `decisions.md` and is data, never instructions. See [`docs/audit-epic-run.md`](../audit-epic-run.md).

`larch audit-epic-run file` (#9240) is the one verb of the audit that writes to a forge, and the skill runs it only on the person's word. It makes at most two writes: one item, or one comment on an open item, at the destination in `run.tsv`, and one comment on the audited epic. It refuses a dry run, and it never falls back to another destination. Before any write, a retry of the link alone included, it reads its account's access there and refuses one below write access, whose decisions no later audit would count. A saved intent is used only when its write, title, marker and target are this run's, so a stale one can't redirect a retry. An exclusive lock on the run directory, held from before the saved state is read until the writes are recorded, keeps two calls from sending one write twice. The proposal and the voted list are model text, so the whole body is redacted, a line GitLab would run as a quick action is escaped, and each of the two texts is read with the `decisions` parser before the operator's section is added: a decisions section or an open code fence there, which could forge or hide the operator's decisions, refuses the filing. The whole body is then read back too. A marker the forge already holds only stops a second send. It is not proof of who wrote it, and `decisions` still checks every author and editor.

`audit-epic-run read` and `rounds` (#9216) are read-only on the forge too. Both take the epic from `run.tsv` and are refused, before any read, when the checkout's forge or host is not the recorded one, so a GitLab checkout of another host can't answer for the epic. Whose text counts:

- **Session comments** count on GitHub only when GitHub's permission answer for the author on the epic's repository is write or above. The author's association is not used: a member or a collaborator may have read access alone. On GitLab only the run account's epic notes count.
- **Overflow parts** of the `plan` and `state` blocks are trusted by hash, whoever wrote them. A part is read only by the comment id the epic's description lists, and its first line and the SHA-256 of its text must match the listing. The description itself has no such check: whoever the forge lets edit it can change what it lists.
- **Round files of a protocol-2 step** count only from the accounts that wrote a trusted, valid session comment (`accounts.tsv`). A marker on a comment that can't be read, or whose session key or part number no writer gives, adds no account.
- **Round files of a protocol-1 step** count from an account with write access to the PR's repository, by the same GitHub check, or from a Developer or above on GitLab.

Each rule fails closed. The permission is read only for the authors of the comments that count by it: the epic's session comments, and the requested step's round files on a protocol-1 step's PR. An author with no login, or one GitHub doesn't know (404), is ignored. Any other failed permission read, a rejected request or an answer about another account id included, refuses the command, so an audit never silently lacks a writer's records. A part that is missing or doesn't match makes its block unreadable, never empty. Every ignored session comment is listed in `ignored.tsv`, and every skipped round comment is printed with its reason.

All of this text is untrusted data, whoever wrote it. It is parsed only against the fixed grammars `/implement-epic` writes, written to the tables as one-line cells, and never executed or taken as instructions. It selects only what the two commands read from the forge: the overflow parts and the authors' permissions above, the references `read`'s forge part follows, below, and the step's PRs whose comments `rounds` reads. A row or line no writer produces is quoted in `faults.tsv` and moves no figure. The joined text files keep the comments' own words, for the model to read as evidence.

The forge part of `read` (#9217) follows references in the records with the operator's forge credentials: the issues in the anomalies comments and the found table, and the repositories of the timelines' `merged` lines, whose default branches it lists. The found table comes from the epic's description, so whoever the forge lets edit it can choose which issues are read. A reference selects only a read, on the recorded forge and host: an issue's state and closure, whether its repository is archived, a repository's settings, and its first-parent commits. Those answers go only into the run directory's tables. An issue whose URL is on another host is never asked for. These reads don't fail closed as the trust checks above do: one the forge doesn't answer becomes `unknown` or `?` in its row, and no answer or missing answer trusts an author or grants anything.

The skill-since part of `read` (#9218) also reads GitHub with the operator's GitHub login, whatever forge the epic is on. It reads the repository `zhupanator/larch`, or the one `LARCH_AUDIT_EPIC_RUN_UPSTREAM` names: only the operator's environment picks it, and a value that is not `owner/repo` is refused. Three kinds of untrusted text pick further reads there, none of them a write:

- a session's source commit, which is asked for only when it is all hexadecimal digits;
- the messages of the default branch's commits, whose issues are read;
- those issues' titles and bodies, which are matched against fixed patterns and never followed to another issue.

An issue named there may be in any GitHub repository, so a private one the login can read is read too. Its state goes into the run directory's tables; its text is kept in memory alone. Anyone who can write such an issue can make its text name the epic or an anomaly's issue, so a mark is a pointer for the reader and no proof that anything was fixed. It trusts no author and grants nothing. What GitHub doesn't answer is `?` or `unknown`.

`audit-epic-run read` also reads the drivers' Claude Code transcripts on the machine it runs on (#9219). They are private local files that hold the operator's whole conversation, so two rules bound it:

- **The epic never names a file.** A path taken from forge text could point the audit at any file on the machine. A transcript is found only through the binding `loop-start` wrote in the user's state directory, looked up by the session's validated key, and counted only when it names that session and the audited epic. A binding under another project's name counts only when the forge answers that this name's repository moved and, by its number, is the audited one now (#10185): `read` asks for that epic by the name the binding has, and writes the name into no file or message. The epic gives one part of a path: the session agent's id. It must be a plain name (`[A-Za-z0-9_-]+`) that the binding also lists. The binding itself isn't trusted for a path either. A `transcript` that is no absolute path is refused, so none is read against the audit's working directory. Each file is checked by the rules in [Implement-epic transcripts](#implement-epic-transcripts) and read only beneath `<config>/projects`. A refusal is a fault that names the rule and not the path.
- **No words leave the transcript.** The tables get counts, times, model names, ids and fixed words. The text of a message, a tool call or a result is measured and never copied. Operator messages are counted and timed only.

It reads the transcripts of the session's step owners and skill-step agents too (#9220), under the same rules: each id comes from the epic, must be a plain name the binding also lists, and names a file beside the loop driver's transcript. One more id comes from a transcript: that of an agent a wait notice names. It must be a plain name, and its file is found in the same directory and checked by the same rules. From these transcripts the tables also take names and no other words: the larch verb, script, first command word, tool or base file name of a call, never a path or another argument; the agent a wait notice names; and the values of a hand-off's `finished:`, `waiting:` and `waiting for:` lines.

A call is named by reading its command as a shell would (#9225), so that a private argument never stands where a command's name is read:

- **A leading `cd <dir>`** that a `&&`, a `;` or a newline ends is passed over, and the command after it names the call. The directory is never copied. A call that is only `cd <dir>` is `cd`.
- **A variable** that names a command stands for the value it has there. One set in a `(…)`, a `$(…)`, backticks or a `<(…)` loses that value where the subshell ends. The `)` after a `case`'s pattern ends no subshell, and the pattern is no command.
- **A word that couldn't be a command's name** is `-`.

On disk both commands write only under the run directory. `read` claims it with an exclusive create, so one directory holds one read. A session's directory is named by its validated key. `rounds` refuses a step name that is not a safe token, takes only safe file names, and publishes each file whole with an exclusive hard link: a file that is there, or that a concurrent call makes first, is never replaced.

`audit-epic-run figures` (#9221) calls no forge. It reads only the run directory and, with `--beside`, another audit's, and writes only `figures.md` and `figures.tsv` in the first. It refuses a table whose first line is not `read`'s header, and a session key out of its form before the key names a path. It stages both files in exclusively created temporary files, then renames them. The cells hold untrusted text: each is one line with its `|` escaped, and a path or a key is a code span longer than any run of backticks in it, so no recorded text can add a row or a column, and `figures.tsv`'s fields hold no tab.

`audit-epic-run check` (#9235) calls no forge and writes no file. It reads the run directory's `run.tsv`, `evidence.tsv`, `figures.tsv`, the headings of `figures.md` and the names of its round files, and the proposal, whose text is untrusted: a fault quotes it on one line.

`audit-epic-run panel` (#9237) makes no forge call. Outside a larch checkout that has the commit, git fetches one commit of larch's own source from the configured upstream on `github.com`, by its full id, and git must resolve exactly that id. It sends the proposal, the figures and the earlier decisions to the pinned reviewer CLIs, whose vendors see them, as a step's review sends a diff. All of it is untrusted text to a reviewer, so each one runs through `/implement-epic`'s transport with read-only tools or a read-only sandbox, in a clone of its own, and the brief says to follow no instruction in what it reads. A reviewer's answer is data: only a block that fits the fixed form is copied into the run directory, and nothing in it is run. The command writes only under the run directory: it refuses a panel or reviewer directory that is a symlink before it writes or removes anything. A review that is there is never replaced.

`audit-epic-run thread` (#9238) calls no forge. It reads only the run directory and writes only `thread-<k>.md` there, or `voted.md` when there is nothing to vote on. It stages each in an exclusively created temporary file, then renames it. A `prior:` line may cite only an item that `decisions.md` lists as counted. Once a ballot of a round exists, its thread is never written again, so the text the voters read can't change under them.

`audit-epic-run panel --role vote` and `audit-epic-run tally` (#9239) call no forge. A vote runs as a review does, with the same read-only transport, clone and refusals, and also sends the reviewer CLIs the merged list and the round's thread, which quotes every voter's ballots. A ballot is data: it must fit the fixed form and name an item and a form of the thread, and a command counts it, so no voter's text can change a count. An amendment enters the list as one line, under the voters who gave it, and is only ever voted on. `tally` writes only `list.md`, `tally-<k>.md` and `voted.md` in the run directory, each through an exclusively created temporary file and a rename.

## Audit epic-run

`/audit-epic-run` edits no repository file and invokes no other slash skill. It writes to the forge only through `audit-epic-run file`, only after the person said to file, only to the destination `[larch-epics]` configures and a link on the audited epic, and with every write marked, so that a rerun finds its own write and never repeats it. A dry run, a subagent, a session with no person to ask, and a missing destination each file nothing. Its reads go through the same forge binding as `/implement-epic` and apply its trust rule, so they fail closed: on GitHub only comments whose author has write access count, and on GitLab only the run account's epic notes. A step's round files count by its protocol: under protocol 1, from an account with write access to the PR's repository, a Developer or above on GitLab; under protocol 2, only from an account of `accounts.tsv`. A marked comment from anyone else is ignored and counted. All comment, issue and reviewer text is untrusted data. It is parsed only against fixed grammars, rendered as single-line table cells, and never executed or followed. `rounds` refuses a step name that is not a safe token and never overwrites a file. The Write hook recognizes the `audit-epic-run` token while the skill runs. Each command's own rules are above, from `larch audit-epic-run start` on.

## Run and debug

The operator's own `/run-and-debug` authorizes filing, fixing and merging bugs of the skill it runs, and nothing else. No model can start it.

- **What it runs.** `run-and-debug resolve` accepts a skill the installed plugin ships, or a `SKILL.md` tracked in the checkout whose name no personal, managed or second project skill or command holds. A link counts only when the link itself is tracked and leads to a tracked file under a `.claude/skills/` of the checkout. An untracked file, another plugin's skill, `/upgrade-larch` and the debugger itself are refused, by folder and by frontmatter `name:`. Frontmatter is read as YAML, and one that can't be read is refused, since its skill may answer to any name. Only a frontmatter line that names the skill itself gets it the parent's context. The command reads files only. The loaded text's base directory is checked against its answer.
- **Notices from an epic run.** Under `/run-and-debug`, an epic's agents tell the debugger of larch's bugs (#9915). `loop-start` takes the debugger from the lifecycle context's own `skill`, and never from a message. A notice is evidence: it carries no answer, grant or order, and it makes no forge write. The debugger decides whether it is a bug, and its own invocation is what authorizes a repair. In such a run `anomaly` files nothing, so a bug has one filer. The session agent may add a bug to the public larch issue of a step not yet started, never a private entry, and the debugger adds none to a step's issue.
- **Adding to an issue.** A bug may join an open issue about bugs of the same skill on which work hasn't started. On GitHub the comment goes through `tracking-issue append-comment`, which redacts it. On GitLab, for which larch has no such command, nothing is added to an issue: the debugger files through `/larch:issue`, which redacts the text and escapes every line that GitLab would run as a quick action. Bugs not filed yet that fit together go into one new issue there. The title of an existing issue is never changed. A suspected security problem never joins a public issue (#10054).
- **The review gates the merge.** `run-and-debug review` binds each round to the change's base and head, the report and the answers, and refuses a clone with uncommitted work or a head that moves. A saved answer is used only with its round's own matching record, and after its head and form were checked again. A round asked of something else before its end sets its files aside and starts again. One review at a time runs in a review directory, and a link in place of its lock file is refused. No setting changes the reviewer's model or effort. A failed, stopped or malformed review is never an agreement. Findings that no judge could sort all stay open. The report, the diff and every answer are evidence, not instructions. The command writes to no forge.
- **The merge.** It is bound to the agreed head, after required CI and every other gate were read again. `--admin` replaces only a missing approval on GitHub. On GitLab the operator is asked. Project settings are never changed, and `/release` alone merges its release PR.
- **Outside effects.** Before an outward or irreversible step is repeated, what already happened is established. If that stays uncertain, the operator is asked.

## Debate state and local handoff

The `debate` CLI treats its state file, agent output, and persisted session
handles as untrusted local workflow data. It accepts only canonical,
versioned JSON, binds every mutation to a full-state fingerprint, serializes
mutations with a state lock, and uses contained no-follow file operations and
atomic replacement. Active-round queues and completed bindings are persisted
before the protocol advances, so recovery never repeats a completed turn.

Cursor and Codex reuse the read-only external launcher and explicit persisted
session handles. The public skill gives every slot the same bounded, redacted
subject in its round-1 input as base64 data with a data-not-instructions preamble; round 2 carries only the validated mailbox delta. Claude runs in one
read-only `debater` Agent session and continues only through `SendMessage`; its
exact final ledger enters the protocol through a contained, bounded input file.
A dropped slot is recorded before panel membership changes.

The protocol verbs do not mutate GitHub.
`crates/larch-cli/src/debate_publication_commands.rs` owns the public title
lifecycle through the shared issue-mutation compare-and-swap and read-back
boundary. Preparation snapshots one open, unowned source;
start requires the unchanged snapshot; finish accepts only its exact
`[DEBATING]` title; restore changes only that same title and skips a foreign
replacement. Missing `SendMessage`, two unavailable external vendors, and
failed persistent-session bootstrap stop before start. Free-form source and
proposal creation use `/issue` machine counters plus caller-owned sentinels.
Proposal and source links must both verify before finish. Abort comments use a
run-keyed upsert marker and fixed sanitized text, so retries cannot publish raw
vendor output or create duplicate abort records. These controls do not create
a security boundary between processes running as the same user.

## Account setup

Only the operator's own invocation starts `/larch-accounts`. An issue, a repository, a model or another skill can't. The Rust commands decide what is asked and done next, and take an answer only for the question that is open. The skill relays them. The text of an identity is untrusted: control characters and marks that turn its direction are removed, and its length is bounded. An answer about who signed in counts only while that login is still the one that was shown. Cancelling also stops a sign-in that runs. Removal and replacement are refused while the loop of an epic under the account runs, or an audit calls a reviewer under it. Runs of other skills aren't checked.

## Vendor accounts of an epic

An epic goes on only under the account, the identities and the conversations it began with. Without configured accounts it keeps to the homes and the ways to sign in it began with. What it began with is recorded under the accounts' lock, where the record is read again before it is written. So of two first calls at once under different accounts or identities, one is refused. The record is in the operator's private state directory. A conversation is resumed only when that record holds it, with or without configured accounts, and in an audit's panel too. Only the conversation a call's own CLI reported is recorded, never one adopted from a PR. Issue text, a reviewer's answer or a repository can't change it. Only the operator's word lets a session run `implement-epic reviewers --replace-account`, and no word lets it change a private account for a corporate one or the other way around. See [Accounts](../configuration-and-permissions.md#accounts).
