# Step 5b OOS prepare dispatch

**Consumer**: Legacy/manual `/design` Step 5b dispatch notes.

**Contract**: historical context for `design-step5b-prepare.sh` action routing. Current prompt-side Step 5b must branch on `NEXT_ACTION=` emitted by `scripts/larch.sh design step5b-prepare`; this file is not a prompt-side fallback table.

**When to load**: only for legacy/manual repair of old Step 5b transcripts.

---

## Current contract

Current `scripts/larch.sh design step5b-prepare` must emit a whole-line `NEXT_ACTION=...` row in `oos-filing-prepare.env`.

Valid actions remain:

| Action | Dispatch |
|---|---|
| `skip-pipeline` | Do not call `/larch:issue`. Follow `finalize-step5.md` for skip breadcrumb, warning handling, conditional annotate, and Step 5b.5 continuation. |
| `file-issues` | Invoke `/larch:issue` and annotate per `finalize-step5.md`. |
| `label-only` | Do not call `/larch:issue`. Run annotate in label-only mode per `finalize-step5.md`; `oos-issue.stdout.txt` and `oos-accepted-design.md` are not required. |
| `unknown-oos-status` | Stop for repair. Do not continue to Step 5b.5. |

Missing `NEXT_ACTION`, an unknown action, or a disagreement between `NEXT_ACTION` and `FILE_DESIGN_OOS_STATUS` is a repair stop. Do not derive a prompt-side route from `FILE_DESIGN_OOS_STATUS`.

`FILE_DESIGN_OOS_STATUS=label-only-retry` maps to `NEXT_ACTION=label-only` inside the prepare wrapper. `annotate-label-failed` and pending priority-label states must not dispatch Step 5b.5.

## Private records

Prepare removes security-tagged records before it writes the order file and the capped batch, and keeps them in `$DESIGN_TMPDIR/security-oos-observations.md`. A mixed batch still files its other records. Never pass sidecar content to `/larch:issue`.

Prepare exits 2 and prepares nothing when the accepted file or the aggregate pool leaves a code fence unclosed, when the batch's items are not its records one by one, or when the capped batch carries a security signal. It keeps that text in the same sidecar.

## Which records a filed issue covers

Prepare rolls the records past `OOS_ISSUES_PER_RUN_CAP` into the last slot of the capped batch. Annotate credits the issue of that slot to every record rolled into it, and adds each one's `Filed URL` and `OOS_FILE_MAP` row. A slot with `ISSUE_<i>_FAILED=true` credits none of its records, even when `/larch:issue` also printed a URL for it, because that filing was withdrawn. Those records stay unfiled for the next attempt.

One issue can stand for several slots, as when a slot is a duplicate of another. It gets the high-risk label when any of those slots is high-risk.

## Legacy note

Older prepare output could emit only `FILE_DESIGN_OOS_STATUS=`. The historical mapping was: `ready` to `file-issues`; `skip-sentinel`, `skip-already-filed-sentinel`, `skip-no-items`, and `skip-all-security` to `skip-pipeline`; every other status to `unknown-oos-status`. That mapping now belongs inside the prepare wrapper, where disagreement checks can fail closed before Step 5b.5.
