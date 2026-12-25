//! The parts the harness plays, as the briefs order them, for the
//! scenarios to chain: the session agent's acts (`references/v2/session.md`)
//! and an owner's work (`references/v2/owner.md`), each through
//! `implement-epic` verbs by their command lines.
use super::{
    harness::{Harness, reference},
    served::{default_green, git, open_pr, push},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The session agent of one session: its run directory.
pub struct Session<'a> {
    pub harness: &'a Harness,
    pub run: String,
}

impl Session<'_> {
    /// `<verb> --run <run>` and `rest`, which must exit 0.
    pub fn verb(&self, verb: &str, rest: &[&str]) -> Vec<String> {
        let mut argv = vec![verb, "--run", &self.run];
        argv.extend_from_slice(rest);
        self.harness.ok(&argv)
    }

    pub fn next(&self) -> Vec<String> {
        self.verb("next", &[])
    }

    pub fn checkpoint(&self) -> Vec<String> {
        self.verb("checkpoint", &[])
    }

    pub fn step_dir(&self, step: &str) -> PathBuf {
        Path::new(&self.run).join("steps").join(step)
    }

    /// `start <step> issue`: the owner's brief, `step start`, its deadline
    /// and the pass's checkpoint, then the Agent call. The brief's text.
    pub fn start_owner(&self, step: &str) -> String {
        self.start_owner_with(step, &[])
    }

    /// [`Self::start_owner`] with `extra` arguments to `brief` (`--size`).
    pub fn start_owner_with(&self, step: &str, extra: &[&str]) -> String {
        let template = reference("v2/owner.md");
        let mut argv = vec!["--step", step, "--role", "owner", "--template", &template];
        argv.extend_from_slice(extra);
        let printed = self.verb("brief", &argv);
        let description = printed[1]
            .strip_prefix("description ")
            .expect("description");
        self.verb("step", &["start", step]);
        self.verb("deadline", &["--step", step, "--ci"]);
        self.checkpoint();
        self.harness.agent(description, "opus");
        let path = printed[0].strip_prefix("brief ").expect("brief");
        fs::read_to_string(path).expect("owner brief")
    }

    /// A successor owner of `step`, started `--why why`: its brief, its
    /// deadline, the pass's checkpoint, then the Agent call. Its
    /// description.
    pub fn start_successor(&self, step: &str, why: &str) -> String {
        let printed = self.verb(
            "brief",
            &[
                "--step",
                step,
                "--role",
                "owner",
                "--template",
                &reference("v2/owner.md"),
                "--why",
                why,
            ],
        );
        let description = printed[1]
            .strip_prefix("description ")
            .expect("description")
            .to_owned();
        self.verb("deadline", &["--step", step, "--ci"]);
        self.checkpoint();
        self.harness.agent(&description, "opus");
        description
    }

    /// A review owner of `step` in `review` or `agreed`, started `--why
    /// why`: `step review`, `round-fetch`, its brief, its deadline, the
    /// pass's checkpoint, then the Agent call. The brief's text.
    pub fn start_review_owner(&self, step: &str, why: &str) -> String {
        self.verb("step", &["review", step]);
        self.verb("round-fetch", &["--step", step]);
        let printed = self.verb(
            "brief",
            &[
                "--step",
                step,
                "--role",
                "owner",
                "--template",
                &reference("v2/owner.md"),
                "--why",
                why,
            ],
        );
        let description = printed[1]
            .strip_prefix("description ")
            .expect("description");
        self.verb("deadline", &["--step", step, "--ci"]);
        self.checkpoint();
        self.harness.agent(description, "opus");
        let path = printed[0].strip_prefix("brief ").expect("brief");
        fs::read_to_string(path).expect("owner brief")
    }

    /// One step's hand-back, by `watch`: `record`, the checkpoint, `clean`
    /// after a merge, and `post-merge` for each landing, the default
    /// branch's pipeline green. What `record` printed.
    pub fn record_handback(&self, step: &str) -> Vec<String> {
        let watched = self.verb("watch", &[]);
        assert_eq!(watched, [format!("handback {step}")]);
        let recorded = self.verb("record", &["--step", step]);
        self.after_record(step, &recorded);
        recorded
    }

    /// An owner's Agent call that returned with no hand-back file: its
    /// `reply` kept unchanged as `<run>/reply-<step>.md` and recorded with
    /// `record --reply`, then acted on as any hand-back. What `record`
    /// printed.
    pub fn record_reply(&self, step: &str, reply: &str) -> Vec<String> {
        let path = Path::new(&self.run).join(format!("reply-{step}.md"));
        fs::write(&path, reply).expect("reply");
        let recorded = self.verb(
            "record",
            &["--step", step, "--reply", &path.display().to_string()],
        );
        self.after_record(step, &recorded);
        recorded
    }

    /// The checkpoint after a `record`, `clean` after a merge, and
    /// `post-merge` for each landing, the default branch's pipeline green.
    fn after_record(&self, step: &str, recorded: &[String]) {
        self.checkpoint();
        if recorded.last().map(String::as_str) == Some("next merged") {
            self.verb("clean", &["--step", step]);
        }
        for line in recorded {
            if let Some(landed) = line.strip_prefix("landed ") {
                let (project, commit) = landed.split_once(' ').expect("landed");
                default_green(self.harness, project, commit);
                let post = self.verb("post-merge", &["--project", project, "--commit", commit]);
                assert!(post[0].starts_with("pipeline green success "), "{post:?}");
            }
        }
    }

    /// `done`: the summary, `finish`, the end-of-session sweep, the last
    /// checkpoint, and session `n`'s hand-back. `finish`'s lines.
    pub fn end_done(&self, n: u32, summary: &str) -> Vec<String> {
        let path = Path::new(&self.run).join("summary.md");
        fs::write(&path, summary).expect("summary");
        let file = path.display().to_string();
        let finished = self.verb("finish", &["--file", &file]);
        let swept = self.verb("stop-jobs", &[]);
        assert_eq!(swept, Vec::<String>::new());
        self.verb("checkpoint", &["--epic-closed"]);
        fs::write(
            self.harness.loop_dir().join(format!("session-{n}.md")),
            format!(
                "session: {n}\nverdict: done\nrun: {}\ncontinuation: none\nsummary: {file}\nwhy: every step is done\n",
                self.run
            ),
        )
        .expect("session hand-back");
        finished
    }
}

impl Session<'_> {
    /// Session `n`'s end with `verdict` other than `done`: its
    /// continuation, the sweep, which finds nothing left, the last
    /// checkpoint and its hand-back.
    pub fn end_with(&self, n: u32, verdict: &str, why: &str) {
        assert_eq!(self.end_swept(n, verdict, why, &[]), Vec::<String>::new());
    }

    /// [`Self::end_with`], the continuation naming the directories of the
    /// steps `under_way`, and the sweep's lines returned unchecked.
    pub fn end_swept(&self, n: u32, verdict: &str, why: &str, under_way: &[&str]) -> Vec<String> {
        let continuation = Path::new(&self.run).join("continue.md");
        let named: Vec<String> = under_way
            .iter()
            .map(|step| format!("- {}", self.step_dir(step).display()))
            .collect();
        let named = if named.is_empty() {
            String::new()
        } else {
            format!("\n\nUnder way:\n\n{}", named.join("\n"))
        };
        fs::write(
            &continuation,
            format!(
                "#### Where the run stands\n\nEnded {verdict}: {why}.{named}\n\n#### First\n\nRun `next`.\n\n#### Instructions\n\nnone.\n"
            ),
        )
        .expect("continuation");
        let file = continuation.display().to_string();
        assert_eq!(
            self.verb("continuation", &["--file", &file]),
            ["continuation ok"]
        );
        let swept = self.verb("stop-jobs", &[]);
        self.checkpoint();
        fs::write(
            self.harness.loop_dir().join(format!("session-{n}.md")),
            format!(
                "session: {n}\nverdict: {verdict}\nrun: {}\ncontinuation: {file}\nsummary: none\nwhy: {why}\n",
                self.run
            ),
        )
        .expect("session hand-back");
        swept
    }
}

/// An owner of one step on one PR, as `owner.md` orders its work.
pub struct Owner<'a> {
    pub session: &'a Session<'a>,
    pub step: &'a str,
    pub pr: &'a str,
}

impl Owner<'_> {
    pub fn verb(&self, verb: &str, rest: &[&str]) -> Vec<String> {
        let mut argv = vec!["--step", self.step];
        argv.extend_from_slice(rest);
        self.session.verb(verb, &argv)
    }

    /// The step's first PR, where its round files are posted.
    fn first_pr(&self) -> &str {
        self.pr.split(',').next().unwrap_or(self.pr)
    }

    pub fn log(&self, phase: &str, text: &str) {
        self.verb("log", &["--phase", phase, "--text", text]);
    }

    pub fn post(&self, file: &str) {
        self.verb("round-post", &["--file", file, "--pr", self.first_pr()]);
    }

    /// Step 1 and 2: the clone and the PR closing `issue`, written from a
    /// fixture, and its pipeline green. The PR's head.
    pub fn implement(&self, issue: &str) -> String {
        let number = issue.rsplit_once(['#', '!']).expect("issue").1;
        let (_, head) = open_pr(
            self.session.harness,
            &self.session.run,
            self.step,
            self.pr,
            &format!("{}.txt", self.step),
            &format!("{}\n", self.step),
            &format!("Closes #{number}.\n\n## What is left\n\nnone\n"),
        );
        self.green(&head);
        head
    }

    /// Step 3: the risk and the panel, then the first review at `head`
    /// with no finding. The hand-back's `reviewers:` value.
    pub fn first_review_clean(&self, head: &str) -> String {
        self.log("risk", "easy one new file");
        assert_eq!(self.verb("panel", &[]), ["panel codex cursor"]);
        self.review_clean(head)
    }

    /// One reviewer's call as `role` in `round`, its brief filled for
    /// round `number`, with `extra` arguments: a clone and `review-cli` per
    /// attempt, a failed call retried once. The file it wrote, if any.
    pub fn call_as(
        &self,
        cli: &str,
        role: &str,
        (number, round): (&str, &str),
        extra: &[&str],
    ) -> Option<String> {
        let prs = format!("prs={}", self.pr);
        let template = reference(&format!("v2/{role}.md"));
        let printed = self.verb(
            "brief",
            &[
                "--role",
                role,
                "--reviewer",
                cli,
                "--number",
                number,
                "--template",
                &template,
                "--set",
                &prs,
            ],
        );
        let brief = printed[0].strip_prefix("brief ").expect("brief").to_owned();
        for attempt in ["1", "2"] {
            let cloned = self.verb("clone", &["--prs", self.pr]);
            let clone = cloned[0].split('\t').nth(1).expect("clone").to_owned();
            let mut argv = vec![
                "review-cli",
                "--run",
                &self.session.run,
                "--step",
                self.step,
                "--cli",
                cli,
                "--role",
                role,
                "--round",
                round,
                "--attempt",
                attempt,
                "--brief",
                &brief,
                "--clone",
                &clone,
                "--prs",
                self.pr,
                "--post",
                self.first_pr(),
            ];
            argv.extend_from_slice(extra);
            let outcome = self
                .session
                .harness
                .run(&argv)
                .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
            if outcome.code == 0 {
                let wrote = outcome
                    .lines
                    .last()
                    .and_then(|line| line.strip_prefix("wrote "))
                    .unwrap_or_else(|| panic!("{:?}", outcome.lines));
                return Some(wrote.to_owned());
            }
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
        }
        None
    }

    /// One reviewer's review call in `round`: whether it wrote its
    /// findings.
    fn call(&self, cli: &str, round: &str) -> bool {
        self.call_as(cli, "review", (round, round), &[])
            .inspect(|wrote| assert_eq!(*wrote, format!("findings-{round}-{cli}.md")))
            .is_some()
    }

    /// A review round at `head` with no finding: the round reserved, each
    /// reviewer called, Opus standing in when neither Codex nor Cursor is
    /// left, then a triage and compiled list with no finding. The
    /// hand-back's `reviewers:` value.
    pub fn review_clean(&self, head: &str) -> String {
        let reserved = self.verb("round-review", &["--prs", self.pr]);
        let round = reserved
            .last()
            .and_then(|line| line.strip_prefix("round "))
            .unwrap_or_else(|| panic!("{reserved:?}"))
            .to_owned();
        let (mut ran, mut failed) = (Vec::new(), Vec::new());
        for cli in ["codex", "cursor"] {
            if self.call(cli, &round) {
                ran.push(cli);
            } else {
                failed.push(cli);
            }
        }
        if ran.is_empty() {
            assert!(self.call("opus", &round), "Opus stands in");
            ran.push("opus");
        }
        let failed_text = if failed.is_empty() {
            "-".to_owned()
        } else {
            failed.join(",")
        };
        self.log(
            "review",
            &format!("{round} ran {} failed {failed_text}", ran.join(",")),
        );
        let dir = self.session.step_dir(self.step);
        let dir_text = dir.display().to_string();
        fs::write(
            dir.join(format!("triage-{round}.md")),
            format!("heads: {head}\nreviewers: {}\n", ran.join(" ")),
        )
        .expect("triage");
        self.post(&format!("triage-{round}.md"));
        self.log("triage", &format!("{round} accepted 0 contested 0"));
        let settled = self
            .session
            .harness
            .ok(&["settle", "--dir", &dir_text, "--round", &round]);
        assert_eq!(
            settled.last().map(String::as_str),
            Some("due compile"),
            "{settled:?}"
        );
        fs::write(
            dir.join(format!("findings-{round}.md")),
            format!("heads: {head}\n"),
        )
        .expect("compiled");
        let checked = self.session.harness.ok(&[
            "check-worker",
            "--kind",
            "compiled",
            "--dir",
            &dir_text,
            "--round",
            &round,
        ]);
        assert_eq!(
            checked,
            [format!("findings-{round}.md: 0 blocking, 0 not blocking")]
        );
        self.post(&format!("findings-{round}.md"));
        let reviewers = format!("review {round} {}", ran.join(" "));
        if failed.is_empty() {
            reviewers
        } else {
            format!("{reviewers}, {} failed", failed.join(" "))
        }
    }

    /// The `agreed` log line at `head`.
    fn log_agreed(&self, head: &str, counts: &Counts) {
        self.log(
            "agreed",
            &format!(
                "{head} rounds {} blocking {} other {} capped {} decided_alone {}",
                counts.rounds, counts.blocking, counts.other, counts.capped, counts.decided_alone
            ),
        );
    }

    /// Step 7 where the session agent lands: agreed at `head`, and the
    /// hand-back `agreed`.
    pub fn agree(&self, head: &str, counts: &Counts) {
        self.log_agreed(head, counts);
        self.hand_back("agreed", head, "-", "-", counts);
    }

    /// Step 7: agreed at `head`, the landing, and the hand-back: `merged`
    /// after the clean, or `review-required` when the PR still owes an
    /// approval nothing lifted. A step of several PRs names them all in
    /// `pr`, and their heads in `head`, each list comma-separated.
    pub fn land(&self, head: &str, counts: &Counts) {
        self.log_agreed(head, counts);
        let landed = self.verb("land", &["--prs", self.pr, "--heads", head]);
        let landing = landed.last().expect("landing").clone();
        if landing.starts_with("review-required ") {
            self.hand_back("review-required", head, "-", &landing, counts);
            return;
        }
        assert!(landing.starts_with("merged"), "{landed:?}");
        self.verb("clean", &["--prs", self.pr]);
        // Each PR's merge commit, in the order of `mr`.
        let state = self.session.harness.world.forge.state();
        let merged = self
            .pr
            .split(',')
            .map(|pr| state.changes[pr].merge_commit.clone().expect("merged"))
            .collect::<Vec<_>>()
            .join(",");
        drop(state);
        self.hand_back("merged", head, &merged, &landing, counts);
    }

    /// `round`: the round reserved.
    pub fn reserve(&self) -> String {
        let reserved = self.verb("round", &["--prs", self.pr]);
        reserved
            .last()
            .and_then(|line| line.strip_prefix("round "))
            .unwrap_or_else(|| panic!("{reserved:?}"))
            .to_owned()
    }

    /// Conflict round `round` after agreement at `agreed`: a clone at the
    /// PR's branch, `merge-target`, and what it leaves resolved by the
    /// owner's fixed rule (its side's lines, then the target's it lacks).
    /// The merge pushed and answered; `checks same`, and when the resolution
    /// changed the agreed change, the one check after agreement by Codex;
    /// the pipeline green. The new head.
    pub fn conflict_round(&self, round: &str, agreed: &str) -> String {
        let harness = self.session.harness;
        let branch = harness.world.forge.state().changes[self.pr].branch.clone();
        let cloned = self.verb("clone", &["--prs", self.pr]);
        let clone = PathBuf::from(cloned[0].split('\t').nth(1).expect("clone"));
        git(&clone, &["checkout", "--quiet", &branch]);
        // The owner's git identity, which `merge-target` commits under.
        for (key, value) in [("user.name", "Owner"), ("user.email", "owner@test")] {
            git(&clone, &["config", key, value]);
        }
        let clone_text = clone.display().to_string();
        let merged = self.verb(
            "merge-target",
            &["--round", round, "--pr", self.pr, "--clone", &clone_text],
        );
        let last = merged.last().expect("merge-target");
        let resolver = last.strip_prefix("conflicts ").map_or_else(
            || {
                assert!(last.starts_with("clean "), "{merged:?}");
                merged[0].strip_prefix("resolver ").expect("resolver")
            },
            |paths| {
                resolve(&clone, paths);
                "owner"
            },
        );
        let head = push(harness, &clone, self.pr);
        self.log("note", &format!("pushed {head}: round {round}'s merge"));
        let dir = self.session.step_dir(self.step);
        let answers = dir.join(format!("answers-{round}.md"));
        fs::write(
            &answers,
            format!("## 1. fixed in {head}: resolved by {resolver}; both sides kept\n"),
        )
        .expect("answers");
        let findings = dir.join(format!("findings-{round}.md"));
        self.verb(
            "check-worker",
            &[
                "--kind",
                "answers",
                "--file",
                &answers.display().to_string(),
                "--fixed",
                "1",
                "--disputed",
                "0",
                "--later",
                "0",
                "--findings",
                &findings.display().to_string(),
            ],
        );
        self.post(&format!("findings-{round}.md"));
        self.post(&format!("answers-{round}.md"));
        let text = fs::read_to_string(&findings).expect("findings");
        let target = text
            .lines()
            .find_map(|line| line.strip_prefix("target: "))
            .and_then(|line| line.rsplit(' ').next())
            .expect("target");
        let same = harness.ok(&[
            "checks",
            "same",
            "--clone",
            &clone_text,
            "--target",
            target,
            "--before",
            agreed,
            "--head",
            &head,
        ]);
        if same[0].starts_with("changed ") {
            self.check_after(round, agreed);
        }
        self.green(&head);
        head
    }

    /// The one check after agreement of round `round`'s answers, by Codex.
    pub fn check_after(&self, round: &str, agreed: &str) {
        let harness = self.session.harness;
        let next = self.reserve();
        let dir = self.session.step_dir(self.step);
        let dir_text = dir.display().to_string();
        let planned = harness.ok(&[
            "checks", "after", "--dir", &dir_text, "--round", round, "--into", &next, "codex",
        ]);
        assert_eq!(planned, ["codex 1"]);
        self.post(&format!("after-{next}.md"));
        let (findings, answers) = (
            dir.join(format!("findings-{round}.md"))
                .display()
                .to_string(),
            dir.join(format!("answers-{round}.md"))
                .display()
                .to_string(),
        );
        let wrote = self.call_as(
            "codex",
            "check",
            (round, &next),
            &[
                "--findings",
                &findings,
                "--answers",
                &answers,
                "--before",
                agreed,
                "--only",
                "1",
            ],
        );
        assert_eq!(wrote, Some(format!("findings-{next}-codex.md")));
        let merged = harness.ok(&[
            "checks", "merge", "--dir", &dir_text, "--round", round, "--into", &next, "codex",
        ]);
        assert_eq!(merged[0], format!("wrote findings-{next}.md"), "{merged:?}");
        self.post(&format!("findings-{next}.md"));
        self.log("review", &format!("{next} ran codex failed -"));
    }

    /// The pipeline at `head`, green.
    pub fn green(&self, head: &str) {
        self.log("wait", &format!("{} {head}", self.pr));
        let waited = self
            .session
            .verb("ci-wait", &["--pr", self.pr, "--head", head]);
        assert!(waited[0].starts_with("green "), "{waited:?}");
        self.log("pipeline", &format!("{} {head}", waited[0]));
    }

    /// The hand-back `verdict` at `head`, with the review's counts.
    fn hand_back(&self, verdict: &str, head: &str, merged: &str, landing: &str, counts: &Counts) {
        let (step, pr) = (self.step, self.pr);
        let Counts {
            risk,
            reviewers,
            contested,
            settled,
            rounds,
            blocking,
            other,
            capped,
            decided_alone,
        } = counts;
        let handback = format!(
            "step: {step}\nverdict: {verdict}\nmr: {pr}\nhead: {head}\nmerged: {merged}\nlanding: {landing}\napprovals: none\ndone_by: -\nred_after: 0\nrisk: {risk}\nreviewers: {reviewers}\ncontested: {contested}\nsettled: {settled}\nrounds: {rounds}\nblocking: {blocking}\nother: {other}\ncapped: {capped}\ndecided_alone: {decided_alone}\nescalate: none\nfound: none\nnext: -\nleft: none\n"
        );
        fs::write(self.session.step_dir(step).join("handback.md"), handback).expect("hand-back");
    }
}

/// The owner's fixed rule for a merge's conflicts left at `paths`: each
/// file its side's lines, then the target's lines it lacks; then the merge
/// committed.
fn resolve(clone: &Path, paths: &str) {
    for path in paths.split(',') {
        let ours = git(clone, &["show", &format!(":2:{path}")]);
        let theirs = git(clone, &["show", &format!(":3:{path}")]);
        let mut lines: Vec<&str> = ours.lines().collect();
        for line in theirs.lines() {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        fs::write(clone.join(path), lines.join("\n") + "\n").expect("resolved");
        git(clone, &["add", "--", path]);
    }
    git(clone, &["commit", "--quiet", "--no-edit"]);
}

/// What an owner's review came to, for its `agreed` line and hand-back.
pub struct Counts {
    pub risk: String,
    /// The hand-back's `reviewers:` value.
    pub reviewers: String,
    pub contested: u32,
    pub settled: String,
    pub rounds: u32,
    pub blocking: u32,
    pub other: u32,
    pub capped: u32,
    pub decided_alone: u32,
}

impl Counts {
    /// One clean review of an easy step by `reviewers` (`review <n> ...`).
    pub fn clean(reviewers: String) -> Self {
        let rounds = reviewers
            .split(' ')
            .nth(1)
            .and_then(|n| n.parse().ok())
            .unwrap_or(1);
        Self {
            risk: "easy one new file".to_owned(),
            reviewers,
            contested: 0,
            settled: "accepted 0 agreed 0 majority 0 tie 0 dropped 0".to_owned(),
            rounds,
            blocking: 0,
            other: 0,
            capped: 0,
            decided_alone: 0,
        }
    }
}
