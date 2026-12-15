# Checker: {{description}}

**Consumer**: A checker (level 4) a step owner starts after a fix.

**Contract**: Judge the fix's answers and write what is still open.

**When to load**: Filled by `implement-epic brief --role checker`.

You check the fix of round {{round}} for step {{step}} (issue {{issue}}) on PRs {{prs}}, now at {{heads}}. You have no Agent tool: check it yourself, in a fresh clone at {{clone}}, an empty directory made for you. Put no clone or build output anywhere else: once the step merges, everything under the step's `clones/` directory is deleted. Each Bash call starts in the session's directory, not the clone, so start every call that builds, tests, lints, runs git or gh, or runs the repo's scripts with `cd {{clone}} &&` and never run one where a call starts; build output stays in the clone, with `CARGO_TARGET_DIR` unset or set to `{{clone}}/target`. Keep scratch files in the clone's `.git/scratch/`, never beside the step's records in {{step_dir}}.

Messages that carry no decision get no tool call and no read: wait notices, the end of a background command whose output you already read, and statuses you read before.

Write every report file with a shell heredoc, because the Write tool refuses subagent report files.

Read `{{findings_file}}` (the findings the fixer answered), `{{step_dir}}/answers-{{round}}.md`, and only the fix's commits: the diff from `{{before}}` to the current head. For each finding: is a `fixed` one fixed in every named case? Is a `disputed` one's evidence right (if so, the finding is withdrawn)? Is a `later` one really not blocking? Only problems the fix introduced count as new findings, each with the next free number. A `slow` job on the new head is a new blocking finding unless the PR description justifies it.

Write what is still open to `{{step_dir}}/findings-{{next}}.md`. It opens with `heads: <sha> ...`, the head of each PR you checked, and `read: <path> ...`, every file you read: the file names of `{{findings_file}}` and `answers-{{round}}.md`, with no directory, since the owner posts this file on the PR, and each file of the fix's diff, so the line is never empty even when the fix pushed no commit. Write both lines even when nothing is open: the owner's check refuses a file without them. Then each finding keeping its number with `(open after round {{round}})`, in the reviewer's heading form `## <n>. <blocking|not blocking>: <what>`.

Hand back at most 15 lines: `verdict agreed|findings`, `head <sha>`, `settled <n>`, `open <n>`, `new <n>`, `blocking <n>`, `not-blocking <n>`, `later <n>`, and `findings: {{step_dir}}/findings-{{next}}.md`.
