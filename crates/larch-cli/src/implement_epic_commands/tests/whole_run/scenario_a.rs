//! Scenario a, plan to done (#9210 rule 5a), on both fake forges: an epic
//! of six issue steps over two repositories (one blocked by another, one
//! `merge_after`, one blocked by an `:agreed` step), a reformat step, a
//! chore and a skill step whose fake skill opens two PRs. The session agent
//! drafts the state from a plan with none and acts on every `next` line in
//! order; session 1 drains at the loop driver's context limit and session 2
//! goes on from its continuation to `done`.
use super::{
    super::names,
    harness::{Harness, input, reference},
    play::{Counts, Owner, Session},
    served::{bare_of, default_green, git, green_on, serve},
};
use larch_core::implement_epic::{
    blocks,
    forge::{Branch, ChangeState, ChildStatus, ForgeKind},
    table::{STATE_COLUMNS, Step},
};
use larch_test_support::CallHook;
use serde_json::json;
use std::{collections::BTreeMap, fmt::Write as _, fs, path::Path};

/// The epic's plan: step, kind, the issue's project (`-` for none) and
/// number, `blocked_by`, `merge_after` and note.
pub const PLAN: [(&str, &str, &str, u32, &str, &str, &str); 9] = [
    ("s1", "issue", "app", 5, "-", "-", "-"),
    ("s2", "issue", "lib", 6, "s1", "-", "-"),
    ("s3", "issue", "app", 7, "-", "s2", "-"),
    ("s4", "issue", "app", 8, "s3:agreed", "-", "-"),
    ("s5", "issue", "lib", 9, "-", "-", "-"),
    ("s6", "issue", "app", 10, "s5", "-", "-"),
    ("r1", "reformat", "app", 11, "-", "-", "-"),
    ("c1", "chore", "app", 12, "-", "-", "-"),
    ("k1", "skill", "-", 0, "-", "-", "skill: release"),
];

/// Session `n`'s own transcript at `tokens` of context, where `context
/// --driver` reads it: a sub-agent of the loop driver's transcript.
pub fn at_context(harness: &Harness, n: u32, tokens: u64) {
    let dir = harness.transcript.with_extension("").join("subagents");
    fs::create_dir_all(&dir).expect("subagents");
    let request = json!({
        "type": "assistant",
        "timestamp": "2026-01-01T00:01:00Z",
        "message": {
            "id": format!("m{n}"),
            "model": "claude-haiku-5-5",
            "content": [],
            "usage": {"input_tokens": tokens, "output_tokens": 1},
        },
    });
    fs::write(dir.join(format!("s{n}.jsonl")), format!("{request}\n")).expect("jsonl");
    fs::write(
        dir.join(format!("s{n}.meta.json")),
        json!({"description": format!("session {n}")}).to_string(),
    )
    .expect("meta");
}

/// An owner's work from its PR to its agreement: the agreed head and what
/// the review came to.
pub type Review = fn(&Owner, &str) -> (String, Counts);

/// The owner's PR from a fixture and one clean review.
pub fn clean(owner: &Owner, issue: &str) -> (String, Counts) {
    let head = owner.implement(issue);
    let reviewers = owner.first_review_clean(&head);
    (head, Counts::clean(reviewers))
}

/// The session agent's acts on `next` lines, and every line it acted on.
pub struct Acts<'a> {
    pub harness: &'a Harness,
    pub kind: ForgeKind,
    /// Each step's issue.
    pub issues: BTreeMap<&'static str, String>,
    pub done: Vec<String>,
    /// Each step's owner's review, [`clean`] for a step not named.
    pub reviews: BTreeMap<&'static str, Review>,
    /// Each bound lift question asked: its step, ref and PR.
    pub questions: Vec<(String, String, String)>,
}

/// Run a reformat verb and record its output; the record's lines.
fn scripted_reformat(session: &Session, step: &str, verb: &str) -> Vec<String> {
    let printed = session.verb(verb, &["--step", step]);
    let output = session.step_dir(step).join(format!("{verb}-1.out"));
    fs::write(&output, printed.join("\n") + "\n").expect("output");
    let file = output.display().to_string();
    session.verb("reformat-record", &["--step", step, "--file", &file])
}

impl<'a> Acts<'a> {
    pub fn new(
        harness: &'a Harness,
        kind: ForgeKind,
        issues: BTreeMap<&'static str, String>,
        reviews: BTreeMap<&'static str, Review>,
    ) -> Self {
        Self {
            harness,
            kind,
            issues,
            done: Vec::new(),
            reviews,
            questions: Vec::new(),
        }
    }

    /// One scheduler pass: every line acted on in order. Its verdict.
    pub fn pass(&mut self, session: &Session) -> String {
        let mut lines = session.next();
        let verdict = lines.pop().expect("a verdict");
        for line in lines {
            self.act(session, &line);
        }
        verdict
    }

    pub fn act(&mut self, session: &Session, line: &str) {
        self.done.push(line.to_owned());
        match line.split(' ').collect::<Vec<_>>().as_slice() {
            ["start", step, "issue"] => self.own(session, step),
            ["start", step, "skill"] => self.skill(session, step),
            ["review", step] => self.review(session, step),
            ["land", step] => {
                // The owner's hand-back, or, for a step agreed before this
                // run (a migrated one), the PRs and heads the state gives.
                let (prs, heads) = fs::read_to_string(session.step_dir(step).join("handback.md"))
                    .map_or_else(
                        |_| {
                            let row = self.row(step);
                            (row.mr.join(","), row.head.join(","))
                        },
                        |handback| {
                            let field = |key: &str| {
                                handback
                                    .lines()
                                    .find_map(|line| line.strip_prefix(&format!("{key}: ")))
                                    .expect("field")
                                    .to_owned()
                            };
                            (field("mr"), field("head"))
                        },
                    );
                self.land(session, step, &prs, &heads);
            }
            // A split step closes only once every part has merged.
            ["close", step] => {
                match self
                    .harness
                    .run(&["step", "--run", &session.run, "close", step])
                {
                    Err(why) if why.starts_with("close refused: parts ") => {
                        self.done.push(format!("later {step}"));
                    }
                    closed => {
                        assert_eq!(closed.map(|outcome| outcome.code), Ok(0), "close {step}");
                        session.checkpoint();
                    }
                }
            }
            ["reformat", step] => self.reformat(session, step),
            ["chore", step] => {
                let done = session.verb("chore", &["--step", step]);
                assert_eq!(done.last().map(String::as_str), Some("chore c1 2 0"));
                session.checkpoint();
                session.verb("step", &["close", step]);
                session.checkpoint();
            }
            // A row of the waiting list, printed in full: nothing to do.
            ["waiting", ..] => {}
            _ => panic!("no act for `{line}`"),
        }
    }

    /// `start <step> issue`: its owner from the PR to its hand-back,
    /// landing it unless its brief's land line leaves that to the session.
    fn own(&self, session: &Session, step: &str) {
        let brief = session.start_owner(step);

        let issue = &self.issues[step];
        let (project, number) = issue.rsplit_once(['#', '!']).expect("issue");
        let number: u32 = number.parse().expect("number");
        let pr = format!("{project}{}{}", names(self.kind).change, number + 20);
        let owner = Owner {
            session,
            step,
            pr: &pr,
        };
        let review = self.reviews.get(step).copied().unwrap_or(clean);
        let (head, counts) = review(&owner, issue);
        if brief.contains("The session agent lands this step") {
            owner.agree(&head, &counts);
        } else {
            owner.land(&head, &counts);
        }
        session.record_handback(step);
        // The outage rule: a panel CLI that failed is an anomaly, and the
        // reviewers are probed again before the next start.
        if counts.reviewers.contains(" failed") {
            session.verb(
                "anomaly",
                &[
                    "--what",
                    &format!("{step}: {}", counts.reviewers),
                    "--where",
                    "review-cli",
                    "--instead",
                    "the step went on with the reviewers that ran",
                ],
            );
            self.harness.reviewers(Path::new(&session.run));
        }
    }

    /// `step`'s row in the epic's state, as `show` prints it.
    fn row(&self, step: &str) -> Step {
        let body = self.harness.world.forge.state().issues[self.harness.epic]
            .body
            .clone();
        blocks::read_state(&body, 2)
            .expect("state")
            .expect("state block")
            .state
            .table
            .get(step)
            .cloned()
            .expect("the step's row")
    }

    /// `review <step>`: a review owner `--why other` on the PRs the state
    /// gives the step, one clean review round at their heads, then its
    /// landing (or agreement, when its brief leaves the landing to the
    /// session agent) and its hand-back.
    fn review(&self, session: &Session, step: &str) {
        let brief = session.start_review_owner(step, "other");
        // The step's every PR, merged ones too, at the heads the state gives.
        let row = self.row(step);
        let (prs, heads) = (row.mr.join(","), row.head.join(","));
        let owner = Owner {
            session,
            step,
            pr: &prs,
        };
        owner.log("risk", "easy one new file");
        let counts = Counts::clean(owner.review_clean(&heads));
        if brief.contains("The session agent lands this step") {
            owner.agree(&heads, &counts);
        } else {
            owner.land(&heads, &counts);
        }
        session.record_handback(step);
    }

    /// Landing what no owner landed: `land` once, `land-record` on its
    /// output, `post-merge` for each landing and `clean`.
    fn land(&mut self, session: &Session, step: &str, prs: &str, heads: &str) {
        let printed = session.verb("land", &["--step", step, "--prs", prs, "--heads", heads]);
        let dir = session.step_dir(step);
        let k = (1..100)
            .find(|k| !dir.join(format!("land-{k}.out")).exists())
            .expect("a free name");
        let output = dir.join(format!("land-{k}.out"));
        fs::write(&output, printed.join("\n") + "\n").expect("land output");
        let file = output.display().to_string();
        let recorded = session.verb("land-record", &["--step", step, "--file", &file]);
        session.checkpoint();
        if recorded.contains(&format!("owner {step} why=conflict")) {
            let round = recorded
                .iter()
                .find_map(|line| line.strip_prefix(&format!("findings {step} findings-")))
                .and_then(|name| name.strip_suffix(".md"))
                .expect("the conflict round");
            self.conflict_owner(session, step, prs, (round, heads));
            return;
        }
        if recorded
            .iter()
            .any(|line| line.starts_with("approval ") || line.starts_with("review-required"))
        {
            // A withdrawn lift leaves the approval row and asks no question.
            if !printed
                .last()
                .is_some_and(|line| line.contains(" lift withdrawn: "))
            {
                self.ask_lifts(session, step, (prs, heads), &recorded);
            }
            self.done.push(format!("waits {step}"));
            return;
        }
        // An agreed reformat with no proof, as an older larch's, is checked
        // and recorded again.
        if recorded
            .iter()
            .any(|line| line.starts_with("blocked ") && line.contains("run `reformat-check`"))
        {
            let checked = scripted_reformat(session, step, "reformat-check");
            assert_eq!(
                checked.last(),
                Some(&format!("next land {step}")),
                "{checked:?}"
            );
            self.land(session, step, prs, heads);
            return;
        }
        let mut landed = false;
        for line in &recorded {
            if let Some(landing) = line.strip_prefix("landed ") {
                let (project, commit) = landing.split_once(' ').expect("landed");
                default_green(self.harness, project, commit);
                let post = session.verb("post-merge", &["--project", project, "--commit", commit]);
                assert!(post[0].starts_with("pipeline green success "), "{post:?}");
                landed = true;
            }
        }
        assert!(landed, "{printed:?} {recorded:?}");
        session.verb("clean", &["--step", step]);
        session.checkpoint();
        self.done.push(format!("landed {step}"));
    }

    /// *Lifts*: for each `approval <PR>` line `land-record` printed, `land --check`; on its `approval <why> <URL>` line for that
    /// PR, a bound question, settled at once when a grant covers it.
    fn ask_lifts(
        &mut self,
        session: &Session,
        step: &str,
        (prs, heads): (&str, &str),
        recorded: &[String],
    ) {
        for pr in recorded
            .iter()
            .filter_map(|line| line.strip_prefix("approval "))
        {
            let checked = session.verb(
                "land",
                &["--step", step, "--prs", prs, "--heads", heads, "--check"],
            );
            let Some(why) = checked.iter().find_map(|line| {
                let rest = line.strip_prefix("approval ")?;
                let (why, url) = rest.rsplit_once(' ')?;
                url.ends_with(pr.rsplit(['#', '!', '/']).next()?)
                    .then(|| why.to_owned())
            }) else {
                continue;
            };
            let added = session.verb(
                "waiting-add",
                &[
                    "--kind",
                    "question",
                    "--holds",
                    step,
                    "--why",
                    &format!("{pr} owes only an approval ({why}). Lift it?"),
                    "--lift",
                    pr,
                ],
            );
            let reference = added[0]
                .strip_prefix("waiting ")
                .and_then(|rest| rest.strip_suffix(" added"))
                .unwrap_or_else(|| panic!("{added:?}"))
                .to_owned();
            self.settle_lift(session, &reference, pr);
            self.questions
                .push((step.to_owned(), reference, pr.to_owned()));
        }
    }

    /// `waiting-settle --lift`: whether it settled; a refusal leaves the
    /// question for the operator.
    pub fn settle_lift(&self, session: &Session, reference: &str, pr: &str) -> bool {
        let run = session.run.clone();
        self.harness
            .run(&[
                "waiting-settle",
                "--run",
                &run,
                "--reference",
                reference,
                "--lift",
                pr,
            ])
            .is_ok_and(|outcome| outcome.code == 0)
    }

    /// A review owner `--why conflict` for conflict round `round` after
    /// agreement at `agreed`: the round resolved and checked, and the
    /// hand-back `agreed` at the new head, for the session agent to land.
    fn conflict_owner(
        &mut self,
        session: &Session,
        step: &str,
        pr: &str,
        (round, agreed): (&str, &str),
    ) {
        session.start_review_owner(step, "conflict");
        let owner = Owner { session, step, pr };
        let head = owner.conflict_round(round, agreed);
        let mut reviewers = "review 1 codex cursor".to_owned();
        if session
            .step_dir(step)
            .join(format!(
                "after-{}.md",
                round.parse::<u32>().expect("round") + 1
            ))
            .exists()
        {
            reviewers.push_str("; after codex");
        }
        owner.agree(&head, &Counts::clean(reviewers));
        session.record_handback(step);
        self.done.push(format!("conflict {step}"));
    }

    /// `reformat <step>`: `reformat-do`, whose PR the forge opens at the
    /// branch as pushed, and its record, `reformat-check`, its record, and
    /// the landing.
    fn reformat(&mut self, session: &Session, step: &str) {
        let issue = self.issues[step].clone();
        let (project, number) = issue.rsplit_once(['#', '!']).expect("issue");
        let next = self.harness.world.forge.state().next_number + 1;
        let pr = format!("{project}{}{next}", names(self.kind).change);
        let served = bare_of(self.harness, project);
        let branch = format!("{number}-reformat");
        let forge = self.harness.world.forge.clone();
        let opened = (served.clone(), branch.clone(), pr.clone());
        self.harness.world.forge.state().before.insert(
            "create_change".to_owned(),
            CallHook(Box::new(move || {
                let (served, branch, pr) = opened;
                let head = git(&served, &["rev-parse", &branch]);
                green_on(&forge, &pr, &head);
                forge.state().created_head = Some(head);
            })),
        );
        let record = |verb: &str| scripted_reformat(session, step, verb);
        assert_eq!(record("reformat-do"), [format!("next check {step}")]);
        // The formatter's branch has the default branch as its merge base.
        let head = git(&served, &["rev-parse", &branch]);
        let main = git(&served, &["rev-parse", "main"]);
        let mut state = self.harness.world.forge.state();
        let change = state.changes.get_mut(&pr).expect("reformat PR");
        assert_eq!(change.head, head);
        change.merge_base = Some(main);
        drop(state);
        let checked = record("reformat-check");
        assert_eq!(
            checked.last(),
            Some(&format!("next land {step}")),
            "{checked:?}"
        );
        session.checkpoint();
        self.land(session, step, &pr, &head);
    }

    /// `start <step> skill`: its brief, `step start` and the Agent call;
    /// the fake skill opens and merges a PR in each repository and reports
    /// each target; then `skill-record` and the close.
    fn skill(&self, session: &Session, step: &str) {
        let printed = session.verb(
            "brief",
            &[
                "--step",
                step,
                "--role",
                "skill",
                "--template",
                &reference("v2/skill-step.md"),
            ],
        );
        let description = printed[1]
            .strip_prefix("description ")
            .expect("description")
            .to_owned();
        session.verb("step", &["start", step]);
        session.checkpoint();
        self.harness.agent(&description, "opus");
        let dir = session.step_dir(step);
        fs::write(dir.join("called"), format!("{description}\n")).expect("called");
        let n = names(self.kind);
        let reports = dir.join("reports");
        fs::create_dir_all(&reports).expect("reports");
        let mut prs = Vec::new();
        for (project, number, digit) in [(n.app, 40, "4"), (n.lib, 41, "5")] {
            let pr = format!("{project}{}{number}", n.change);
            self.harness
                .world
                .forge
                .add_change(&pr, "release", &digit.repeat(40));
            let mut state = self.harness.world.forge.state();
            let change = state.changes.get_mut(&pr).expect("skill PR");
            change.state = ChangeState::Merged;
            change.merge_commit = Some(digit.repeat(40));
            drop(state);
            let file = reports.join(format!("{}.md", project.replace('/', "%2F")));
            let tmp = file.with_extension("md.tmp");
            fs::write(
                &tmp,
                format!("target: {project}\nfix: no\nReleased {pr}.\n"),
            )
            .expect("report");
            fs::rename(&tmp, &file).expect("report");
            prs.push(pr);
        }
        let gathered = self
            .harness
            .ok(&["reports", "--step-dir", &dir.display().to_string()]);
        assert_eq!(
            gathered.last().map(String::as_str),
            Some("reported"),
            "{gathered:?}"
        );
        fs::write(
            dir.join("handback.md"),
            format!(
                "step: {step}\nfinished: yes\nmerged: {}\nwaiting: none\nstopped: none\nissues: none\n",
                prs.join(",")
            ),
        )
        .expect("skill hand-back");
        let recorded = session.verb("skill-record", &["--step", step]);
        assert_eq!(
            recorded.last().map(String::as_str),
            Some("next close"),
            "{recorded:?}"
        );
        session.checkpoint();
        session.verb("step", &["close", step]);
        session.checkpoint();
    }
}

/// Session `n`'s end at `drain 0`: its continuation, naming every step's
/// directory, kept; the sweep, the last checkpoint and its hand-back
/// `next`. The continuation's path.
pub fn end_drained(harness: &Harness, session: &Session, n: u32) -> String {
    let mut dirs: Vec<String> = fs::read_dir(Path::new(&session.run).join("steps"))
        .expect("steps")
        .flatten()
        .map(|entry| entry.path().display().to_string())
        .collect();
    dirs.sort();
    let continuation = Path::new(&session.run).join("continue.md");
    fs::write(
        &continuation,
        format!(
            "#### Where the run stands\n\nDrained at the driver's context limit. Step directories:\n\n{}\n\n#### First\n\nRun `next`.\n\n#### Instructions\n\nnone.\n",
            dirs.iter()
                .map(|dir| format!("- {dir}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .expect("continuation");
    let file = continuation.display().to_string();
    assert_eq!(
        session.verb("continuation", &["--file", &file]),
        ["continuation ok"]
    );
    assert_eq!(session.verb("stop-jobs", &[]), Vec::<String>::new());
    session.checkpoint();
    fs::write(
        harness.loop_dir().join(format!("session-{n}.md")),
        format!(
            "session: {n}\nverdict: next\nrun: {}\ncontinuation: {file}\nsummary: none\nwhy: drained at the driver's context limit\n",
            session.run
        ),
    )
    .expect("session hand-back");
    file
}

/// The epic's children, the chore's superseded PR and branch, and the served
/// repositories. Each step's issue.
pub fn children(harness: &Harness, kind: ForgeKind) -> BTreeMap<&'static str, String> {
    let n = names(kind);
    serve(harness, n.app);
    serve(harness, n.lib);
    let superseded = format!("{}{}60", n.app, n.change);
    harness
        .world
        .forge
        .add_change(&superseded, "old-work", &"6".repeat(40));
    let mut state = harness.world.forge.state();
    state
        .changes
        .get_mut(&superseded)
        .expect("superseded")
        .draft = true;
    state.branches.insert(
        format!("{}:old-work", n.app),
        Branch {
            head: "a11ce".repeat(8),
            protected: false,
            default: false,
        },
    );
    drop(state);
    let mut issues = BTreeMap::new();
    for (step, step_kind, project, number, ..) in PLAN {
        let project = match project {
            "app" => n.app,
            "lib" => n.lib,
            _ => continue,
        };
        let issue = harness.child(project, number);
        let body = match step_kind {
            "reformat" => "Format the app.\n```reformat\nmake fmt\n```\n".to_owned(),
            "chore" => format!(
                "Clean up.\n<!-- implement-epic:chore -->\n```chore\nclose-pr {superseded} old-work draft superseded\ndelete-branch {} old-work\n```\n",
                n.app
            ),
            _ => "A leaf.\n".to_owned(),
        };
        harness
            .world
            .forge
            .state()
            .issues
            .get_mut(&issue)
            .expect("child")
            .body = body;
        issues.insert(step, issue);
    }
    issues
}

/// The state the session agent writes from the plan.
pub fn draft(issues: &BTreeMap<&'static str, String>) -> String {
    let mut text = STATE_COLUMNS.join("\t") + "\n";
    for (step, kind, _, _, blocked_by, merge_after, note) in PLAN {
        let issue = issues.get(step).map_or("-", String::as_str);
        let _ = writeln!(
            text,
            "{step}\t{kind}\t{issue}\t{blocked_by}\t{merge_after}\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t{note}"
        );
    }
    text
}

/// Session 1: the plan drafted into a state, one pass, then the drain at
/// the driver's context limit. The continuation's path.
fn session_one(acts: &mut Acts) -> String {
    let harness = acts.harness;
    harness.loop_start(None).expect("loop-start");
    let (run, _, started) = harness.start_session_lines(1);
    harness.reviewers(Path::new(&run));
    let session = Session { harness, run };
    assert!(started.contains(&"state none".to_owned()), "{started:?}");
    let file = Path::new(&session.run).join("draft.tsv");
    fs::write(&file, draft(&acts.issues)).expect("draft");
    let drafted = session.verb("draft", &["--file", &file.display().to_string()]);
    assert!(
        drafted.contains(&format!("chore-child {}", acts.issues["c1"])),
        "{drafted:?}"
    );
    session.verb("show", &[]);
    assert_eq!(
        session.verb("continuation-read", &[]),
        ["continuation none"]
    );
    assert_eq!(acts.pass(&session), "go");
    at_context(harness, 1, 210_000);
    assert_eq!(
        session.verb("context", &["--description", "session 1", "--driver"]),
        ["hand-back 210000 1"]
    );
    let checked = session.checkpoint();
    assert!(
        checked.contains(&"driver 210000 over".to_owned()),
        "{checked:?}"
    );
    while acts.pass(&session) != "drain 0" {}
    let continuation = end_drained(harness, &session, 1);
    drop(session);
    assert_eq!(
        harness.loop_end().expect("loop-end"),
        [format!("start\t{continuation}")]
    );
    continuation
}

/// Session 2, from `continuation`, to `done`: what `loop-end` printed.
fn session_two(acts: &mut Acts, continuation: &str) -> Vec<String> {
    let harness = acts.harness;
    let started = harness.loop_start(None).expect("second loop-start");
    assert!(started.contains(&"session\t2".to_owned()), "{started:?}");
    let (run, brief) = harness.start_session(2);
    assert!(input(&brief, "Continuation").starts_with(&format!("{continuation} ")));
    let session = Session { harness, run };
    // Session 1 handed back: nothing of it is held (#9777).
    assert_eq!(session.verb("recover", &[]), ["recovered"]);
    session.verb("waiting-check", &[]);
    let read = session.verb("continuation-read", &["--file", continuation]);
    assert_eq!(
        read[0],
        format!("continuation {}/continued.md", session.run),
        "{read:?}"
    );
    loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            "done" => break,
            verdict => panic!("session 2 ended `{verdict}`: {:?}", acts.done),
        }
    }
    session.end_done(
        2,
        "Six issue steps, a reformat, a chore and a release landed.\n",
    );
    drop(session);
    harness.loop_end().expect("loop-end")
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_a(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let mut acts = Acts::new(&harness, kind, children(&harness, kind), BTreeMap::new());
    let continuation = session_one(&mut acts);
    let first = acts.done.len();
    let ended = session_two(&mut acts, &continuation);

    // Ends `done`: the epic closed, the summary and the per-step table
    // printed, and every child closed with its status.
    assert_eq!(ended[0], "done", "{ended:?}");
    assert!(
        ended
            .iter()
            .any(|line| line.starts_with("Summary: Six issue")),
        "{ended:?}"
    );
    for (step, ..) in PLAN {
        assert!(
            ended
                .iter()
                .any(|line| line.starts_with(&format!("{step} "))),
            "{step}: {ended:?}"
        );
    }
    let at = |line: &str| {
        acts.done
            .iter()
            .position(|done| done == line)
            .unwrap_or_else(|| panic!("`{line}` never acted on: {:?}", acts.done))
    };
    // s2 waits on s1's close; s4 starts on s3's agreement, before s3 lands
    // after s2; s2 and s4 start in session 2.
    assert!(at("close s1") < at("start s2 issue"));
    assert!(at("start s4 issue") < at("landed s3"));
    assert!(at("start s2 issue") < at("landed s3"));
    assert!(at("start s2 issue") >= first && at("start s4 issue") >= first);
    let n = names(kind);
    let superseded = format!("{}{}60", n.app, n.change);
    let state = harness.world.forge.state();
    assert!(!state.issues[harness.epic].open, "the epic is closed");
    for issue in acts.issues.values() {
        let child = &state.issues[issue];
        assert_eq!(
            (child.open, child.status),
            (false, Some(ChildStatus::Done)),
            "{issue}"
        );
    }
    assert_eq!(state.changes[&superseded].state, ChangeState::Closed);
    assert!(!state.branches.contains_key(&format!("{}:old-work", n.app)));
    drop(state);
    drop(acts);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn scenario_a_runs_an_epic_from_its_plan_to_done() {
        super::super::coverage::passes("a. plan to done");
    }
}
