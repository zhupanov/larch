---

# larch-run-lifecycle: shared-v1 skill=im
name: im
description: "Use when implementing a feature with auto-merge. Shortcut for /implement --merge."
argument-hint: "<arguments>"
allowed-tools: Bash(*scripts/larch.sh:*), Skill, Read
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `im`.**

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Invokes /implement with preset flags.

## Usage

/im $ARGUMENTS is equivalent to /implement --merge $ARGUMENTS

## Flags

All `/implement` **public** flags (`--merge`, `--forked`, `--draft`, `--no-admin-fallback`, `--no-logs-commit`, `--coder`, `--run-id`, `--force`, `-f`, `--self-review`, `--self-implement`) may appear in `$ARGUMENTS` after `--merge` and are forwarded verbatim **when supported**; removed argv surfaces (`--auto`, `--dynamic-archetypes`, `--no-dynamic-archetypes`, `--quick`, `--inline`, `--issue`, `--session-env`, verbal feature tails, etc.) MUST NOT be forwarded. The **positional** `<issue-N>` (digits only) is mandatory and is forwarded as the **sole** non-flag tail after all flags.

## Behavior

Invoke the Skill tool:
- Try skill: "implement" first (bare name). If no skill matches, try skill: "larch:implement" (fully-qualified plugin name).
- args: --lifecycle-parent-context "$CONTEXT_FILE" --merge $ARGUMENTS

After the Skill tool loads /implement, the child skill MUST begin execution at its Step 0 (session setup). Do not investigate the codebase, plan, or implement anything before Step 0 completes.
