#!/usr/bin/env bash
# test-anti-halt-banners.sh — Regression harness for the anti-halt
# continuation banner and per-call-site micro-reminder (closes #177).
#
# Asserts three contracts defined in
# skills/shared/subskill-invocation.md section "Anti-halt continuation
# reminder":
#
#   (A) The banner substring "**Anti-halt continuation reminder.**"
#       appears in each orchestrator SKILL.md.
#   (B) The same banner substring does NOT appear in any pure-delegator
#       SKILL.md — the rule explicitly exempts them.
#   (C) A per-call-site blockquote micro-reminder starting with
#       "> **Continue after" (covers both the legacy "child returns" form
#       for Skill-tool invocations and the bgjob-migrated "bgjob `DONE`"
#       form) appears at least once in each orchestrator SKILL.md.
#
# Invoked via:  bash scripts/test-anti-halt-banners.sh
# Wired into:   make lint (via the test-anti-halt Makefile target).
#
# The banner and micro-reminder substrings are fixed contract tokens.
# When editing the canonical wording in
# skills/shared/subskill-invocation.md, keep the substrings here in sync
# in the same PR.

unset IMPLEMENT_TMPDIR DESIGN_TMPDIR REVIEW_TMPDIR RESEARCH_TMPDIR SESSION_TMPDIR
set -euo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

BANNER_SIGNATURE='**Anti-halt continuation reminder.**'
MICRO_SIGNATURE='> **Continue after'

ORCHESTRATORS=(
  "skills/implement/SKILL.md"
  "skills/review/SKILL.md"
  "skills/alias/SKILL.md"  # has Step 4 post-delegation verification
  "skills/research/SKILL.md"  # may invoke /issue via the Skill tool and continue to report/cleanup
  "skills/file-bug/SKILL.md"  # invokes /issue via the Skill tool and continues to verify/cleanup/report
  "skills/triage/SKILL.md"  # invokes /block-issue and /issue, then verifies and cleans up
  "skills/epic/SKILL.md"  # invokes /issue and verifies its sentinel before graph wiring
  "skills/complete-umbrella/SKILL.md"  # invokes /issue for audit gaps, then verifies and attaches
)

# Orchestrators that have the banner but no child Skill calls (use external
# agents via Bash, not the Skill tool), so micro-reminder check is skipped.
BANNER_ONLY_ORCHESTRATORS=(
  "skills/design/SKILL.md"  # launches Cursor/Codex agents via Bash; no child Skill invocations
)

DELEGATORS=(
  "skills/im/SKILL.md"
  "skills/umbrella/SKILL.md"        # pure delegator: legacy alias for /epic
  "skills/audit-umbrella/SKILL.md"  # pure delegator: legacy alias for /audit-epic
  "skills/block-issue/SKILL.md"     # pure delegator: resolve node IDs + call addBlockedBy mutation; no post-delegation logic
)

FAIL_COUNT=0
PASS_COUNT=0

check_banner_present() {
  local rel="$1"
  local abs="$REPO_ROOT/$rel"
  if [[ ! -f "$abs" ]]; then
    echo "FAIL: $rel does not exist" >&2
    FAIL_COUNT=$((FAIL_COUNT + 1))
    return
  fi
  if grep -Fq -- "$BANNER_SIGNATURE" "$abs"; then
    echo "PASS: $rel contains banner"
    PASS_COUNT=$((PASS_COUNT + 1))
  else
    echo "FAIL: $rel is missing banner substring: $BANNER_SIGNATURE" >&2
    FAIL_COUNT=$((FAIL_COUNT + 1))
  fi
}

check_banner_absent() {
  local rel="$1"
  local abs="$REPO_ROOT/$rel"
  if [[ ! -f "$abs" ]]; then
    echo "FAIL: $rel does not exist" >&2
    FAIL_COUNT=$((FAIL_COUNT + 1))
    return
  fi
  if grep -Fq -- "$BANNER_SIGNATURE" "$abs"; then
    echo "FAIL: $rel contains banner substring but is a pure delegator (should be exempt)" >&2
    FAIL_COUNT=$((FAIL_COUNT + 1))
  else
    echo "PASS: $rel is correctly banner-free (pure delegator)"
    PASS_COUNT=$((PASS_COUNT + 1))
  fi
}

check_micro_present() {
  local rel="$1"
  local abs="$REPO_ROOT/$rel"
  if [[ ! -f "$abs" ]]; then
    # Already reported by check_banner_present for this file; no duplicate.
    return
  fi
  if grep -Fq -- "$MICRO_SIGNATURE" "$abs"; then
    echo "PASS: $rel contains at least one micro-reminder"
    PASS_COUNT=$((PASS_COUNT + 1))
  else
    echo "FAIL: $rel is missing micro-reminder substring: $MICRO_SIGNATURE" >&2
    FAIL_COUNT=$((FAIL_COUNT + 1))
  fi
}

echo "--- Orchestrator banner presence ---"
for rel in "${ORCHESTRATORS[@]}"; do
  check_banner_present "$rel"
done
for rel in "${BANNER_ONLY_ORCHESTRATORS[@]}"; do
  check_banner_present "$rel"
done

echo ""
echo "--- Pure-delegator banner absence ---"
for rel in "${DELEGATORS[@]}"; do
  check_banner_absent "$rel"
done

echo ""
echo "--- Orchestrator micro-reminder presence ---"
for rel in "${ORCHESTRATORS[@]}"; do
  check_micro_present "$rel"
done

echo ""
echo "=== SUMMARY: $PASS_COUNT passed, $FAIL_COUNT failed ==="

if [[ "$FAIL_COUNT" -gt 0 ]]; then
  exit 1
fi

exit 0
