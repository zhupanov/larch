---
# larch-run-lifecycle: shared-v1 skill=audit-umbrella
name: audit-umbrella
description: "Use when an operator types the legacy /audit-umbrella name to audit an implemented epic and file corrective leaves. Forwards to /audit-epic."
argument-hint: "<arguments>"
allowed-tools: Bash(*scripts/larch.sh:*), Read, Skill
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `audit-umbrella`.**

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Invokes /audit-epic with the same arguments.

`/audit-umbrella` is the legacy name of `/audit-epic`, which audits an implemented epic and files one verified batch of corrective leaves. Prefer `/audit-epic`. This alias stays until run logs show no use of it for 30 days.

## Usage

/audit-umbrella $ARGUMENTS is equivalent to /audit-epic $ARGUMENTS

## Behavior

Invoke the Skill tool:
- Try skill: "audit-epic" first (bare name). If no skill matches, try skill: "larch:audit-epic" (fully-qualified plugin name).
- args: --lifecycle-parent-context "$CONTEXT_FILE" $ARGUMENTS
