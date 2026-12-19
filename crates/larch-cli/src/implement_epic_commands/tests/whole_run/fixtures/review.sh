#!/bin/sh
# The fake panel's review call (#9210 rule 3): `review.sh <program> <panel>`
# then the CLI's own arguments. Each call takes the first line of
# `<panel>/<program>.script` (`answer` when none is left): `answer`, an
# answer in form for the staged role; `answer <file>`, the body in
# `<panel>/<file>`; `fail`, an error and exit 1; `timeout`, a sleep past
# the watchdog; `lose`, a resumed session that is gone. A first call prints
# a new session id and a later one resumes it; every answer reports usage.
program=$1
panel=$2
shift 2
input=
if [ "$program" != cursor ]; then input=$(cat); fi
if [ "$program $1 $2" = "cursor agent create-chat" ]; then
  n=$(($(cat "$panel/cursor.count" 2>/dev/null || echo 0) + 1))
  echo "$n" > "$panel/cursor.count"
  id=$(printf '62455177-16ee-4324-b2cf-%012d' "$n")
  echo "$id" > "$panel/cursor.fresh"
  echo "$id"
  exit 0
fi
step=$(sed -n 1p "$panel/$program.script" 2>/dev/null)
if [ -n "$step" ]; then
  tail -n +2 "$panel/$program.script" > "$panel/$program.script.next"
  mv "$panel/$program.script.next" "$panel/$program.script"
else
  step=answer
fi
resumed=
out=
prev=
for argument in "$@"; do
  case "$prev" in
  --resume) resumed=$argument ;;
  --output-last-message) out=$argument ;;
  esac
  prev=$argument
done
if [ "$program $1 $2" = "codex exec resume" ]; then resumed=$3; fi
fresh=
if [ "$program" = cursor ] && [ "$resumed" = "$(cat "$panel/cursor.fresh" 2>/dev/null)" ]; then
  rm -f "$panel/cursor.fresh"
  fresh=$resumed
  resumed=
fi
stage=$(printf '%s\n' "$input" "$@" | sed -n 's/^Read \(.*\)\/brief\.md first.*/\1/p' | head -n 1)
echo "$program ${resumed:-new} $step $stage" >> "$panel/reads"
case "$step" in
fail)
  echo "error: the reviewer's server hung up" >&2
  exit 1
  ;;
timeout)
  sleep 60
  exit 1
  ;;
lose)
  if [ -n "$resumed" ]; then
    echo "error: no such session: $resumed" >&2
    exit 1
  fi
  ;;
esac
if [ -n "$resumed" ]; then
  id=$resumed
elif [ -n "$fresh" ]; then
  id=$fresh
else
  n=$(($(cat "$panel/$program.count" 2>/dev/null || echo 0) + 1))
  echo "$n" > "$panel/$program.count"
  case "$program" in
  codex) id=$(printf '0199a213-81c0-7800-8aa1-%012d' "$n") ;;
  *) id=$(printf '4d3c2b1a-0f9e-4d8c-a7b6-%012d' "$n") ;;
  esac
fi
numbers() { sed -n 's/^## \([0-9][0-9]*\)\. .*/\1/p' "$1"; }
case "$step" in
"answer "*)
  body=$(cat "$panel/${step#answer }")
  ;;
*)
  case "$stage" in
  */review-check-*)
    settled=$(numbers "$stage/findings.md" | paste -sd, -)
    body="settled: ${settled:-none}
later: none
blocking: 0   not blocking: 0"
    ;;
  */review-discuss-*)
    body=$(numbers "$stage/thread.md" | while read -r item; do printf '## %s. keep: fine\nseverity: blocking\n' "$item"; done)
    body="$body
keep: $(numbers "$stage/thread.md" | wc -l | tr -d ' ')   drop: 0   amend: 0"
    ;;
  */review-review-*)
    body="result: none
blocking: 0   not blocking: 0"
    ;;
  *)
    body="result: agreed"
    ;;
  esac
  ;;
esac
heads=
if [ -f "$stage/heads" ] && [ "${body#heads:}" = "$body" ]; then
  heads="heads: $(paste -sd, "$stage/heads")
"
fi
answer=$(printf '<<<IMPLEMENT-EPIC-ANSWER\n%s%s\nIMPLEMENT-EPIC-ANSWER>>>' "$heads" "$body")
case "$program" in
codex)
  # A thread's usage is its running total: one turn's more at each call.
  turns=$(($(cat "$panel/$id.turns" 2>/dev/null || echo 0) + 1))
  echo "$turns" > "$panel/$id.turns"
  printf '%s\n' "$answer" > "$out"
  printf '{"type":"thread.started","thread_id":"%s"}\n' "$id"
  printf '{"type":"turn.completed","usage":{"input_tokens":%s,"cached_input_tokens":%s,"output_tokens":%s}}\n' $((turns * 120)) $((turns * 20)) $((turns * 30))
  ;;
*)
  text=$(printf '%s\n' "$answer" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/$/\\n/' | tr -d '\n')
  text=${text%\\n}
  if [ "$program" = cursor ]; then
    usage='{"inputTokens":40,"outputTokens":10}'
  else
    usage='{"input_tokens":50,"output_tokens":20}'
  fi
  printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s","usage":%s}\n' "$text" "$id" "$usage"
  ;;
esac
