//! One child under protocol 3 from its start to its merge (#9558), on both fake
//! forges: the `session` command drives it, its jobs run in this process, and the
//! test plays only what the host and the owner do.
#[cfg(test)]
pub(in crate::implement_epic_commands) mod whole_child_tests {
    use super::super::{
        check,
        child_panel::child_panel_tests::{Child, TEXT, files, made},
        child_review::child_review_tests::{ITEM, REPAIR, Request, repaired},
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, parsed, root, verb},
        whole_run::panel::{ALTERNATE, Call, FakePanel, Mode},
    };
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, Run,
        advancing::{Ports, advance_at},
        binding::{Pace, set_test_pace},
        bindings::{set_test_processes, set_test_var, test_processes},
        carrying::carry_step,
        evidence_gate::TEST_DEMANDS,
        outage::Waiting,
        remainders::place,
        review_first::{
            dispatch::{Effects, NO_JOB},
            review_first_at,
        },
        session_requests::{dir_of, requests_of, save},
    };
    use crate::review_engine_commands::{
        child_rounds::Child as ChildReview,
        child_rounds_tests::review_engine_child_rounds_tests::what_is_left,
        confirming,
        keeping::{REVIEWS, untaken},
    };
    use larch_core::implement_epic::{
        advance::HEADINGS,
        ci::{Check, CheckState, Conclusion},
        forge::ForgeKind,
        requests::How,
        table::{StepState, epic_mark},
    };
    use larch_core::review_engine::{
        conversation::PASSED, remainder::read_remainder, subject::Party,
    };
    use larch_test_support::{CallHook, FakePipeline, git};
    use std::{
        cell::Cell,
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    /// The host and its one step, whose change is in a clone of its owner.
    pub struct Whole {
        pub host: Host,
        pub child: Child,
        /// The owner at work: its id and description.
        pub owner: Cell<(&'static str, &'static str)>,
        /// How many repairs the reviewer's check still refuses.
        pub refuses: Cell<u8>,
        /// Whether the owner gives counts of its own, wrong ones.
        pub counts: Cell<bool>,
        /// What its account says under `## left`.
        noted: Cell<&'static str>,
        /// The `left` line of its hand-backs, if any.
        left: Cell<&'static str>,
        _demands: Demanded,
    }

    /// The demanded checks are read as a landing reads them.
    struct Demanded;

    impl Demanded {
        fn new() -> Self {
            TEST_DEMANDS.set(Some(Arc::new(confirming::demands)));
            Self
        }
    }

    impl Drop for Demanded {
        fn drop(&mut self) {
            TEST_DEMANDS.set(None);
        }
    }

    /// The words after the launcher of the installation, which a job's command begins with.
    fn called(words: &[String]) -> Vec<&str> {
        assert_eq!(words[0], format!("{}/scripts/larch.sh", root()));
        assert!(Path::new(&words[0]).is_file());
        assert_eq!(words[1], "implement-epic");
        words[2..].iter().map(String::as_str).collect()
    }

    /// The start of the reviewers' job, which runs by its own words at once.
    fn reviewers(job: &str, words: &[String]) -> String {
        let words = called(words);
        // A reviewer's call is a process of this one, not of the host's.
        let hosts = test_processes();
        set_test_processes(None);
        let ImplementEpicCommand::ReviewFirst(args) = parsed(&words) else {
            panic!("{words:?}");
        };
        let done = review_first_at(&args, Some(&root()), &NO_JOB);
        let done = done.expect("the reviewers' job");
        set_test_processes(hosts);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        format!("STARTED {job}")
    }

    impl Whole {
        pub fn new(kind: ForgeKind) -> Self {
            let host = Host::new(kind, &[("s1", "")]);
            let child = Child::changed(kind, (host.looped.clone(), host.run.clone()), &[]);
            set_test_pace(Some(Pace::fake(1_000_000)));
            Self {
                host: host.begun(),
                child,
                owner: Cell::new(("id-1", "s1 own")),
                refuses: Cell::new(0),
                counts: Cell::new(true),
                noted: Cell::new("none"),
                left: Cell::new(""),
                _demands: Demanded::new(),
            }
        }

        /// Do what each live job does, and end it.
        pub fn jobs(&self) {
            for (name, words) in self.host.live_jobs() {
                let words = called(&words);
                let done = if words[0] == "advance" {
                    Self::advance(&words)
                } else {
                    verb(&words)
                };
                let done = done.unwrap_or_else(|why| panic!("{name}: {why}"));
                if done
                    .lines
                    .last()
                    .is_some_and(|last| last.starts_with("merged "))
                {
                    let merged = git(&self.child.own, &["rev-parse", "merged"]);
                    let main = format!("{}:main", names(self.child.kind).app);
                    let mut state = self.child.looped.world.forge.state();
                    state.branches.get_mut(&main).expect("main").head = merged;
                }
                println!("{name}: {}\n{}", done.code, done.lines.join("\n"));
                let text = fs::read_to_string(self.host.step_dir("s1").join("handback.md"));
                println!("{}", text.unwrap_or_default());
                self.host.ended(&name, &done);
            }
        }

        /// The `advance` that the job's `words` call.
        pub fn advance(words: &[&str]) -> Result<Outcome, String> {
            let effects = Effects {
                start: &|_, job, words, _| Ok(reviewers(job, words)),
                ..NO_JOB
            };
            let ImplementEpicCommand::Advance(args) = parsed(words) else {
                panic!("{words:?}");
            };
            let root = root();
            let ports = Ports {
                root: Some(&root),
                effects: &effects,
                acting: &|_, _| Ok(Vec::new()),
            };
            advance_at(&args, &ports)
        }

        /// What the owner's request says.
        pub fn turn(&self) -> Vec<String> {
            let asked = verb(&["owner-turn", "--run", &self.host.dir(), "--step", "s1"]);
            let lines = asked.expect("owner-turn").lines;
            println!("{}", lines.join("\n"));
            lines
        }

        /// The owner hands `pr` back with `next`, by the form in its brief.
        pub fn hands_back(&self, pr: &str, next: &str) {
            self.hands_back_in(&self.host.run, pr, next);
        }

        /// [`Self::hands_back`] in `of`, the run that the owner has its request from.
        pub fn hands_back_in(&self, of: &Run, pr: &str, next: &str) {
            let dir = dir_of(of, "s1");
            let mut request = requests_of(&dir).expect("requests").pop().expect("one");
            // It took the owner a while, for which nobody waits here.
            request.given = request.given.map(|given| given - 5);
            save(&dir, &request).expect("request");
            let counts = if self.counts.get() {
                "rounds: 9\nblocking: 9\nother: 9\ncontested: 9\n"
            } else {
                ""
            };
            let text = format!(
                "handback: 3\nrequest: {}\nstep: s1\nverdict: more\nmr: {pr}\nhead: {}\n{counts}next: {next}\n{}end: handback\n",
                request.name(),
                self.child.head(),
                self.left.get()
            );
            let file = dir.join("handback.md");
            fs::write(&file, text).expect("hand-back");
            self.host.after_given("s1", &file);
            let mut account = String::new();
            for heading in HEADINGS {
                let said = if heading == "left" {
                    self.noted.get()
                } else {
                    "none"
                };
                let _ = writeln!(account, "## {heading}\n{said}");
            }
            let own = self.child.own.with_file_name("account.md");
            fs::write(&own, account).expect("account");
            let run = of.dir.display().to_string();
            let own = own.display().to_string();
            verb(&[
                "owner-turn",
                "--run",
                &run,
                "--step",
                "s1",
                "--account",
                &own,
            ])
            .expect("the account");
            let (id, description) = self.owner.get();
            self.host.agent(id, description, Says::Ended);
        }

        /// The commit that the merge of the change makes, which no repository has yet
        /// but its clone.
        fn merged(&self) -> String {
            let own = &self.child.own;
            git(own, &["checkout", "-q", "-B", "merged", "origin/main"]);
            git(own, &["merge", "-q", "--no-ff", "-m", "Merge it", "keep"]);
            let commit = git(own, &["rev-parse", "HEAD"]);
            git(own, &["checkout", "-q", "keep"]);
            commit
        }

        /// CI ends as `end` at the change's head.
        pub fn ci(&self, pr: &str, end: Conclusion) {
            let app = names(self.child.kind).app;
            let polls = vec![vec![check("test", end)]];
            let forge = &self.child.looped.world.forge;
            forge.script_checks(app, &self.child.head(), polls);
            let file = format!("{app}:{}:.gitlab-ci.yml", self.child.head());
            let mut state = forge.state();
            state.merge_commits.insert(pr.to_owned(), self.merged());
            let own = self.child.own.clone();
            state.before.insert(
                "merge".to_owned(),
                CallHook(Box::new(move || {
                    git(&own, &["push", "-q", "origin", "merged:main"]);
                })),
            );
            state.contents.insert(file, b"test: {}".to_vec());
            let pipeline = FakePipeline {
                change: pr.to_owned(),
                project: app.to_owned(),
                sha: Some(self.child.head()),
                git_ref: format!(
                    "refs/merge-requests/{}/head",
                    pr.rsplit('!').next().unwrap_or("")
                ),
                ..FakePipeline::default()
            };
            state.head_pipelines.insert(pr.to_owned(), "77".to_owned());
            state.pipelines.insert("77".to_owned(), pipeline);
        }

        /// The owner starts, opens its PR and hands it over for its first review.
        pub fn opened(&self) -> String {
            let pr = self.begun();
            self.hands_back(&pr, "first review");
            pr
        }

        /// The owner starts, and its PR is there with a review that has begun.
        pub fn begun(&self) -> String {
            assert_eq!(self.host.next(), "start s1.1");
            self.host.started("s1.1", "id-1", "s1 own");
            assert_eq!(self.turn()[0], "request s1.1");
            let list = r#"{"read": ["AGENTS.md"], "checks": []}"#;
            let file = self.host.step_dir("s1").join("demanded.json");
            fs::write(file, list).expect("the list");
            let pr = self.child.open(TEXT);
            made(&self.host.step_dir("s1"), &self.child.own);
            self.child.served();
            self.ci(&pr, Conclusion::Success);
            // The call that its brief shows.
            let brief = self.host.step_dir("s1").join("brief-own.md");
            let brief = fs::read_to_string(brief).expect("the brief");
            let shown = brief
                .split('`')
                .find(|span| span.starts_with("review-first "));
            let own = self.child.own.display().to_string();
            let call = (shown.expect("the call").replace("<run>", &self.host.dir()))
                .replace("<PRs>", &pr)
                .replace("<clone>", &own);
            let words: Vec<&str> = call.split(' ').collect();
            let ImplementEpicCommand::ReviewFirst(args) = parsed(&words) else {
                panic!("{words:?}");
            };
            let effects = Effects {
                start: &|_, job, words, _| Ok(reviewers(job, words)),
                ..NO_JOB
            };
            let begun = review_first_at(&args, Some(&root()), &effects).expect("the review");
            assert_eq!(begun.code, 0, "{:?}", begun.lines);
            pr
        }

        /// The reviewer confirms the list of demanded checks at the change's head.
        pub fn confirms(&self) {
            self.confirms_by("codex");
        }

        fn confirms_by(&self, program: &str) {
            let head = self.child.head();
            let word = format!("heads: {head}\n## lists. holds: AGENTS.md:1 asks for no other");
            self.child.says(program, &word);
        }

        /// Go on with the jobs until the session has another action than to wait.
        pub fn on(&self) -> String {
            for _ in 0..8 {
                let next = self.host.next();
                if !next.starts_with("wait") {
                    return next;
                }
                self.jobs();
            }
            panic!("{:?}", self.host.all_given());
        }

        /// How often an agent was started or woken for the step.
        pub fn turns(&self) -> Vec<String> {
            let of_the_step = |act: &String| {
                ["start s1.", "wake s1."]
                    .iter()
                    .any(|kind| act.starts_with(kind))
            };
            let given = self.host.all_given().into_iter();
            given.filter(of_the_step).collect()
        }

        pub fn state(&self) -> StepState {
            self.host.run.table().expect("table").steps[0].state
        }
    }

    /// The value of `label` among what the owner's request says.
    fn said<'a>(lines: &'a [String], label: &str) -> &'a str {
        let line = lines.iter().find_map(|line| line.strip_prefix(label));
        line.unwrap_or_else(|| panic!("no `{label}` in {lines:?}"))
    }

    impl Whole {
        /// The owner is woken with `action`, and does what the review asks it. Gives what
        /// its request said.
        pub fn owner_answers(&self, action: &str, pr: &str) -> Vec<String> {
            let name = action.split(' ').nth(1).expect("a request");
            let (id, description) = self.owner.get();
            self.host.woken(name, id, description);
            let turn = self.turn();
            self.repairs(&turn, pr);
            self.hands_back(pr, "round 1 check");
            turn
        }

        /// The owner repairs what `turn` asks it, and the reviewer's word on that is
        /// ready.
        fn repairs(&self, turn: &[String], pr: &str) {
            let asks = Request {
                id: said(turn, "review request ").to_owned(),
                evidence: said(turn, "review evidence ").into(),
            };
            let left = self.refuses.get();
            let change = if left > 0 {
                "fn login() { keep_one() }\n"
            } else {
                "fn login() { keep_both() }\n"
            };
            let head = self.child.pushes(pr, change);
            self.ci(pr, Conclusion::Success);
            let answer = repaired(ITEM, &head);
            self.child.answers(&asks.id, &answer).expect("the repair");
            let end = if left > 0 {
                "not done: one is lost"
            } else {
                "done: it is"
            };
            let checked = format!("heads: {head}\n## {ITEM}. {end}\nnew: 0");
            self.child.says("codex", &checked);
            if left > 0 {
                self.refuses.set(left - 1);
            } else {
                self.confirms();
            }
        }

        /// The epic's session breaks off, and the next one goes on.
        pub fn breaks(&mut self, n: u32) {
            self.host.broken_off_quietly(n);
            self.read_on();
        }

        /// Session `n` goes on with what the epic and the files of the last one hold,
        /// which the loop ended as `how` says.
        pub fn followed(&mut self, n: u32, how: &str) {
            let last = n - 1;
            self.host.agent_of(last, &format!("s{last}"), Says::Ended);
            self.host.followed(n, how);
            self.read_on();
        }

        fn read_on(&mut self) {
            self.child.run = self.host.run.clone();
            self.host.read_on();
        }
    }

    impl Whole {
        /// The disputed child has merged after `rounds`, by the calls that one without a
        /// break has, and its record counts the one finding once.
        pub fn lands_once(&self, rounds: u32) {
            assert_eq!(self.host.next(), "judge s1");
            assert_eq!(self.state(), StepState::Merged);
            assert_eq!(
                self.child.machine.panel.reads().len(),
                usize::try_from(rounds).expect("few") + 6
            );
            let state = self.child.looped.world.forge.state();
            let merges = state.calls.iter().filter(|call| call.starts_with("merge "));
            assert_eq!(merges.count(), 1);
            drop(state);
            let table = self.host.run.table().expect("table");
            let row = &table.steps[0];
            assert_eq!((row.rounds, row.blocking, row.other), (rounds, 1, 0));
            let remainder = format!("review-remainder-{rounds}.md");
            assert!(row.note.contains(&format!("review left {remainder}:")));
            // Whoever comes later finds the records by what the hand-back names.
            let dir = self.host.step_dir("s1");
            let text = fs::read_to_string(dir.join("handback.md")).expect("the hand-back");
            let named = |label: &str| {
                let (_, rest) = text.split_once(label).expect(label);
                rest.split([';', '\n']).next().expect("a name")
            };
            assert_eq!(named("; records "), format!("review-1 to review-{rounds}"));
            let there = |round: u32| dir.join(format!("review-{round}")).is_dir();
            assert!((1..=rounds).all(there));
            assert_eq!(named("; left "), remainder);
            // Each answer's calls are in a run that made them, taken by their conversation.
            let first = place(&self.host.run, "s1", 1);
            let child = ChildReview::load(&dir, &first).expect("the records");
            assert_eq!(named("; calls "), "reviews/s1");
            let runs = self.host.run.dir.parent().expect("the loop's runs");
            let runs = fs::read_dir(runs).expect("the runs");
            let runs: Vec<_> = runs
                .map(|run| run.expect("a run").path().join(REVIEWS))
                .collect();
            for claims in child
                .rounds()
                .iter()
                .filter_map(|round| round.claims.as_ref())
            {
                assert_ne!(claims.answered, []);
                for call in &claims.answered {
                    let stands = |root: &PathBuf| {
                        matches!(untaken(root, std::slice::from_ref(call)), Ok(None))
                    };
                    assert!(runs.iter().any(stands), "{call}");
                    // One whose calls are lost is no answer.
                    let lost = untaken(&dir, std::slice::from_ref(call)).expect("read");
                    assert!(lost.is_some(), "{call}");
                }
            }
            // As its PR has it, which is in another project than a GitLab epic.
            let mut last = place(&self.host.run, "s1", u8::try_from(rounds).expect("few"));
            last.subject = epic_mark(&last.subject, names(self.child.kind).app);
            let text = fs::read_to_string(dir.join(&remainder)).expect("the remainder");
            let left = read_remainder(&remainder, Some(&text), &last);
            let mut expected = what_is_left(&child).expect("what is left");
            expected.place.subject = last.subject;
            assert_eq!(left, Ok(Some(expected)));
        }
    }

    /// Where one voice first leaves the finding, and gives way in the first exchange.
    pub fn disputed(child: &Child) {
        disputed_as(child, "moderate");
    }

    /// The same, where the finding is called `grade`.
    fn disputed_as(child: &Child, grade: &str) {
        let says = |program: &str, text: &str| child.says(program, &text.replace("GRADE", grade));
        child.finds();
        says("codex", "B001 | leave | slight | AGENTS.md:1 wants it lost");
        says("claude", "B001 | repair | GRADE | src/auth.rs:1 loses it");
        says(
            "codex",
            "B001 | repair | GRADE | changed: src/auth.rs:1 has room for one | src/auth.rs:1 loses it",
        );
        says(
            "claude",
            "B001 | repair | GRADE | stays | src/auth.rs:1 loses it",
        );
    }

    /// Acceptance 1: a disputed finding reaches the owner in its own conversation,
    /// and a repair that passed its check lands without another word to it.
    #[test]
    fn a_disputed_finding_comes_back_to_its_owner() {
        for kind in KINDS {
            let whole = Whole::new(kind);
            disputed(&whole.child);
            let pr = whole.opened();
            let mut next = whole.on();
            while next.starts_with("wake ") {
                whole.owner_answers(&next, &pr);
                next = whole.on();
            }
            assert_eq!(next, "judge s1");
            whole.lands_once(2);
            // The voices settled it without the owner, which is woken for the repair alone.
            assert_eq!(whole.turns(), ["start s1.1", "wake s1.2"]);
        }
    }

    impl Whole {
        /// A child whose repair the review agreed to while CI ran, which then ended red.
        /// Its owner has repaired that too, and CI runs at its push: the step's note
        /// names already what the round before left. This CI ends as `last`, a red one
        /// at once.
        fn repaired_after_an_agreement(kind: ForgeKind, last: Conclusion) -> Self {
            let whole = Self::new(kind);
            let of = &whole.child;
            of.found();
            let pr = whole.opened();
            let ends = |end, polls: usize| {
                let app = names(kind).app;
                let runs = Check {
                    state: CheckState::Running,
                    ..check("test", Conclusion::Success)
                };
                let mut polls = vec![vec![runs]; polls];
                polls.push(vec![check("test", end)]);
                whole.ci(&pr, end);
                let forge = &of.looped.world.forge;
                forge.script_checks(app, &of.head(), polls);
            };
            let next = whole.on();
            let (id, description) = whole.owner.get();
            whole.host.woken(&next[5..], id, description);
            let turn = whole.turn();
            let head = of.pushes(&pr, "fn login() { keep_both() }\n");
            ends(Conclusion::Failure, 4);
            let request = said(&turn, "review request ");
            of.answers(request, &repaired(ITEM, &head)).expect("taken");
            of.says(
                "codex",
                &format!("heads: {head}\n## {ITEM}. done: it is\nnew: 0"),
            );
            whole.confirms();
            whole.hands_back(&pr, "round 1 check");

            let next = whole.on();
            whole.host.woken(&next[5..], id, description);
            let turn = whole.turn();
            let evidence = fs::read_to_string(said(&turn, "review evidence "));
            let evidence = evidence.expect("the request");
            let job = evidence.lines().find_map(|it| it.strip_prefix("## job "));
            let job = job.and_then(|it| it.split(". ").next()).expect("the job");
            let row = whole.host.run.table().expect("table").steps.remove(0);
            assert!(row.note.contains("review left review-remainder-2.md:"));
            let head = of.pushes(&pr, "fn login() { keep_both(); }\n");
            ends(last, if last == Conclusion::Success { 4 } else { 0 });
            let request = said(&turn, "review request ");
            let answer = repaired(&format!("job {job}"), &head);
            of.answers(request, &answer).expect("taken");
            let done = format!("heads: {head}\n## job {job}. done: it is\nnew: 0");
            of.says("codex", &done);
            whole.confirms();
            whole.hands_back(&pr, "round 2 check");
            whole
        }
    }

    /// Acceptance 1 of #10632: what larch itself writes into the step's note of what a
    /// round left wakes nobody, though the note named an earlier round at the push.
    fn lands_without_another_turn(kind: ForgeKind) {
        let whole = Whole::repaired_after_an_agreement(kind, Conclusion::Success);
        let turns = whole.turns();
        assert_eq!(whole.on(), "judge s1");
        assert_eq!(whole.state(), StepState::Merged);
        assert_eq!(whole.turns(), turns);
    }

    #[test]
    fn an_agreed_repair_lands_without_another_turn_on_github() {
        lands_without_another_turn(ForgeKind::GitHub);
    }

    #[test]
    fn an_agreed_repair_lands_without_another_turn_on_gitlab() {
        lands_without_another_turn(ForgeKind::GitLab);
    }

    /// Acceptance 2 and 3 of #10632: a finding that another step's owner has put into
    /// the note meanwhile reaches the owner before the landing, by its words.
    #[test]
    fn a_finding_in_the_note_reaches_the_owner_first() {
        let whole = Whole::repaired_after_an_agreement(ForgeKind::GitHub, Conclusion::Success);
        let found = "s2's owner found: review left the logout open";
        whole.host.row("s1", |row| {
            row.note = format!("{} ; {found}", row.note);
        });
        let next = whole.on();
        assert!(next.starts_with("wake s1."), "{next}");
        let (id, description) = whole.owner.get();
        whole.host.woken(&next[5..], id, description);
        let due = format!(
            "due more first review: the step's note changed since the owner's push: new: {found}"
        );
        assert!(whole.turn().contains(&due));
        assert_eq!(whole.state(), StepState::Review);
    }

    /// #10640: text that comes into the note while the owner works is told to it with
    /// its next request, once, and none that a request showed is told again.
    #[test]
    fn a_finding_that_comes_in_a_turn_is_told_in_the_next_one() {
        let mut whole = Whole::new(ForgeKind::GitHub);
        whole.refuses.set(1);
        whole.child.found();
        let pr = whole.opened();
        let (id, description) = whole.owner.get();
        let adds = |whole: &Whole, found: &str| {
            whole.host.row("s1", |row| {
                row.note = format!("{} ; {found}", row.note);
            });
        };
        let tells = |turn: &[String], found: &str| turn.iter().any(|line| line.contains(found));

        let (early, late) = ("s2's owner found one", "s3's owner found another");
        let next = whole.on();
        adds(&whole, early);
        whole.host.woken(&next[5..], id, description);
        let turn = whole.turn();
        assert!(turn.contains(&format!("step-note changed: new: {early}")));
        adds(&whole, late);
        whole.repairs(&turn, &pr);
        whole.hands_back(&pr, "round 1 check");
        // What it was shown is kept over the end of a session.
        assert!(whole.host.next().starts_with("wait"));
        whole.breaks(2);

        let next = whole.on();
        whole.host.woken(&next[5..], id, description);
        let turn = whole.turn();
        assert!(tells(&turn, late) && !tells(&turn, early), "{turn:?}");
        assert_eq!(turn, whole.turn(), "asked again in the same turn");
        whole.hands_back(&pr, "round 1 check");
        let next = whole.on();
        whole.host.woken(&next[5..], id, description);
        let turn = whole.turn();
        assert!(!tells(&turn, late) && !tells(&turn, early), "{turn:?}");
    }

    /// Such a finding is told beside a red that came at the same time.
    #[test]
    fn a_finding_in_the_note_is_told_beside_a_red() {
        let whole = Whole::repaired_after_an_agreement(ForgeKind::GitHub, Conclusion::Failure);
        let run = whole.host.run.dir.clone();
        let found = "s2's owner found: the logout is open";
        let adds = move || {
            let run = Run::open(&run).expect("run");
            let mut table = run.table().expect("table");
            let row = &mut table.steps[0];
            if !row.note.contains(found) {
                row.note = format!("{} ; {found}", row.note);
                run.save_table(&table).expect("saved");
            }
        };
        let forge = &whole.child.looped.world.forge;
        let hook = CallHook(Box::new(adds));
        (forge.state().before).insert("post_comment".to_owned(), hook);
        let next = whole.on();
        let (id, description) = whole.owner.get();
        whole.host.woken(&next[5..], id, description);
        let turn = whole.turn();
        assert!(turn.iter().any(|line| line.starts_with("due red at ")));
        let told = |line: &String| line.starts_with("due more ") && line.ends_with(found);
        assert!(turn.iter().any(told));
    }

    /// Acceptance 2: where the session breaks off in a round or in the landing, the
    /// owner finishes the child, and nothing is paid or counted twice.
    #[test]
    fn a_child_that_was_stopped_is_finished_with_the_same_counts() {
        let mut whole = Whole::new(ForgeKind::GitLab);
        disputed(&whole.child);
        let pr = whole.opened();
        let mut session = 1;
        // Before each of its turns and jobs: the repair is asked, it waits for its
        // check, the landing begins, and the next session settles its merge itself.
        for turn in 0..5 {
            if turn > 0 {
                session += 1;
                whole.breaks(session);
            }
            let next = whole.host.next();
            println!("session {session}: {next}");
            if next.starts_with("wake ") {
                whole.owner_answers(&next, &pr);
            } else if next != "judge s1" {
                assert!(next.starts_with("wait"), "{next}");
                whole.jobs();
            }
        }
        whole.lands_once(2);
    }

    /// Acceptance 2 in the third round: the check refuses the first repair, and the
    /// session breaks off before each turn and job from the second repair to the landing.
    #[test]
    fn a_child_that_was_stopped_in_its_third_round_is_finished() {
        let mut whole = Whole::new(ForgeKind::GitHub);
        whole.refuses.set(1);
        disputed_as(&whole.child, "severe");
        let pr = whole.opened();
        let mut session = 1;
        while whole.state() != StepState::Merged {
            // One break in the landing: a session has to read what its job came to.
            if whole.turns().len() > 1 && session < 6 {
                session += 1;
                whole.breaks(session);
            }
            let next = whole.host.next();
            println!("session {session}: {next}");
            if next.starts_with("wake ") {
                whole.owner_answers(&next, &pr);
            } else if next != "judge s1" {
                assert!(next.starts_with("wait"), "{next}");
                whole.jobs();
            }
        }
        assert_eq!(session, 6);
        whole.lands_once(3);
    }

    /// Acceptance 5: what the state has after a hand-back is the records', whether the
    /// owner gave counts or none.
    #[test]
    fn an_owners_own_counts_change_nothing() {
        let rows = [true, false].map(|counts| {
            let whole = Whole::new(ForgeKind::GitHub);
            whole.counts.set(counts);
            disputed(&whole.child);
            let pr = whole.opened();
            let next = whole.on();
            whole.owner_answers(&next, &pr);
            whole.host.next();
            let row = whole.host.run.table().expect("table").steps.remove(0);
            (row.state, row.rounds, row.blocking, row.other)
        });
        assert_eq!(rows, [(StepState::Review, 1, 1, 0); 2]);
    }

    /// Acceptance 2: an owner whose conversation is lost has one successor, which
    /// finishes the child from the records, with the counts of one owner.
    #[test]
    fn a_successor_finishes_what_a_lost_owner_began() {
        let whole = Whole::new(ForgeKind::GitHub);
        whole.refuses.set(1);
        disputed_as(&whole.child, "severe");
        let pr = whole.opened();
        assert_eq!(whole.on(), "wake s1.2");
        whole.owner_answers("wake s1.2", &pr);
        assert_eq!(whole.on(), "wake s1.3");
        let lost = ["--failed", "s1.3", "--why", "no such agent"];
        assert_eq!(whole.host.after(&lost), "confirm host");
        let mut next = whole.host.after(&["--host", "wakes"]);
        assert_eq!(next, "start s1.4");
        whole.owner.set(("id-2", "s1 own 2"));
        while next != "judge s1" {
            whole.owner_answers(&next, &pr);
            next = whole.on();
        }
        whole.lands_once(3);
        assert_eq!(
            whole.turns(),
            ["start s1.1", "wake s1.2", "wake s1.3", "start s1.4"]
        );
    }

    /// Acceptance 1: a clean child lands, and its owner is asked nothing more.
    #[test]
    fn a_clean_child_lands_without_its_owner_being_woken() {
        for kind in KINDS {
            let whole = Whole::new(kind);
            let head = whole.child.head();
            for program in ["codex", "sonnet"] {
                whole.child.finds_nothing(program, &head);
            }
            whole.confirms();
            whole.opened();
            // Whether the issue is done is the session's to say.
            assert_eq!(whole.on(), "judge s1");
            assert_eq!(whole.state(), StepState::Merged);
            assert_eq!(whole.turns(), ["start s1.1"]);
            assert_eq!(whole.host.how("s1"), [Some(How::Result)]);
            assert_eq!(whole.child.machine.panel.reads().len(), 3);
        }
    }

    /// The step lands from `next` on, the session adding each step that it is asked for.
    /// Gives how often it was, and who holds a rest of the issue by the step's records.
    fn landed_with(whole: &Whole, mut next: String) -> (usize, String) {
        let mut added = 0;
        while whole.state() != StepState::Merged {
            let name = next.strip_prefix("judge ").expect("a judgment").to_owned();
            let asked = whole.host.call(&[]);
            let words = said(&asked, "line remainder add ").splitn(4, ' ');
            let [new, issue, step, note] = words.collect::<Vec<_>>()[..] else {
                panic!("{asked:?}");
            };
            let run = whole.host.dir();
            let add = ["add", "--run", &run, "--step", new, "--kind", "issue"];
            let of = ["--issue", issue, "--blocked-by", step, "--note", note];
            verb(&[&add[..], &of].concat()).expect("the step");
            added += 1;
            whole.host.after(&["--done", &name]);
            next = whole.on();
        }
        // Without a rest, whether the issue is done is the session's to say.
        assert_eq!(next, ["judge s1", "start s1-rest.1"][added]);
        let issue = whole.host.run.table().expect("table").steps[0]
            .issue
            .clone();
        let issue = issue.expect("an issue");
        let is_open = || whole.child.looped.world.forge.state().issues[&issue].open;
        if added == 0 {
            let run = whole.host.dir();
            verb(&["step", "--run", &run, "close", "s1"]).expect("closed");
            assert!(!is_open());
            // It stays closed, and nothing is asked for it any more.
            assert_eq!(whole.host.next(), "wait -");
        }
        assert_eq!(is_open(), added > 0);
        let dir = whole.host.step_dir("s1");
        let text = fs::read_to_string(dir.join("handback.md")).expect("the hand-back");
        assert!(text.contains("verdict: agreed\n"), "{text}");
        let left = text.lines().find_map(|line| line.strip_prefix("left: "));
        let holds = fs::read_to_string(dir.join("left.tsv")).unwrap_or_default();
        assert_eq!(left, holds.split_once('\t').map(|(text, _)| text));
        let steps = whole.host.run.table().expect("table").steps;
        assert_eq!(steps.len(), 1 + added);
        (added, holds)
    }

    /// Both forges' step whose account says that a check still runs, and whose hand-back
    /// has the line `left`.
    fn noted_with(left: &'static str) -> [(usize, String); 2] {
        KINDS.map(|kind| {
            let whole = Whole::new(kind);
            whole
                .noted
                .set("- The check of the repair (job first-1-3) runs, not awaited.");
            whole.left.set(left);
            let head = whole.child.head();
            for program in ["codex", "sonnet"] {
                whole.child.finds_nothing(program, &head);
            }
            whole.confirms();
            whole.opened();
            // It runs still at the first look at the head, and has passed at the next.
            let mut runs = check("test", Conclusion::Success);
            (runs.state, runs.completed) = (CheckState::Running, None);
            let polls = vec![vec![runs], vec![check("test", Conclusion::Success)]];
            let app = names(kind).app;
            let forge = &whole.child.looped.world.forge;
            forge.script_checks(app, &head, polls);
            let next = whole.on();
            landed_with(&whole, next)
        })
    }

    /// #10625: a check that its account says still runs is no rest of the issue.
    #[test]
    fn what_an_account_notes_is_no_rest_of_the_issue() {
        assert_eq!(noted_with(""), [(); 2].map(|()| (0, String::new())));
    }

    /// #10625: a rest that its hand-back names gets its step once.
    #[test]
    fn a_rest_that_the_hand_back_names_gets_its_step() {
        let once = [(); 2].map(|()| (1, "the docs\ts1-rest\n".to_owned()));
        assert_eq!(noted_with("left: the docs\n"), once);
    }

    /// A step whose first hand-back names a rest, and whose last has the line `last`.
    /// Each turn between shows the rest. After `last` the session breaks off twice, and
    /// the third one also gets what the first one's files hold.
    fn rest_over_turns(last: &'static str) -> (usize, String) {
        let mut whole = Whole::new(ForgeKind::GitHub);
        whole.refuses.set(1);
        disputed(&whole.child);
        whole.left.set("left: the docs\n");
        let pr = whole.opened();
        let mut next = whole.on();
        let mut turns = 0;
        let mut first = None;
        while next.starts_with("wake ") {
            turns += 1;
            whole.left.set(if turns == 2 { last } else { "" });
            let turn = whole.owner_answers(&next, &pr);
            assert_eq!(said(&turn, "left "), "the docs");
            if turns == 1 {
                first = Some(Run {
                    dir: whole.host.run.dir.clone(),
                });
                whole.breaks(2);
            }
            if turns == 2 {
                // What it says is recorded, and the review goes on.
                assert!(whole.host.next().starts_with("wait"));
                whole.breaks(3);
                let first = first.take().expect("the first session");
                carry_step(&whole.host.run, &first, "s1", false).expect("carried");
            }
            next = whole.on();
        }
        assert_eq!(turns, 2);
        landed_with(&whole, next)
    }

    /// #10625: a rest stands over the turns that say nothing of it.
    #[test]
    fn a_rest_stands_over_turns_that_do_not_name_it() {
        assert_eq!(rest_over_turns(""), (1, "the docs\ts1-rest\n".to_owned()));
    }

    /// #10625: one that its owner takes back gets no step.
    #[test]
    fn a_rest_that_is_taken_back_gets_no_step() {
        assert_eq!(rest_over_turns("left: none\n"), (0, String::new()));
    }

    /// Astra and its stand-in are out for the next `looks`.
    fn away(whole: &Whole, looks: usize) {
        for program in ["codex", "claude"] {
            let fails = vec![Call::Fail; 2 * looks];
            whole.child.machine.panel.script(program, &fails);
        }
    }

    /// How often the operator was told in this session that the review waits.
    fn told(whole: &Whole) -> usize {
        let text = whole.host.run.read_kept("anomalies.md").expect("read");
        let place = "Where: the review of step s1, reviewers out since ";
        let log = whole.host.run.read_kept("steps/s1/log.md").expect("read");
        let told = text.matches(place).count();
        let carried = whole.host.run.read_kept("carried-log-s1.md").expect("read");
        let notes = |log: &str| log.matches(" waits since ").count();
        assert_eq!(notes(&log) - notes(&carried), told, "{log}");
        told
    }

    /// How many review calls each of `who` had but those that hit Codex's limit.
    fn calls_of<const N: usize>(whole: &Whole, who: [&str; N]) -> [usize; N] {
        let reads = whole.child.machine.panel.reads();
        who.map(|one| {
            let own = reads.iter().filter(|it| it.starts_with(&format!("{one} ")));
            own.filter(|it| !it.starts_with("codex limit")).count()
        })
    }

    /// The comments on `pr`, and what the host recorded.
    fn posted(whole: &Whole, pr: &str) -> String {
        let change = whole.host.looped.world.forge.state().changes[pr].clone();
        let comments: Vec<_> = change.comments.iter().map(|it| it.body.as_str()).collect();
        let record = fs::read_to_string(whole.child.step_dir().join("handback.md"));
        format!("{}\n{}", comments.join("\n"), record.expect("the record"))
    }

    /// A child with a disputed finding lands while Codex is at its limit, at least until
    /// the owner's repair, if it `comes_back` then.
    fn lands_at_the_limit(kind: ForgeKind, comes_back: bool) -> Whole {
        let whole = Whole::new(kind);
        set_test_var("CURSOR_API_KEY", "crsr_test_key");
        let panel = &whole.child.machine.panel;
        panel.limit_codex(true);
        disputed(&whole.child);
        let pr = whole.opened();
        let mut next = whole.on();
        while next.starts_with("wake ") {
            panel.limit_codex(!comes_back);
            whole.owner_answers(&next, &pr);
            next = whole.on();
        }
        assert_eq!(next, "judge s1");
        assert_eq!(whole.state(), StepState::Merged);
        assert_eq!(told(&whole), 0);
        let posted = posted(&whole, &pr);
        assert!(posted.contains("reviewers: 1 child-generic-alternate (for child-generic) "));
        assert!(posted.contains(r#""model": "gpt-6.3-astra-medium""#));
        whole
    }

    /// Codex is at its usage limit, and the same model on Cursor has all of its duties:
    /// the search, its voice, the check of the repair and the confirmation. The record
    /// says who stood in, and on which model.
    #[test]
    fn the_alternate_reviews_a_child_while_codex_is_at_its_limit() {
        let whole = lands_at_the_limit(ForgeKind::GitHub, false);
        assert_eq!(calls_of(&whole, ["cursor", "codex", "claude"]), [5, 0, 2]);
    }

    /// Once Codex answers again, it has its duties back.
    #[test]
    fn codex_takes_its_duties_back_from_the_alternate() {
        let whole = lands_at_the_limit(ForgeKind::GitLab, true);
        assert_eq!(calls_of(&whole, ["cursor", "codex", "claude"]), [3, 2, 2]);
    }

    /// The same where Codex isn't installed, and where it has lost the model.
    #[test]
    fn the_alternate_reviews_a_child_without_codex_or_its_model() {
        for is_gone in [true, false] {
            let whole = Whole::new(ForgeKind::GitHub);
            set_test_var("CURSOR_API_KEY", "crsr_test_key");
            let panel = &whole.child.machine.panel;
            panel.limit_codex(false);
            if is_gone {
                panel.remove("codex");
            } else {
                panel.unlist("codex");
            }
            let head = whole.child.head();
            for program in ["codex", "sonnet"] {
                whole.child.finds_nothing(program, &head);
            }
            whole.confirms();
            let pr = whole.opened();
            assert_eq!(whole.on(), "judge s1");
            assert_eq!(whole.state(), StepState::Merged);
            let calls = calls_of(&whole, ["cursor", "codex", "claude"]);
            assert_eq!(calls, [2, 0, 0]);
            let named = "child-generic-alternate (for child-generic)";
            assert!(posted(&whole, &pr).contains(named));
        }
    }

    /// Codex is out, and so is Cursor, for any reason: Opus reviews. The record says why
    /// an alternate that couldn't be called was passed over. Nothing stops for it, and
    /// nobody waits for it.
    fn opus_reviews_where_cursor(why: &str, goes: impl Fn(&FakePanel)) {
        let whole = Whole::new(ForgeKind::GitHub);
        set_test_var("CURSOR_API_KEY", "crsr_test_key");
        let panel = &whole.child.machine.panel;
        panel.limit_codex(true);
        goes(panel);
        let head = whole.child.head();
        for program in ["claude", "sonnet"] {
            whole.child.finds_nothing(program, &head);
        }
        whole.confirms_by("claude");
        let pr = whole.opened();
        assert_eq!(whole.on(), "judge s1");
        assert_eq!(whole.state(), StepState::Merged);
        // What the script of Codex has is for Cursor alone.
        let failed = if why.is_empty() { 4 } else { 0 };
        let calls = calls_of(&whole, ["cursor", "codex", "claude"]);
        assert_eq!(calls, [failed, 0, 2]);
        assert_eq!(told(&whole), 0);
        let posted = posted(&whole, &pr);
        assert!(posted.contains("child-generic-substitute (for child-generic)"));
        assert_eq!(posted.contains(PASSED), !why.is_empty());
        // The reason itself stays on the machine.
        let kept = files(&whole.child.run.dir.join("reviews"));
        let kept: Vec<&str> = (kept.iter().flat_map(|(_, text)| text.lines()))
            .filter(|line| line.contains(PASSED))
            .collect();
        assert_eq!(kept.is_empty(), why.is_empty(), "{kept:?}");
        assert!(kept.iter().all(|it| it.contains(why)), "{kept:?}");
        assert!(why.is_empty() || !posted.contains(why));
    }

    #[test]
    fn opus_reviews_a_child_when_codex_and_cursor_fail() {
        let fails = [Call::Fail, Call::Fail, Call::Fail, Call::Fail];
        opus_reviews_where_cursor("", |panel| panel.script("codex", &fails));
    }

    #[test]
    fn opus_reviews_a_child_when_cursor_has_no_login() {
        opus_reviews_where_cursor("it has no login", |panel| {
            panel.set("cursor", Mode::LoggedOut);
        });
    }

    #[test]
    fn opus_reviews_a_child_when_cursor_lacks_the_model() {
        opus_reviews_where_cursor(ALTERNATE, |panel| panel.unlist("cursor"));
    }

    #[test]
    fn opus_reviews_a_child_when_codex_and_cursor_are_not_installed() {
        opus_reviews_where_cursor("not installed: no cursor on PATH", |panel| {
            panel.remove("codex");
            panel.remove("cursor");
        });
    }

    /// #10608: nobody who may review is there for several looks at the first review and
    /// at the confirmation. The child lands in its round, and its owner hears nothing.
    #[test]
    fn a_child_waits_for_its_reviewers() {
        for kind in KINDS {
            let whole = Whole::new(kind);
            let head = whole.child.head();
            away(&whole, 3);
            for program in ["codex", "sonnet"] {
                whole.child.finds_nothing(program, &head);
            }
            away(&whole, 2);
            whole.confirms();
            whole.opened();
            assert_eq!(whole.on(), "judge s1");
            assert_eq!(whole.state(), StepState::Merged);
            assert_eq!(whole.turns(), ["start s1.1"]);
            assert_eq!(whole.child.machine.panel.reads().len(), 4 * 5 + 3);
            assert_eq!(whole.host.run.table().expect("table").steps[0].rounds, 1);
            // Each of the two outages is told once.
            assert_eq!(told(&whole), 2);
        }
    }

    /// #10608: the same where the reviewers are out at a check of the owner's repair.
    fn check_waits_for_its_reviewers(kind: ForgeKind) {
        let whole = Whole::new(kind);
        disputed(&whole.child);
        let pr = whole.opened();
        let mut next = whole.on();
        while next.starts_with("wake ") {
            if next == "wake s1.2" {
                away(&whole, 3);
            }
            whole.owner_answers(&next, &pr);
            next = whole.on();
        }
        assert_eq!(next, "judge s1");
        assert_eq!(whole.state(), StepState::Merged);
        assert_eq!(whole.turns().len(), 2);
        assert_eq!(whole.child.machine.panel.reads().len(), 2 + 4 + 2 + 12);
        assert_eq!(told(&whole), 1);
    }

    #[test]
    fn a_check_of_repairs_waits_for_its_reviewers_on_github() {
        check_waits_for_its_reviewers(ForgeKind::GitHub);
    }

    #[test]
    fn a_check_of_repairs_waits_for_its_reviewers_on_gitlab() {
        check_waits_for_its_reviewers(ForgeKind::GitLab);
    }

    /// Astra and its stand-in answer `times` each in no form that can be read.
    fn mumble(whole: &Whole, times: usize) {
        for program in ["codex", "claude"] {
            let says = vec![Call::Says("perhaps"); times];
            whole.child.machine.panel.script(program, &says);
        }
    }

    /// The step's review ends, since nobody can go on with it: the step pauses, and nobody
    /// is asked meanwhile.
    fn pauses(whole: &Whole) {
        for _ in 0..8 {
            let next = whole.host.next();
            assert!(next.starts_with("wait"), "{next}");
            if !whole.host.run.waiting().expect("rows").is_empty() {
                break;
            }
            whole.jobs();
        }
        let rows = whole.host.run.waiting().expect("rows");
        assert_eq!(
            (rows.len(), &rows[0].holds[..]),
            (1, &["s1".to_owned()][..])
        );
        for said in [
            "the review of step s1 can't go on",
            " by child-generic and child-generic-substitute (refused: ",
            "in reviews/s1/child-generic/",
        ] {
            assert!(rows[0].why.contains(said), "{}", rows[0].why);
        }
        let reads = whole.child.machine.panel.reads().len();
        assert!(whole.host.next().starts_with("wait"));
        assert_eq!(whole.child.machine.panel.reads().len(), reads);
    }

    /// The pause is over.
    fn goes_on(whole: &Whole) {
        let mut rows = whole.host.run.waiting().expect("rows");
        "2026-01-01T00:00:00Z".clone_into(&mut rows[0].since);
        whole.host.run.save_waiting(&rows).expect("later");
        // The owner is woken, and the review goes on.
        let wake = whole.host.next();
        let (id, description) = whole.owner.get();
        let name = wake.strip_prefix("wake ").expect("a wake");
        whole.host.woken(name, id, description);
        let pr = said(&whole.turn(), "pr ").to_owned();
        whole.hands_back(pr.split(' ').next().expect("a PR"), "first review");
    }

    /// #10657: each answer of those who may review is refused. They are asked twice as
    /// often as for one fault and then no more before a pause is over. That gives new
    /// attempts, and the child lands.
    fn refused_searches(kind: ForgeKind) {
        let whole = Whole::new(kind);
        let head = whole.child.head();
        mumble(&whole, 4);
        whole.child.finds_nothing("sonnet", &head);
        whole.opened();
        pauses(&whole);
        assert_eq!(whole.child.machine.panel.reads().len(), 8 + 1);
        whole.child.finds_nothing("codex", &head);
        // So does a confirmation.
        mumble(&whole, 4);
        goes_on(&whole);
        pauses(&whole);
        assert_eq!(whole.child.machine.panel.reads().len(), 9 + 1 + 8);
        whole.confirms();
        goes_on(&whole);
        assert_eq!(whole.on(), "judge s1");
        assert_eq!(whole.state(), StepState::Merged);
        assert_eq!(whole.turns(), ["start s1.1", "wake s1.2", "wake s1.3"]);
        assert_eq!(told(&whole), 0);
    }

    #[test]
    fn refused_searches_end_in_a_pause_on_github() {
        refused_searches(ForgeKind::GitHub);
    }

    #[test]
    fn refused_searches_end_in_a_pause_on_gitlab() {
        refused_searches(ForgeKind::GitLab);
    }

    /// #10657: the same at the verdicts, where each voice has a stand-in, and at the
    /// check of the owner's repair. The owner's answer gives nobody new attempts.
    fn refused_verdicts_and_checks(kind: ForgeKind) {
        let whole = Whole::new(kind);
        let reads = || whole.child.machine.panel.reads().len();
        whole.child.finds();
        // Opus answers for itself and for Astra.
        for (program, times) in [("codex", 4), ("claude", 8), ("sonnet", 4)] {
            let says = vec![Call::Says("perhaps"); times];
            whole.child.machine.panel.script(program, &says);
        }
        let pr = whole.opened();
        pauses(&whole);
        assert_eq!(reads(), 2 + 16);
        whole.child.both_say(REPAIR);
        goes_on(&whole);
        let next = whole.on();
        assert_eq!(reads(), 2 + 16 + 2);
        assert!(next.starts_with("wake "), "{next}");
        mumble(&whole, 4);
        whole.owner_answers(&next, &pr);
        pauses(&whole);
        assert_eq!(reads(), 2 + 16 + 2 + 8);
        goes_on(&whole);
        assert_eq!(whole.on(), "judge s1");
        assert_eq!(whole.state(), StepState::Merged);
        assert_eq!(told(&whole), 0);
    }

    #[test]
    fn refused_verdicts_and_checks_end_in_a_pause_on_github() {
        refused_verdicts_and_checks(ForgeKind::GitHub);
    }

    #[test]
    fn refused_verdicts_and_checks_end_in_a_pause_on_gitlab() {
        refused_verdicts_and_checks(ForgeKind::GitLab);
    }

    /// #10608: a job that stopped between the two notices leaves the missing one alone to
    /// the next.
    #[test]
    fn each_notice_of_an_outage_is_given_once() {
        let whole = Whole::new(ForgeKind::GitHub);
        let run = &whole.host.run;
        let waiting = Waiting {
            run,
            key: "s1",
            what: "the review of step s1",
            pace: &Pace::fake(1_000_000),
            conversations: &|| Ok(Vec::new()),
            holds: &|_| true,
            stirs: &|| Ok(false),
        };
        let tell = || {
            let who = [Party::new("child-generic").expect("a party")];
            (waiting.tell(&who, "2026-12-31T10:00:00Z")).expect("told");
            assert_eq!(told(&whole), 1);
        };
        tell();
        tell();
        for file in ["anomalies.md", "steps/s1/log.md"] {
            fs::remove_file(run.path(file)).expect("removed");
            tell();
        }
    }

    /// #10608: the session winds down in the outage, and the next one goes on. Sonnet,
    /// which has answered, isn't asked again.
    #[test]
    fn the_next_session_goes_on_with_a_childs_outage() {
        let mut whole = Whole::new(ForgeKind::GitLab);
        let head = whole.child.head();
        let draining = whole.host.run.path("draining");
        set_test_pace(Some(Pace::fake_then(1_000_000, move |_| {
            fs::write(&draining, "").expect("draining");
        })));
        away(&whole, 2);
        for program in ["codex", "sonnet"] {
            whole.child.finds_nothing(program, &head);
        }
        whole.confirms();
        whole.opened();
        assert_eq!(whole.child.machine.panel.reads().len(), 4 + 1);
        whole.breaks(2);
        set_test_pace(Some(Pace::fake(1_000_900)));
        assert_eq!(whole.on(), "judge s1");
        assert_eq!(whole.state(), StepState::Merged);
        assert_eq!(whole.child.machine.panel.reads().len(), 8 + 3);
        assert_eq!(whole.turns(), ["start s1.1"]);
        assert_eq!(told(&whole), 1);
        let log = whole.host.run.read_kept("steps/s1/log.md").expect("read");
        assert_eq!(
            log.matches(" waits since ").count(),
            2,
            "one a session: {log}"
        );
    }
}
