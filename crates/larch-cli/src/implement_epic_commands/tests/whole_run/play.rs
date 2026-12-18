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
    fn verb(&self, verb: &str, rest: &[&str]) -> Vec<String> {
        let mut argv = vec!["--step", self.step];
        argv.extend_from_slice(rest);
        self.session.verb(verb, &argv)
    }

    fn log(&self, phase: &str, text: &str) {
        self.verb("log", &["--phase", phase, "--text", text]);
    }

    fn post(&self, file: &str) {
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

    /// Step 3: the panel's first review at `head`, each reviewer's brief,
    /// clone and call, then a triage and compiled list with no finding.
    pub fn first_review_clean(&self, head: &str) {
        self.log("risk", "easy one new file");
        assert_eq!(self.verb("panel", &[]), ["panel codex cursor"]);
        let reserved = self.verb("round-review", &["--prs", self.pr]);
        assert_eq!(
            reserved.last().map(String::as_str),
            Some("round 1"),
            "{reserved:?}"
        );
        let template = reference("v2/review.md");
        let prs = format!("prs={}", self.pr);
        for cli in ["codex", "cursor"] {
            let printed = self.verb(
                "brief",
                &[
                    "--role",
                    "review",
                    "--reviewer",
                    cli,
                    "--number",
                    "1",
                    "--template",
                    &template,
                    "--set",
                    &prs,
                ],
            );
            let brief = printed[0].strip_prefix("brief ").expect("brief").to_owned();
            let cloned = self.verb("clone", &["--prs", self.pr]);
            let clone = cloned[0].split('\t').nth(1).expect("clone").to_owned();
            let wrote = self.verb(
                "review-cli",
                &[
                    "--cli",
                    cli,
                    "--role",
                    "review",
                    "--round",
                    "1",
                    "--attempt",
                    "1",
                    "--brief",
                    &brief,
                    "--clone",
                    &clone,
                    "--prs",
                    self.pr,
                    "--post",
                    self.pr,
                ],
            );
            assert_eq!(
                wrote.last(),
                Some(&format!("wrote findings-1-{cli}.md")),
                "{wrote:?}"
            );
        }
        self.log("review", "1 ran codex,cursor failed -");
        let dir = self.session.step_dir(self.step);
        let dir_text = dir.display().to_string();
        fs::write(
            dir.join("triage-1.md"),
            format!("heads: {head}\nreviewers: codex cursor\n"),
        )
        .expect("triage");
        self.post("triage-1.md");
        self.log("triage", "1 accepted 0 contested 0");
        let settled = self
            .session
            .harness
            .ok(&["settle", "--dir", &dir_text, "--round", "1"]);
        assert_eq!(
            settled.last().map(String::as_str),
            Some("due compile"),
            "{settled:?}"
        );
        fs::write(dir.join("findings-1.md"), format!("heads: {head}\n")).expect("compiled");
        let checked = self.session.harness.ok(&[
            "check-worker",
            "--kind",
            "compiled",
            "--dir",
            &dir_text,
            "--round",
            "1",
        ]);
        assert_eq!(checked, ["findings-1.md: 0 blocking, 0 not blocking"]);
        self.post("findings-1.md");
    }

    /// Step 7 where the session agent lands: agreed at `head` after one
    /// round, and the hand-back `agreed`.
    pub fn agree(&self, head: &str) {
        self.log(
            "agreed",
            &format!("{head} rounds 1 blocking 0 other 0 capped 0 decided_alone 0"),
        );
        self.hand_back("agreed", head, "-", "-");
    }

    /// Step 7: agreed at `head` after one round, the landing, the clean,
    /// and the hand-back `merged`.
    pub fn land(&self, head: &str) {
        self.log(
            "agreed",
            &format!("{head} rounds 1 blocking 0 other 0 capped 0 decided_alone 0"),
        );
        let landed = self.verb("land", &["--prs", self.pr, "--heads", head]);
        let landing = landed.last().expect("landing").clone();
        assert!(landing.starts_with("merged"), "{landed:?}");
        self.verb("clean", &["--prs", self.pr]);
        let merged = self.session.harness.world.forge.state().changes[self.pr]
            .merge_commit
            .clone()
            .expect("merged");
        self.hand_back("merged", head, &merged, &landing);
    }

    /// The hand-back of one round with no finding: `verdict` at `head`.
    fn hand_back(&self, verdict: &str, head: &str, merged: &str, landing: &str) {
        let (step, pr) = (self.step, self.pr);
        let handback = format!(
            "step: {step}\nverdict: {verdict}\nmr: {pr}\nhead: {head}\nmerged: {merged}\nlanding: {landing}\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy one new file\nreviewers: review 1 codex cursor\ncontested: 0\nsettled: accepted 0 agreed 0 majority 0 tie 0 dropped 0\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
        );
        fs::write(self.session.step_dir(step).join("handback.md"), handback).expect("hand-back");
    }
}
