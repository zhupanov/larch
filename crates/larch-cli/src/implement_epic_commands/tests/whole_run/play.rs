//! The parts the harness plays, as the briefs order them, for the
//! scenarios to chain: the session agent's acts (`references/v2/session.md`)
//! and an owner's work (`references/owner.md`), each through
//! `implement-epic` verbs by their command lines.
use super::{
    harness::{Harness, reference},
    served::{default_green, open_pr},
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
        let printed = self.verb(
            "brief",
            &[
                "--step",
                step,
                "--role",
                "owner",
                "--template",
                &reference("owner.md"),
            ],
        );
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

    /// One step's hand-back, by `watch`: `record`, the checkpoint, `clean`
    /// after a merge, and `post-merge` for each landing, the default
    /// branch's pipeline green. What `record` printed.
    pub fn record_handback(&self, step: &str) -> Vec<String> {
        let watched = self.verb("watch", &[]);
        assert_eq!(watched, [format!("handback {step}")]);
        let recorded = self.verb("record", &["--step", step]);
        self.checkpoint();
        if recorded.last().map(String::as_str) == Some("next merged") {
            self.verb("clean", &["--step", step]);
        }
        for line in &recorded {
            if let Some(landed) = line.strip_prefix("landed ") {
                let (project, commit) = landed.split_once(' ').expect("landed");
                default_green(self.harness, project, commit);
                let post = self.verb("post-merge", &["--project", project, "--commit", commit]);
                assert!(post[0].starts_with("pipeline green success "), "{post:?}");
            }
        }
        recorded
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

    pub fn log(&self, phase: &str, text: &str) {
        self.verb("log", &["--phase", phase, "--text", text]);
    }

    pub fn post(&self, file: &str) {
        self.verb("round-post", &["--file", file, "--pr", self.pr]);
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
        self.log("wait", &format!("{} {head}", self.pr));
        let waited = self
            .session
            .verb("ci-wait", &["--pr", self.pr, "--head", &head]);
        assert!(waited[0].starts_with("green "), "{waited:?}");
        self.log("pipeline", &format!("{} {head}", waited[0]));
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
                self.pr,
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

    /// Step 7: agreed at `head`, the landing, the clean, and the hand-back
    /// `merged`.
    pub fn land(&self, head: &str, counts: &Counts) {
        self.log_agreed(head, counts);
        let landed = self.verb("land", &["--prs", self.pr, "--heads", head]);
        let landing = landed.last().expect("landing").clone();
        assert!(landing.starts_with("merged"), "{landed:?}");
        self.verb("clean", &["--prs", self.pr]);
        let merged = self.session.harness.world.forge.state().changes[self.pr]
            .merge_commit
            .clone()
            .expect("merged");
        self.hand_back("merged", head, &merged, &landing, counts);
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
