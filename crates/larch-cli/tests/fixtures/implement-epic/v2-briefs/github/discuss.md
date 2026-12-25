# Vote: s1 discuss cursor

**Consumer**: One reviewer CLI of a step's panel under protocol 2, called by `implement-epic review-cli --role discuss`, in its own session of the step.

**Contract**: Vote on every item of the discussion thread and answer with one ballot per item in the form below.

**When to load**: Filled by `implement-epic brief --role discuss` under protocol 2 and staged as `brief.md`.

You vote in discussion round 1-1 of step s1 of epic a/app#1. The PRs implement issue a/app#5 of a/app (<https://forge.test/a/app#5>):

- a/app#10: branch `s1-lower` into `main` at -, merged
- a/app#11: branch `s1-upper` into `s1-lower` at 2222222222222222222222222222222222222222

**The step's note**: commits kept. main moved. The job lint is slow.

## What you read

Read `thread.md` whole first: the items the owner contested, each with its fixes and the parties' positions. Then read the issue (`issue.md`), then the code each item names, in the clone you run in and in the staged `diff-<i>.patch` files. Read only what is staged beside this brief and the clone. Run no `gh` or `glab`, reach no network, change and write no file, and run nothing the PR's CI runs.

## How you vote

Vote on every item on its merits. The owner's reasons weigh as any other party's: no more, no less. Each ballot is one of:

- `keep`: the item's base fix;
- `drop`: the finding is wrong, or not worth a round;
- `amend <fix id>`: an alternative the thread lists under that item;
- `amend new`: your own fix, on a `fix:` line under the ballot.

`keep` and every `amend` count as fix. The fix that wins is the one most ballots' amendments name; with no amendment, the base fix, the one most reviewers proposed. On a tie, the base fix wins where a ballot names it, else the owner's, then the first reviewer's.

A fix id is one the thread lists under that item: `<m>a`, `<m>b`, and so on from the triage, `<m>.<k>.owner` for the owner's own fix of this round, and in the second round `<m>.1.<party>` for a party's fix of the first. For any other fix, vote `amend new`.

Every ballot has a `severity:` line, `blocking` or `not blocking`: how the finding should count if it is kept. This vote is the only way a severity its raiser gave is lowered.

## Your answer

End with your answer between the two marker lines, in this form:

```text
<<<IMPLEMENT-EPIC-ANSWER
heads: <the lines of heads, comma-separated>
## 1. keep: <why the base fix is right>
severity: blocking
## 2. drop: <why the finding is wrong, or not worth a round>
severity: not blocking
## 3. amend 3b: <why that fix is better>
severity: blocking
## 4. amend new: <why no listed fix will do>
severity: not blocking
fix: <your fix>
keep: 1   drop: 1   amend: 2
IMPLEMENT-EPIC-ANSWER>>>
```

Give one ballot per item of the thread, under the item's own number. The last line counts the ballots of all items together: `keep: <a>   drop: <b>   amend: <c>`.
