---
# larch-run-lifecycle: shared-v1 skill=umbrella
name: umbrella
description: "Use when an operator types the legacy /umbrella name to create or resume a flat epic with leaf sub-issues. Forwards to /epic."
argument-hint: "<arguments>"
allowed-tools: Bash(*scripts/larch.sh:*), Read, Skill
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `umbrella`.**

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Invokes /epic with the same arguments.

`/umbrella` is the legacy name of `/epic`, which creates or resumes a flat epic whose leaves are native sub-issues. Prefer `/epic`. This alias stays until run logs show no use of it for 30 days.

## Usage

/umbrella $ARGUMENTS is equivalent to /epic $ARGUMENTS

## Behavior

If `$ARGUMENTS` contains `--prepared-root`, `--prepared-input-file`, `--prepared-deps-file`, or `--completion-sentinel`, refuse before invoking `/epic`: that internal group is reserved for a nested `/design` or `/implement` partition, which invokes `/epic` directly. Terminalize with `run-log lifecycle-failure`, report the refusal, and stop.

Invoke the Skill tool:
- Try skill: "epic" first (bare name). If no skill matches, try skill: "larch:epic" (fully-qualified plugin name).
- args: --lifecycle-parent-context "$CONTEXT_FILE" $ARGUMENTS
