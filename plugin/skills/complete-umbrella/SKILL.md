---
# larch-run-lifecycle: shared-v1 skill=complete-umbrella
name: complete-umbrella
description: "Use when an operator types the legacy /complete-umbrella name to implement an epic. Forwards to /implement-epic, which resumes a partly implemented epic."
argument-hint: "<arguments>"
allowed-tools: Bash(*scripts/larch.sh:*), Read, Skill
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `complete-umbrella`.**

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Invokes /implement-epic with the same arguments.

`/complete-umbrella` is the retired skill that implemented an epic's leaves one at a time. `/implement-epic` replaces it: it runs ready steps in parallel and resumes an epic that `/complete-umbrella` left partly done, counting closed leaves as done. Prefer `/implement-epic`. This alias stays until run logs show no use of it for 30 days.

## Usage

/complete-umbrella $ARGUMENTS is equivalent to /implement-epic $ARGUMENTS

## Behavior

Invoke the Skill tool:
- Try skill: "implement-epic" first (bare name). If no skill matches, try skill: "larch:implement-epic" (fully-qualified plugin name).
- args: --lifecycle-parent-context "$CONTEXT_FILE" $ARGUMENTS
