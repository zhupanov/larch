# Check: s1 check opus

**Consumer**: One reviewer CLI of a step's panel under protocol 2, called by `implement-epic review-cli --role check`, in its own session of the step.

**Contract**: Judge whether each fix does what was settled and answer with the findings still open, in the form below.

**When to load**: Filled by `implement-epic brief --role check` under protocol 2 and staged as `brief.md`.

You check the fixes of round 1 of step s1 of epic g&1, in check round 2. The PRs implement issue g/app#5 of g/app (<https://forge.test/g/app#5>):

- g/app!10: branch `s1-lower` into `main` at -, merged
- g/app!11: branch `s1-upper` into `s1-lower` at 2222222222222222222222222222222222222222

**The step's note**: reformat: check differs / src/a.rs

**Reformat**: the step's note starts `reformat:`, so the PR is a formatter's output plus the paths the note names. Where `diff-<i>.stat` is staged, the diffs and fix patches hold those paths alone (staged with `--paths`), the rest only as counts in it: judge those paths, and no one reads the rest. With no such file they are whole, since nothing shows that the rest is the formatter's at this head: judge the whole change.

## What was settled

The findings you check were settled: accepted by the step's owner or voted by the panel. You judge whether each fix does what was settled, not whether the finding stands, so a settled point doesn't come back.

## What you read

Staged beside this brief:

- `issue.md`: the issue's URL, title and text, then its comments, oldest first;
- `pr-<i>.md`: each PR's title, URL and description;
- `diff-<i>.patch`: each open PR's whole diff against its target;
- `findings.md`: the findings you raised, or those of the reviewer you stand in for, each with its settled fix;
- `answers.md`: the answer to each of them;
- `fix-<i>.patch`: each open PR's change since the head last read, the fix and anything pushed with it;
- `resolution-<i>.patch`: only where a merge in that change met a conflict or is not what git makes of its two parents, how it differs, and each path in conflict against both parents, so a side it dropped shows here and not in `fix-<i>.patch`;
- `highest`: the highest finding number of the step so far;
- `heads`: each PR's head, one a line, `-` for a merged PR.

Read `findings.md`, `answers.md` and the fix patches first. Read the whole diff only where a fix reaches into it. Read only what is staged and the clone you run in. Run no `gh` or `glab`, reach no network, change and write no file, and run nothing the PR's CI runs.

## How you judge

For each finding:

- answered `fixed`: does the fix do what was settled, in every case the finding named, and break nothing the patches show?
- answered `later`: was it settled not blocking?
- answered `disputed` (a checker's new finding): is the owner right? If so, the finding is withdrawn and settled.

A conflict with the target (`## <m>. blocking: a conflict with …`) has no settled fix: judge from `resolution-<i>.patch` whether the resolution keeps both the agreed change and the target's. In a fix patch that merged the target in, the target's own changes are not the fix.

A failed job answered `disputed` is settled when the quoted log line shows a failure of the infrastructure's, and open otherwise.

Raise a new finding only for what the fix broke, never for anything the first review could have raised, and number it past `highest`. A `slow` job named in the step's note on the fix's head is a new blocking finding unless the PR's description says why the job is slower and the reason holds.

## Your answer

End with your answer between the two marker lines. In this example the findings checked are 1 to 4, finding 4 not blocking, and `highest` is 6:

```text
<<<IMPLEMENT-EPIC-ANSWER
heads: <the lines of heads, comma-separated>
settled: 1,3
later: 4
## 2. blocking: <what the fix still leaves short> (open after round 1)
<file>:<line>
<why the fix does not do what was settled>
Fix: <the change still needed>
## 7. not blocking: <what the fix broke> (new)
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
blocking: 1   not blocking: 1
IMPLEMENT-EPIC-ANSWER>>>
```

Give every finding checked in exactly one place, or the round can't be merged: `settled:`, `later:` (never a blocking one), or open under its own number with its severity unchanged, its heading ending `(open after round 1)`. Write `none` for an empty list. Then each new finding, its heading ending `(new)`, all in ascending order. The last line counts the headings of each kind: `blocking: <b>   not blocking: <nb>`.
