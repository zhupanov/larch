//! A child's review from its search to its agreement by one command (#9738), its
//! owner and its reviewers scripted.
#[cfg(test)]
pub mod child_review_tests {
    use super::super::{
        block_on, check,
        child_panel::child_panel_tests::{Child, TEXT, commit, has, write},
        evidence_gate::evidence_gate_tests::{check_fails, lint_fails, outlasts},
        names,
        session_command::session_command_tests::{KINDS, verb},
        whole_run::panel::{Call, marked},
    };
    use crate::implement_epic_commands::{
        Outcome, ReviewFirstArgs, Run, Verb,
        advancing::beside::asks as asks_of,
        binding::Pace,
        bindings::set_test_var,
        epic_snapshot::left_by,
        evidence_gate::TEST_DEMANDS,
        finding::judged::of_epic,
        looping::record_answer,
        readers::{Readers, reads_review},
        red_round,
        review_cli::sorting::UNCERTAIN_EXIT,
        review_first::child_inputs::Stays,
        review_first::{
            child_inputs::{self, AGAIN},
            dispatch::NO_JOB,
            older_waiting,
        },
        round_files, round_inputs,
    };
    use crate::review_engine_commands::{
        child_rounds::folder,
        confirming::told_in_private,
        settling::{SETTLEMENT, SORTED},
    };
    use larch_core::{
        implement_epic::{
            blocks::DurableState,
            ci::{Check, CheckState, Conclusion},
            deciding,
            epic_snapshot::is_kept_private,
            forge::{ChangeState, FailureKind, ForgeKind, RunForge},
            grand_review::Reference,
            landed::{How, Landed, Landing, Paths, Sure},
            landing::FileChange,
            repair_children::{marker, noted},
            table::{StateTable, StepState, epic_mark, run_slug},
            withheld_words::{Marks, published},
        },
        review_engine::{
            claims::{Inventory, Sorting},
            confirmed::{Demands, LeftToCi},
            left::Cause,
            record::{self, RecordRef, take},
            settled::Settlement,
            verdict::Side,
        },
    };
    use larch_test_support::{FakePipeline, git};
    use std::{
        collections::BTreeMap,
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::{Path, PathBuf},
        sync::{Arc, Mutex, atomic::Ordering},
    };

    pub const FINDING: &str = "### 1. The login is dropped\nat: src/auth.rs:1\nSituation: a second login\nExpected: it is kept\nActual: keep() drops it\nRules: none\nAssumption: none\nRepair: keep both\nread: src/auth.rs\nfindings: 1";
    /// What a voice says of the one claim that is to be repaired.
    pub const REPAIR: &str = "B001 | repair | moderate | src/auth.rs:1 loses it";
    const OLDER: &str = "B001 | file | moderate | src/auth.rs:1 lost it before too";

    /// A request as the command printed it.
    pub struct Request {
        pub id: String,
        pub evidence: PathBuf,
    }

    pub fn request(outcome: &Outcome) -> Request {
        let of = |label: &str| {
            let line = outcome.lines.iter().find_map(|it| it.strip_prefix(label));
            line.unwrap_or_else(|| panic!("no {label}in {:?}", outcome.lines))
                .to_owned()
        };
        assert!(of("accepts ").contains(&format!("--request {}", of("request "))));
        Request {
            id: of("request "),
            evidence: PathBuf::from(of("evidence ")),
        }
    }

    /// The name of the item that the one finding becomes.
    pub const ITEM: &str = "R1-B001";

    pub fn repaired(cause: &str, commit: &str) -> String {
        format!(
            "## {cause}. fixed in {commit}\nchange: keep() keeps both\nfailed: run two logins: one was gone\ncase 1: test keeps_both: both are there\nnearby: code src/auth.rs:1: nothing else keeps\nrecovery: none: nothing is written\nelsewhere: the other callers: none\n"
        )
    }

    pub fn agreed(outcome: &Outcome, round: u8) {
        assert_eq!(
            (outcome.code, outcome.lines.last()),
            (0, Some(&format!("agreed round {round}"))),
            "{:?}",
            outcome.lines
        );
    }

    /// A child of two PRs whose review was begun, and the head of its second.
    pub fn second() -> (Child, [String; 2], String) {
        let mut child = Child::new();
        let pr = child.open(TEXT);
        child.served();
        let at = child.own.parent().expect("a folder").to_path_buf();
        let served = at.join("served.git").display().to_string();
        git(&at, &["clone", "-q", &served, "more"]);
        let more = at.join("more");
        git(&more, &["checkout", "-q", "-b", "more"]);
        write(&more, "src/more.rs", "fn more() {}\n");
        commit(&more, "One more");
        for to in ["more", "more:refs/pull/11/head"] {
            git(&more, &["push", "-q", "origin", to]);
        }
        let other = "a/app#11".to_owned();
        let there = git(&more, &["rev-parse", "HEAD"]);
        (child.looped.world.forge).add_change(&other, "more", &there);
        child.stands(&more, &other);
        child.made(&child.own);
        child.made(&more);
        child.others.push(more);
        let args = ReviewFirstArgs {
            prs: vec![pr.clone(), other.clone()],
            ..child.args()
        };
        let first = child.first_by(&args, &[]).expect("begun");
        assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
        (child, [pr, other], there)
    }

    /// The CI of `head` ended with `job` failed.
    fn red(child: &Child, round: u32, head: &str, job: &str) {
        red_of(child, "a/app#10", round, head, job);
    }

    fn red_of(child: &Child, pr: &str, round: u32, head: &str, job: &str) {
        let jobs = job.split(", ").map(|job| {
            serde_json::json!({
                "id": "1", "name": job, "url": "", "faults": [], "unread": [],
                "read": true, "stopped": false, "before": null,
                "steps": {"failed": [], "unrun": []},
            })
        });
        let record = serde_json::json!({
            "version": 1, "round": round, "subject": pr, "head": head,
            "url": "", "first_read": 0, "end": "all", "repeats": [], "running": [],
            "unchecked": [], "repair": null,
            "jobs": jobs.collect::<Vec<_>>(),
        });
        let file = child.step_dir().join(format!("red-{round}.json"));
        fs::write(file, record.to_string()).expect("red round");
    }

    /// The red round 1 of the PR `pr` at `head`: the jobs unit and docs share one fault,
    /// docs has another, and the jobs `running` have yet to end.
    fn two_groups(child: &Child, pr: &str, head: &str, running: &[&str]) {
        let job = |name: &str, faults: &[&str]| {
            let fault = |message: &&str| {
                serde_json::json!({
                    "kind": "test", "step": "", "name": message, "place": "",
                    "message": message, "before": null,
                })
            };
            serde_json::json!({
                "id": name, "name": name, "url": "", "unread": [], "read": true,
                "faults": faults.iter().map(fault).collect::<Vec<_>>(),
                "stopped": false, "before": null, "steps": {"failed": [], "unrun": []},
            })
        };
        let late = |name: &&str| {
            serde_json::json!({
                "name": name, "url": "", "why": "still running", "failed": false,
                "unread": false,
            })
        };
        let record = serde_json::json!({
            "version": 1, "round": 1, "subject": pr, "head": head, "url": "",
            "first_read": 0, "end": if running.is_empty() { "all" } else { "open" },
            "repeats": [], "unchecked": [], "repair": null,
            "running": running.iter().map(late).collect::<Vec<_>>(),
            "jobs": [job("unit", &["both"]), job("docs", &["both", "own"])],
        });
        let file = child.step_dir().join("red-1.json");
        fs::write(file, record.to_string()).expect("red round");
    }

    impl Child {
        /// A child whose PR is open and pushed, and whose review was begun.
        pub fn begun() -> (Self, String) {
            Self::begun_on(ForgeKind::GitHub)
        }

        pub fn begun_on(kind: ForgeKind) -> (Self, String) {
            Self::on(kind).opened(TEXT)
        }

        pub fn opened(self, text: &str) -> (Self, String) {
            let child = self;
            let pr = child.open(text);
            child.served();
            child.listed(&pr);
            let first = child.first();
            assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
            (child, pr)
        }

        pub fn answers(&self, id: &str, answer: &str) -> Verb {
            let file = self.own.with_file_name("answer.md");
            fs::write(&file, answer).expect("the answer");
            let args = ReviewFirstArgs {
                request: Some(id.to_owned()),
                answer: Some(file),
                ..self.args()
            };
            self.first_by(&args, &[])
        }

        /// Anyone may read its project from now on.
        fn public(&self) {
            let mut state = self.looped.world.forge.state();
            let app = names(self.kind).app;
            (state.settings.get_mut(app).expect("project")).public_files = true;
        }

        pub fn says(&self, program: &str, body: &str) {
            self.machine.panel.script(program, &[Call::Says(body)]);
        }

        /// Both voices say `body` of the claims.
        pub fn both_say(&self, body: &str) {
            for program in ["codex", "claude"] {
                self.says(program, body);
            }
        }

        /// One finding.
        pub fn finds(&self) {
            let head = self.head();
            self.says("codex", &format!("heads: {head}\n{FINDING}"));
            self.finds_nothing("sonnet", &head);
        }

        /// One finding, which both voices hold to be repaired.
        pub fn found(&self) {
            self.finds();
            self.both_say(REPAIR);
        }

        /// Go to the request for the repair of the one finding.
        fn asked(&self) -> Request {
            self.asked_as("moderate")
        }

        /// The same, the finding being called `grade`.
        pub fn asked_as(&self, grade: &str) -> Request {
            self.finds();
            self.both_say(&REPAIR.replace("moderate", grade));
            let job = self.job();
            assert_eq!(job.code, 0, "{:?}", job.lines);
            let reads = self.machine.panel.reads();
            assert_eq!(reads.len(), 4);
            for read in reads {
                let stage = PathBuf::from(read.rsplit(' ').next().expect("a stage"));
                let brief = fs::read_to_string(stage.join("brief.md")).expect("a brief");
                for told in ["step s1 of epic ", "the acceptance criteria of the issue"] {
                    assert!(brief.contains(told), "{told}: {brief}");
                }
            }
            request(&self.first())
        }

        /// The reviewer finds `item` done at `head`, in one call.
        pub fn checked(&self, head: &str, item: &str) {
            let asked = self.machine.panel.reads().len();
            self.says(
                "codex",
                &format!("heads: {head}\n## {item}. done: it is\nnew: 0"),
            );
            let job = self.job();
            assert_eq!(job.code, 0, "{:?}", job.lines);
            assert_eq!(self.machine.panel.reads().len(), asked + 1);
        }
    }

    /// Acceptance 1 and 2: a clean review agrees with one job, and wakes nobody.
    #[test]
    fn a_clean_review_wakes_no_owner() {
        let (child, _) = Child::begun();
        let head = child.head();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let after = child.first();
        agreed(&after, 1);
        assert!(!has(&after, "request "), "{:?}", after.lines);
        assert_eq!(child.machine.panel.reads().len(), 2);
        assert_eq!(child.jobs.borrow().len(), 1);
        let settled = || {
            let log = fs::read_to_string(child.step_dir().join("log.md")).expect("the log");
            log.matches("settled 0 claims").count()
        };
        assert_eq!(settled(), 1, "a round without a claim is a round too");
    }

    /// Acceptance 1, 3 and 4: a disputed finding is settled, repaired and checked by
    /// one command after another, whoever calls again, and no answer is paid twice.
    #[test]
    fn a_disputed_review_ends_in_agreement() {
        let (mut child, pr) = Child::begun();
        let mut table = child.run.table().expect("table");
        "Keep the old form too.".clone_into(&mut table.get_mut("s1").expect("a step").note);
        child.run.save_table(&table).expect("table");
        child.finds();
        child.says("codex", "B001 | leave | slight | AGENTS.md:1 wants it lost");
        child.says("claude", REPAIR);
        child.says("codex", "B001 | repair | moderate | changed: src/auth.rs:1 has room for one | src/auth.rs:1 loses it");
        child.says(
            "claude",
            "B001 | repair | moderate | stays | src/auth.rs:1 loses it",
        );
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        assert_eq!(child.machine.panel.reads().len(), 6);
        // The first call of the next session has the settlement already.
        child.next_session();
        let repair = request(&child.first());

        // The repair is asked for once, by the settled condition.
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains("src/auth.rs:1 loses it"), "{text}");
        child.next_session();
        let early = child.answers(&repair.id, &repaired(ITEM, &child.head()));
        assert!(early.is_err_and(|why| why.contains("no commit since the reviewed head")));
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let answer = repaired(ITEM, &head);
        let wrong = child.answers(&repair.id, &answer.replace("nearby: ", "near: "));
        assert!(wrong.is_err_and(|why| why.contains("no evidence for `nearby`")));
        let taken = child.answers(&repair.id, &answer).expect("taken");
        assert!(has(&taken, "STARTED first-1-"), "{:?}", taken.lines);
        assert!(child.answers(&repair.id, &answer).is_ok());
        let other = child.answers(&repair.id, &answer.replace("one was gone", "none"));
        assert!(other.is_err_and(|why| why.contains("otherwise")));

        child.checked(&head, ITEM);
        let reads = child.machine.panel.reads();
        let stage = reads.last().and_then(|read| read.rsplit(' ').next());
        let note = PathBuf::from(stage.expect("a stage")).join("note.md");
        let note = fs::read_to_string(note).expect("the note");
        assert!(note.contains("Keep the old form too."), "{note}");
        agreed(&child.first(), 2);
    }

    /// Acceptance 7 of #10751: the owner contests an item once, and with a fact that the
    /// voices didn't have. They test it in one exchange, and what they then hold is left
    /// or repaired.
    #[test]
    fn an_owner_contests_an_item_once() {
        const GIVES_WAY: &str =
            "B001 | leave | slight | changed: AGENTS.md:1 | AGENTS.md:1 wants it lost";
        const STAYS: &str = "B001 | repair | moderate | stays | AGENTS.md:1 isn't about this";
        for (words, is_left) in [
            ([GIVES_WAY, GIVES_WAY], true),
            ([GIVES_WAY, STAYS], true),
            ([STAYS, STAYS], false),
        ] {
            let (child, pr) = Child::begun();
            let asks = child.asked();
            let text = fs::read_to_string(&asks.evidence).expect("the request");
            assert!(text.contains("contested: <"), "{text}");
            let contest = |fact: &str| {
                let told = child.answers(&asks.id, &format!("## {ITEM}. contested: {fact}\n"));
                told.map(|it| it.lines)
            };
            for (fact, why) in [
                ("I hold it to be right", "names no file and line"),
                ("src/none.rs:1 keeps it", "names no file and line"),
                ("src/auth.rs:1 loses it", "had this fact"),
            ] {
                let refused = contest(fact).expect_err(fact);
                assert!(refused.contains(why), "{fact}: {refused}");
            }
            let asked = child.machine.panel.reads().len();
            let fact = "AGENTS.md:1 wants the second one lost";
            let taken = contest(fact).expect("taken");
            assert!(
                taken.iter().any(|it| it.starts_with("STARTED first-1-")),
                "{taken:?}"
            );
            let twice = contest("AGENTS.md:1 says something else");
            assert!(twice.expect_err("twice").contains("once"));
            for (program, says) in ["codex", "claude"].into_iter().zip(words) {
                child.says(program, says);
            }
            assert_eq!(child.job().code, 0);
            let reads = child.machine.panel.reads();
            assert_eq!(reads.len(), asked + 2);
            for read in &reads[asked..] {
                let stage = Path::new(read.rsplit(' ').next().expect("a stage"));
                let brief = fs::read_to_string(stage.join("brief.md")).expect("the brief");
                assert!(brief.contains(fact), "{brief}");
            }
            let log = fs::read_to_string(child.step_dir().join("log.md")).expect("the log");
            assert!(
                log.contains("settled 1 claim (1 defect): 1 same verdict, 0 discussed"),
                "{log}"
            );
            assert!(log.contains(", 1 contested"), "{log}");
            let after = child.first();
            if is_left {
                agreed(&after, 1);
                continue;
            }
            let repair = request(&after);
            let again = child.answers(&repair.id, &format!("## {ITEM}. contested: {fact} too\n"));
            assert!(again.expect_err("twice").contains("once"));
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            child
                .answers(&repair.id, &repaired(ITEM, &head))
                .expect("taken");
            child.checked(&head, ITEM);
            agreed(&child.first(), 2);
        }
    }

    /// B494 and B495 of the final review: a well-formed record that settles otherwise than
    /// the voices did reaches no agreement, and so no landing.
    #[test]
    fn an_altered_settlement_reaches_no_agreement() {
        let (child, _) = Child::begun();
        child.asked();
        let dir = child.step_dir().join("review-1");
        let files = [SORTED, SETTLEMENT].map(|name| dir.join(name));
        let [sorted, settled] = files
            .each_ref()
            .map(|it| fs::read_to_string(it).expect("kept"));
        let claims: Inventory = take("the claims", &sorted).expect("claims");
        let settlement: Settlement = take("the settlement", &settled).expect("settled");
        let empty = |of: &Inventory| Settlement {
            claims: RecordRef::of(of, &record::write(of).expect("claims")),
            items: Vec::new(),
            ..settlement.clone()
        };
        let mut left = claims.clone();
        let Sorting::Ended { groups, .. } = &mut left.sorting else {
            panic!("not settled");
        };
        groups[0].outcome.side = Side::Leave;
        for claims in [claims, left] {
            fs::write(&files[0], record::write(&claims).expect("claims")).expect("altered");
            fs::write(&files[1], record::write(&empty(&claims)).expect("settled"))
                .expect("altered");
            let why = child
                .first_by(&child.args(), &[])
                .expect_err("no agreement");
            assert!(
                why.contains("isn't what the reviewers' answers give"),
                "{why}"
            );
        }
        fs::write(&files[0], sorted).expect("as it was");
        fs::write(&files[1], settled).expect("as it was");
        request(&child.first());
    }

    const INVARIANTS: &str = "ARCHITECTURAL_INVARIANTS.md";
    const GUIDELINES: &str = "ARCHITECTURAL_GUIDELINES.md";
    const RULES: [(&str, &str); 2] = [
        (
            INVARIANTS,
            "# Invariants\n\n### I-1: login() calls keep_both()\n",
        ),
        (
            GUIDELINES,
            "# Guidelines\n\n### G-1: Say why a login is kept\n- Deviate when: there is one login.\n",
        ),
    ];

    /// A reviewer's whole answer, whose lines are `body`.
    fn answer_of(body: &str) -> String {
        format!("<<<IMPLEMENT-EPIC-ANSWER\n{body}\nIMPLEMENT-EPIC-ANSWER>>>")
    }

    /// Whether `text` names the exception of G-1, which holds in every change here.
    fn is_excused(text: &str) -> bool {
        text.contains("Departs from G-1: there is one login.")
    }

    /// What a voice that goes by its brief in `stage` says of the one claim, that the
    /// change breaks line 3 of the rule file `name` and does no other harm.
    fn by_its_brief(stage: &Path, name: &str) -> String {
        let read = |name: &str| fs::read_to_string(stage.join(name));
        let brief = read("brief.md").expect("the brief");
        let is_told = brief.contains("the repository's architecture rules")
            && brief.contains(&format!("\n- `rules/{name}`\n"));
        answer_of(&if !is_told
            || !read(&format!("rules/{name}")).is_ok_and(|text| text.contains("-1: "))
        {
            "B001 | leave | slight | src/auth.rs:1 breaks only a rule".to_owned()
        } else if name == GUIDELINES && is_excused(&read("pr-1.md").expect("the PR")) {
            format!("B001 | leave | slight | rules/{name}:4 has the exception, and the PR names it")
        } else {
            format!("B001 | repair | moderate | src/auth.rs:1 does what {name}:3 is to prevent")
        })
    }

    /// The first round of a child whose PR has the `text`, in which one finding rests on
    /// the rule file `name` alone.
    fn breaks(
        (kind, rules): (ForgeKind, &[(&str, &str)]),
        name: &'static str,
        text: &str,
    ) -> (Child, String) {
        let (child, pr) = Child::under(kind, rules).opened(text);
        let head = child.head();
        let finding = FINDING.replace("Rules: none", &format!("Rules: {name}:3"));
        child.says("codex", &format!("heads: {head}\n{finding}"));
        child.finds_nothing("sonnet", &head);
        (child.machine.panel).answer_by(move |program, stage| {
            (program != "sonnet").then(|| by_its_brief(stage, name))
        });
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        (child, pr)
    }

    /// Acceptance 1 of #10626: a change that breaks an invariant and does no other harm
    /// is kept, repaired and checked.
    #[test]
    fn a_broken_invariant_is_repaired() {
        for kind in KINDS {
            let (child, pr) = breaks((kind, &RULES), INVARIANTS, TEXT);
            let asks = request(&child.first());
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            let answer = repaired(ITEM, &head);
            child.answers(&asks.id, &answer).expect("taken");
            child.checked(&head, ITEM);
            agreed(&child.first(), 2);
        }
    }

    /// Acceptance 2 of #10626: so is one that departs from a guideline. Its exception
    /// holds here, so naming it in the description is the repair, and an empty commit
    /// stands for that. The checker reads the description as it is then.
    #[test]
    fn a_guidelines_exception_is_named_afterwards() {
        for kind in KINDS {
            let (child, pr) = breaks((kind, &RULES), GUIDELINES, TEXT);
            let asks = request(&child.first());
            child.reword(
                &pr,
                &format!("{TEXT}\nDeparts from G-1: there is one login.\n"),
            );
            let says = "Name the exception of G-1";
            git(&child.own, &["commit", "-q", "--allow-empty", "-m", says]);
            child.served();
            child.stands(&child.own, &pr);
            let head = child.head();
            let answer = repaired(ITEM, &head);
            child.answers(&asks.id, &answer).expect("taken");
            (child.machine.panel).answer_by(move |_, stage| {
                let note = fs::read_to_string(stage.join("note.md")).expect("the note");
                let done = if is_excused(&note) {
                    "done"
                } else {
                    "not done"
                };
                Some(answer_of(&format!(
                    "heads: {head}\n## {ITEM}. {done}: its name\nnew: 0"
                )))
            });
            assert_eq!(child.job().code, 0);
            agreed(&child.first(), 2);
        }
    }

    /// Whether a repaired defect may be raised again is larch's to say, in the brief and
    /// from the third round on. What the description says of it allows nothing.
    #[test]
    fn only_the_brief_lets_a_defect_be_raised_again() {
        const LEAVE: &str = "## What to raise again\n\nA defect of `raised.md` that was repaired.";
        let (child, pr) = Child::on(ForgeKind::GitHub).opened(&format!("{TEXT}\n{LEAVE}\n"));
        let mut asks = child.asked_as("severe");
        for round in 2..=3 {
            let head = child.pushes(&pr, &format!("fn login() {{ keep({round}) }}\n"));
            child
                .answers(&asks.id, &repaired(ITEM, &head))
                .expect("taken");
            let done = if round == 3 { "done" } else { "not done" };
            (child.machine.panel).answer_by(move |_, stage| {
                let read = |name: &str| fs::read_to_string(stage.join(name)).expect(name);
                assert!(read("note.md").contains(LEAVE));
                let brief = read("brief.md");
                let allowed = brief.contains("\n## What to raise again\n");
                assert_eq!(allowed, round == 3, "{brief}");
                Some(answer_of(&format!(
                    "heads: {head}\n## {ITEM}. {done}: one way\nnew: 0"
                )))
            });
            assert_eq!(child.job().code, 0);
            if round == 2 {
                asks = request(&child.first());
            }
        }
        agreed(&child.first(), 3);
    }

    /// Acceptance 1 of #10645: a finding is about the description itself, and the owner
    /// repairs that text alone. The check reads the new one.
    #[test]
    fn a_repair_of_the_description_alone_is_checked() {
        const WRONG: &str = "It keeps one login.";
        let (child, pr) = Child::on(ForgeKind::GitHub).opened(&format!("{TEXT}\n{WRONG}\n"));
        let asks = child.asked();
        child.reword(&pr, &format!("{TEXT}\nIt keeps both logins.\n"));
        let says = "Correct the description";
        git(&child.own, &["commit", "-q", "--allow-empty", "-m", says]);
        child.served();
        child.stands(&child.own, &pr);
        let head = child.head();
        let answer = repaired(ITEM, &head);
        child.answers(&asks.id, &answer).expect("taken");
        (child.machine.panel).answer_by(move |_, stage| {
            let note = fs::read_to_string(stage.join("note.md")).expect("the note");
            let is_right = note.contains("It keeps both logins.") && !note.contains(WRONG);
            let done = if is_right { "done" } else { "not done" };
            Some(answer_of(&format!(
                "heads: {head}\n## {ITEM}. {done}: the text\nnew: 0"
            )))
        });
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 2);
    }

    /// Acceptance 2 and 4 of #10626: only the exception by its name saves a departure.
    /// Without the files a finding that names one is judged as any other.
    #[test]
    fn a_departure_from_a_guideline_needs_its_exception() {
        let with = |line: &str| format!("{TEXT}\n{line}\n");
        let excused = with("Departs from G-1: there is one login.");
        for (kind, rules, text, is_kept) in [
            (ForgeKind::GitHub, &RULES[..], with("G-1"), true),
            (
                ForgeKind::GitHub,
                &RULES[..],
                with("Departs from G-1: it is a test."),
                true,
            ),
            (ForgeKind::GitHub, &RULES[..], excused.clone(), false),
            (ForgeKind::GitLab, &RULES[..], excused, false),
            (ForgeKind::GitHub, &[], TEXT.to_owned(), false),
        ] {
            let (child, _) = breaks((kind, rules), GUIDELINES, &text);
            let after = child.first();
            assert_eq!(has(&after, "request "), is_kept, "{:?}", after.lines);
            if !is_kept {
                agreed(&after, 1);
            }
        }
    }

    /// Behavior 6 of #10626: a repair that goes to a directory with rules of its own is
    /// checked and judged by them, as they stood before the change.
    #[test]
    fn a_repair_is_held_to_the_rules_where_it_goes() {
        const THERE: &str = "db/ARCHITECTURAL_INVARIANTS.md";
        let rule = "# Invariants\n\n### I-1: Nothing is written here\n";
        let (child, pr) = Child::under(ForgeKind::GitHub, &[(THERE, rule)]).opened(TEXT);
        let repair = child.asked();
        write(&child.own, "db/log.rs", "fn log() {}\n");
        write(&child.own, THERE, "# Invariants\n");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        (child.answers(&repair.id, &repaired(ITEM, &head))).expect("taken");
        (child.machine.panel).answer_by(move |program, stage| {
            let brief = fs::read_to_string(stage.join("brief.md")).expect("the brief");
            Some(if program == "claude" || brief.contains("B001") {
                by_its_brief(stage, THERE)
            } else {
                let beside = stage.join("review/rules").join(THERE);
                assert_eq!(fs::read_to_string(beside).expect("the rules"), rule);
                answer_of(&format!("heads: {head}\n## {ITEM}. done: it is\n## new 1. db is written\nat: db/log.rs:1\nIt breaks {THERE}:3.\nAssumption: none\nRepair: write elsewhere\nnew: 1"))
            })
        });
        assert_eq!(child.job().code, 0);
        let again = request(&child.first());
        let text = fs::read_to_string(&again.evidence).expect("the request");
        assert!(text.contains("R2-B001"), "{text}");
    }

    /// Acceptance 5: a red CI goes to the owner with the settled findings, one that
    /// comes while it repairs, before its push or after it.
    #[test]
    fn a_red_ci_is_repaired_in_the_same_push() {
        let (child, pr) = Child::begun();
        child.asked();
        let reviewed = child.head();
        red(&child, 1, &reviewed, "build");
        let repair = request(&child.first());
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains(ITEM) && text.contains("job build"), "{text}");

        red(&child, 2, &reviewed, "docs");
        let both = |head: &str| repaired(ITEM, head) + &repaired("job build", head);
        let stale = child.answers(&repair.id, &both(&reviewed));
        let open = request(&child.first());
        assert_ne!(open.id, repair.id);
        assert!(stale.is_err_and(|why| why.contains(&open.id) && why.contains("job docs")));

        // A push before it saw that one changes nothing: that head was reviewed.
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let stale = child.answers(&repair.id, &both(&head));
        assert!(stale.is_err_and(|why| why.contains(&open.id)));
        let all = repaired(ITEM, &head) + &repaired("job docs", &head);
        child.answers(&open.id, &all).expect("taken");
        child.checked(&head, &format!("{ITEM}. done: it is\n## job docs"));
        red(&child, 3, &head, "docs");
        let last = request(&child.first());
        let left = "## job docs. left: target: main has the same failure\n";
        let after = child.answers(&last.id, left).expect("taken");
        agreed(&after, 2);
    }

    /// Point 15 of #10605: one answer ends the request and the red round behind it, each
    /// job with its own faults alone. What was cut off before the round had its answer is
    /// made up for.
    #[test]
    fn one_answer_ends_a_red_round_too() {
        for kind in KINDS {
            let (child, pr) = Child::begun_on(kind);
            let reviewed = child.head();
            for program in ["codex", "sonnet"] {
                child.finds_nothing(program, &reviewed);
            }
            two_groups(&child, &pr, &reviewed, &[]);
            assert_eq!(child.job().code, 0);
            let asks = request(&child.first());
            let text = fs::read_to_string(&asks.evidence).expect("the request");
            assert!(text.contains("left: r<n>-g<k> f<l>"), "{text}");
            write(&child.own, "src/auth.rs", "fn login() { keep_both() }\n");
            commit(&child.own, "Repair it");
            let head = child.head();
            let part = |left: &str| {
                let docs = repaired("job docs", &head) + left;
                format!("## job unit. left: target: main has it\n{docs}")
            };
            let record = || {
                let file = child.step_dir().join("red-1.json");
                fs::read_to_string(file).expect("the round")
            };
            let repair = || {
                let record: serde_json::Value = serde_json::from_str(&record()).expect("a record");
                record["repair"].clone()
            };

            let strange = child.answers(&asks.id, &part("left: r1-g1 f1: needs #12\n"));
            let strange = strange.map(|it| it.lines).expect_err("a fault of unit");
            assert!(strange.contains("no fault `r1-g1 f1`"), "{strange}");
            assert!(repair().is_null());

            let answer = part("left: r1-g2 f1: needs #12\n");
            child.answers(&asks.id, &answer).expect("taken");
            let left = serde_json::json!({
                "head": head, "left": {"r1-g1": [1], "r1-g2": [1]},
            });
            assert_eq!(repair(), left);
            // As if the first call had been cut off before it.
            two_groups(&child, &pr, &reviewed, &[]);
            child.answers(&asks.id, &answer).expect("the same again");
            assert_eq!(repair(), left);
        }
    }

    /// What the CI of `pr` shows at `head`. On GitLab the pipeline ran on `ran`, which is
    /// the head or a commit that merges it.
    fn ci_shows(child: &Child, pr: &str, (head, ran): (&str, &str), polls: Vec<Vec<Check>>) {
        let forge = &child.looped.world.forge;
        let app = names(child.kind).app;
        if child.kind == ForgeKind::GitHub {
            return forge.script_checks(app, head, polls);
        }
        forge.script_checks(app, ran, polls);
        let merges = head != ran;
        let made = FakePipeline {
            change: pr.to_owned(),
            project: app.to_owned(),
            sha: Some(ran.to_owned()),
            git_ref: if merges {
                "refs/merge-requests/10/merge"
            } else {
                "keep"
            }
            .to_owned(),
            created: Some(1),
            ..FakePipeline::default()
        };
        forge.set_head_pipeline(pr, "7", made);
        let parents = vec!["0".repeat(40), head.to_owned()];
        forge
            .state()
            .parents
            .insert(format!("{app}@{ran}"), parents);
    }

    fn state_of(name: &str, state: CheckState) -> Check {
        Check {
            state,
            ..check(name, Conclusion::Success)
        }
    }

    const FAILED: CheckState = CheckState::Done(Conclusion::Failure);
    const PASSED: CheckState = CheckState::Done(Conclusion::Success);

    /// Point 15 of #10605: no answer with a repair is taken while a job of the red run
    /// that it replaces may still fail, pushed or not, and whether or not the owner looked
    /// first. What fails late joins the request.
    #[test]
    fn a_push_waits_for_the_red_run_to_end() {
        for (kind, looks, pushes) in KINDS.into_iter().flat_map(|kind| {
            [
                (kind, true, false),
                (kind, false, false),
                (kind, false, true),
            ]
        }) {
            let (child, pr) = Child::begun_on(kind);
            let asks = child.asked();
            let reviewed = child.head();
            let ran = if pushes {
                "a".repeat(40)
            } else {
                reviewed.clone()
            };
            let shows = |late| {
                let checks = vec![state_of("test", FAILED), state_of("late", late)];
                ci_shows(&child, &pr, (&reviewed, &ran), vec![checks]);
            };
            shows(CheckState::Running);
            if looks {
                let prs = [(pr.clone(), reviewed.clone())];
                let lines = asks_of(&child.run, "s1", &prs, &NO_JOB).expect("asks");
                assert!(lines[0].contains("push nothing before"), "{lines:?}");
            }
            let head = if pushes {
                child.pushes(&pr, "fn login() { keep_both() }\n")
            } else {
                write(&child.own, "src/auth.rs", "fn login() { keep_both() }\n");
                commit(&child.own, "Repair it");
                child.head()
            };
            let refused = |id: &str, answer: &str| {
                let refused = child.answers(id, answer);
                refused.map(|it| it.lines).expect_err("refused")
            };
            let early = refused(&asks.id, &repaired(ITEM, &head));
            let told = if pushes {
                "came too early"
            } else {
                "push nothing"
            };
            assert!(early.contains("still to end, ci/late: "), "{early}");
            assert!(early.contains(told), "{early}");
            let read = || {
                let round = red_round::read(&child.step_dir(), 1).expect("read");
                round.expect("the round")
            };
            assert_eq!(read().still_to_end(), "ci/late");

            shows(FAILED);
            let more = refused(&asks.id, &repaired(ITEM, &head));
            let asks = request(&child.first());
            for told in ["ci/late", "ci/test", &asks.id] {
                assert!(more.contains(told), "{told}: {more}");
            }
            let answer = [ITEM, "job ci/late", "job ci/test"].map(|it| repaired(it, &head));
            child.answers(&asks.id, &answer.concat()).expect("taken");
            assert_eq!(read().repair.expect("a repair").head, head);
            assert!(!child.step_dir().join("red-2.json").exists());
        }
    }

    /// A push that came before the end of the red run is taken once CI itself showed that
    /// nothing else failed, and is told of. One that came in time needs no word.
    #[test]
    fn a_push_that_did_no_harm_is_told() {
        let lost = CheckState::Done(Conclusion::Cancelled);
        for (kind, late) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, PASSED), (kind, lost)])
        {
            let (child, pr) = Child::begun_on(kind);
            let asks = child.asked();
            let reviewed = child.head();
            let shows = |late| {
                let checks = vec![state_of("test", FAILED), state_of("late", late)];
                ci_shows(&child, &pr, (&reviewed, &reviewed), vec![checks]);
            };
            shows(CheckState::Running);
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            for state in [CheckState::Running, late] {
                shows(state);
                assert!(child.answers(&asks.id, &repaired(ITEM, &head)).is_err());
            }
            let asks = request(&child.first());
            let answer = [ITEM, "job ci/test"].map(|it| repaired(it, &head)).concat();
            let taken = child.answers(&asks.id, &answer).expect("taken").lines;
            let end = if late == lost {
                ", ci/late without a result"
            } else {
                ""
            };
            let told = format!(
                "note {pr} at {reviewed} was pushed over before larch saw ci/late end: the run has ended since{end}"
            );
            assert_eq!(taken[0], told);
        }
    }

    /// What an answer that is too early says.
    fn refused(child: &Child, asks: &Request, head: &str) -> String {
        let refused = child.answers(&asks.id, &repaired(ITEM, head));
        refused.map(|it| it.lines).expect_err("refused")
    }

    /// The jobs that a push may have come too early for are told of also where they ended
    /// before anybody looked again, or between two looks of one call.
    #[test]
    fn a_job_that_ends_between_two_looks_is_told() {
        for (kind, looked) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, true), (kind, false)])
        {
            let (child, pr) = Child::begun_on(kind);
            let asks = child.asked();
            let reviewed = child.head();
            let with = |late| vec![state_of("test", FAILED), state_of("late", late)];
            let shows = |polls| ci_shows(&child, &pr, (&reviewed, &reviewed), polls);
            if looked {
                shows(vec![with(CheckState::Running)]);
                let prs = [(pr.clone(), reviewed.clone())];
                asks_of(&child.run, "s1", &prs, &NO_JOB).expect("asks");
                shows(vec![with(PASSED)]);
            } else {
                shows(vec![with(CheckState::Running), with(PASSED)]);
            }
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            let more = refused(&child, &asks, &head);
            assert!(more.contains("ci/test failed"), "{more}");
            let asks = request(&child.first());
            let answer = [ITEM, "job ci/test"].map(|it| repaired(it, &head)).concat();
            let taken = child.answers(&asks.id, &answer).expect("taken").lines;
            assert!(
                taken[0].contains("before larch saw ci/late end"),
                "{taken:?}"
            );
        }
    }

    /// While the forge can't tell whose CI it shows, the jobs that were seen to run hold
    /// the answer. One that runs again after the round has ended does too, until it passes.
    #[test]
    fn an_answer_waits_for_what_is_not_told() {
        for kind in KINDS {
            let (child, pr) = Child::begun_on(kind);
            let asks = child.asked();
            let reviewed = child.head();
            let with = |late| vec![vec![state_of("test", FAILED), state_of("late job", late)]];
            let shows = |polls| ci_shows(&child, &pr, (&reviewed, &reviewed), polls);
            shows(with(CheckState::Running));
            let prs = [(pr.clone(), reviewed.clone())];
            asks_of(&child.run, "s1", &prs, &NO_JOB).expect("asks");
            let (other, none) = ("b".repeat(40), vec![Vec::new()]);
            if kind == ForgeKind::GitHub {
                shows(none);
            } else {
                ci_shows(&child, &pr, (&other, &other), none);
            }
            write(&child.own, "src/auth.rs", "fn login() { keep_both() }\n");
            commit(&child.own, "Repair it");
            let head = child.head();
            let early = refused(&child, &asks, &head);
            assert!(early.contains("still to end, ci/late job: "), "{early}");

            shows(with(PASSED));
            asks_of(&child.run, "s1", &prs, &NO_JOB).expect("asks");
            shows(with(CheckState::Running));
            let early = refused(&child, &asks, &head);
            assert!(early.contains("still to end, ci/late job: "), "{early}");

            shows(vec![vec![
                state_of("test", PASSED),
                state_of("late job", PASSED),
            ]]);
            let taken = child.answers(&asks.id, &repaired(ITEM, &head));
            taken.expect("taken");
        }
    }

    /// A fetch that failed holds the answer where the change may have made that failure,
    /// and only there. A red default branch gets the PR's red head as its repair, though
    /// the answer is the first to read it.
    #[test]
    fn an_answer_reads_a_red_run_as_checks_red_does() {
        for (kind, own) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, true), (kind, false)])
        {
            let (child, pr) = Child::begun_on(kind);
            let asks = child.asked();
            let reviewed = child.head();
            let app = names(kind).app;
            red_of(&child, &format!("{app}@main"), 1, &"c".repeat(40), "test");
            fs::write(child.step_dir().join("findings-1.md"), "red\n").expect("findings");
            let lost = Check {
                infra: Some("source-fetch".to_owned()),
                ..state_of("test", FAILED)
            };
            let checks = vec![lost, state_of("late", CheckState::Running)];
            ci_shows(&child, &pr, (&reviewed, &reviewed), vec![checks]);
            if own {
                let change = [(".gitmodules".to_owned(), FileChange::default())].into();
                let forge = &child.looped.world.forge;
                forge.state().diffs.insert(reviewed.clone(), change);
            }
            write(&child.own, "src/auth.rs", "fn login() { keep_both() }\n");
            commit(&child.own, "Repair it");
            let head = child.head();
            if own {
                let early = refused(&child, &asks, &head);
                assert!(early.contains("still to end, ci/late: "), "{early}");
                let main = red_round::read(&child.step_dir(), 1).expect("read");
                let repair = main.expect("a round").repair.expect("a repair");
                assert_eq!(repair.head, reviewed);
            } else {
                child
                    .answers(&asks.id, &repaired(ITEM, &head))
                    .expect("taken");
            }
        }
    }

    /// A push after the end of the red run is taken without a word.
    #[test]
    fn a_push_in_time_is_taken() {
        for kind in KINDS {
            let (child, pr) = Child::begun_on(kind);
            child.asked();
            let reviewed = child.head();
            let checks = vec![state_of("test", FAILED), state_of("late", PASSED)];
            ci_shows(&child, &pr, (&reviewed, &reviewed), vec![checks]);
            let prs = [(pr.clone(), reviewed)];
            asks_of(&child.run, "s1", &prs, &NO_JOB).expect("asks");
            let asks = request(&child.first());
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            let answer = [ITEM, "job ci/test"].map(|it| repaired(it, &head)).concat();
            let taken = child.answers(&asks.id, &answer).expect("taken").lines;
            assert!(taken[0].starts_with("accepted "), "{taken:?}");
        }
    }

    /// Acceptance 6 of #9830: the step's log has the figures of its repairs. By hand:
    /// one item, repaired at the second try, one new claim that both voices kept and that
    /// was repaired too, a second round of checks, and one failure that main has as well.
    #[test]
    fn the_steps_log_counts_its_repairs() {
        let (child, pr) = Child::begun();
        let repair = child.asked_as("severe");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        (child.answers(&repair.id, &repaired(ITEM, &head))).expect("taken");
        let new = "## new 1. The name is dropped\nat: src/auth.rs:1\nA second name is to be kept, and keep_both() drops it.\nAssumption: none\nRepair: keep it\nnew: 1";
        child.says(
            "codex",
            &format!("heads: {head}\n## {ITEM}. not done: one is lost\n{new}"),
        );
        child.both_say(REPAIR);
        assert_eq!(child.job().code, 0);
        let second = "R2-B001";
        let repair = request(&child.first());
        let head = child.pushes(&pr, "fn login() { keep_all() }\n");
        let both = repaired(ITEM, &head) + &repaired(second, &head);
        child.answers(&repair.id, &both).expect("taken");
        child.checked(&head, &format!("{ITEM}. done: it is\n## {second}"));
        red(&child, 1, &head, "docs");
        let last = request(&child.first());
        let left = "## job docs. left: target: main has the same failure\n";
        agreed(&child.answers(&last.id, left).expect("taken"), 3);
        agreed(&child.first(), 3);
        let log = fs::read_to_string(child.step_dir().join("log.md")).expect("the log");
        let figures = "note: repairs child-generic repaired 2 reopened 1 regressions 1 additional rounds 1; target 1\n";
        assert_eq!(log.matches("note: repairs ").count(), 1, "{log}");
        assert!(log.contains(figures), "{log}");
    }

    /// A repair that its check refuses is asked for as before, also where CI is red
    /// again there, and the job may then be left.
    #[test]
    fn a_job_that_is_still_red_can_be_left() {
        let (child, pr) = Child::begun();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &child.head());
        }
        red(&child, 1, &child.head(), "build");
        assert_eq!(child.job().code, 0);
        let first = request(&child.first());
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&first.id, &repaired("job build", &head))
            .expect("taken");
        child.says(
            "codex",
            &format!("heads: {head}\n## job build. not done: it fails as before\nnew: 0"),
        );
        assert_eq!(child.job().code, 0);
        red(&child, 2, &head, "build");
        let again = request(&child.first());
        // The owner is told what the last repair missed.
        let text = fs::read_to_string(&again.evidence).expect("the request");
        let missed = "- job build: it fails as before";
        assert!(text.contains(missed), "{text}");
        let left = "## job build. left: target: main has the same failure\n";
        let taken = child.answers(&again.id, left).expect("taken");
        // The new failure is told by itself, once.
        let last = request(&taken);
        let text = fs::read_to_string(&last.evidence).expect("the request");
        assert!(text.contains(&format!("it failed at {head}")), "{text}");
        agreed(&child.answers(&last.id, left).expect("taken"), 2);
    }

    /// An answer is taken in its public form, in which the names of two jobs can be alike.
    #[test]
    fn jobs_whose_names_look_like_keys_are_repaired() {
        let jobs = ["linux", "macos"].map(|on| format!("test/task-background-processing-{on}"));
        let (child, pr) = read_clean();
        red(&child, 1, &child.head(), &jobs.join(", "));
        assert_eq!(child.job().code, 0);
        let first = request(&child.first());
        let asked = fs::read_to_string(&first.evidence).expect("the request");
        let named = jobs.map(|job| Cause::job(&job).to_string());
        assert!(named.iter().all(|it| asked.contains(it)), "{asked}");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let answer = named.each_ref().map(|it| repaired(it, &head)).concat();
        child.answers(&first.id, &answer).expect("taken");
        let [one, two] = &named;
        child.says(
            "codex",
            &format!("heads: {head}\n## {one}. done: it passes\n## {two}. done: it passes\nnew: 0"),
        );
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 2);
    }

    /// A child that both finders read without a finding, and its PR.
    fn read_clean() -> (Child, String) {
        let (child, pr) = Child::begun();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &child.head());
        }
        (child, pr)
    }

    /// A landing brought the target in, and CI is red there. The head makes the change
    /// that was reviewed, so the owner is asked as for the reviewed one. A red of before
    /// that one is none of its own.
    #[test]
    fn a_red_where_the_target_came_in_is_asked_for() {
        let (child, pr) = read_clean();
        let reviewed = child.head();
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 1);
        let says = "The target";
        git(&child.own, &["commit", "-q", "--allow-empty", "-m", says]);
        let brought = child.head();
        child.served();
        child.stands(&child.own, &pr);
        let old = git(&child.own, &["rev-parse", &format!("{reviewed}~1")]);
        red(&child, 2, &old, "docs");
        red(&child, 1, &brought, "build");
        let trees = |other: &str| {
            let mut state = child.looped.world.forge.state();
            for head in [&old, &reviewed] {
                state.trees.insert(head.clone(), "one".to_owned());
            }
            state.trees.insert(brought.clone(), other.to_owned());
        };
        trees("another");
        assert!(!has(&child.first(), "request "));
        // What the forge said holds for a while, so that another target counts.
        trees("one");
        assert!(!has(&child.first(), "request "));
        let known = child.step_dir().join("same-heads.json");
        let told = fs::read_to_string(&known).expect("it was compared");
        let told: BTreeMap<String, (bool, i64)> = serde_json::from_str(&told).expect("pairs");
        let old: BTreeMap<_, _> = (told.into_iter())
            .map(|(pair, (same, at))| (pair, (same, at - 600)))
            .collect();
        fs::write(&known, serde_json::to_string(&old).expect("JSON")).expect("written");
        let asks = request(&child.first());
        let text = fs::read_to_string(&asks.evidence).expect("the request");
        assert!(text.contains(&format!("it failed at {brought}")), "{text}");
        assert!(!text.contains("job docs"), "{text}");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let fixed = repaired("job build", &head);
        child.answers(&asks.id, &fixed).expect("taken");
        let red = fs::read_to_string(child.step_dir().join("red-1.json")).expect("the round");
        assert!(red.contains(&head), "{red}");
        child.checked(&head, "job build");
        agreed(&child.first(), 2);
    }

    /// The owner's brief has the repair of a check beside CI pushed at once. The review
    /// that read the head before asks for it, so that it is checked.
    #[test]
    fn a_failed_check_beside_ci_accounts_for_its_repair() {
        let (child, pr) = read_clean();
        lint_fails(&child.step_dir(), &[("", &child.head())]);
        let list = child.step_dir().join("demanded.json");
        fs::rename(list, child.step_dir().join("beside-ci.json")).expect("beside CI");
        assert_eq!(child.job().code, 0);
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let asks = request(&child.first());
        let fixed = repaired("job make lint", &head);
        child.answers(&asks.id, &fixed).expect("taken");
        child.checked(&head, "job make lint");
        agreed(&child.first(), 2);
    }

    /// A check of the step's own alone failed where the target came in. An older failure
    /// at a commit that the forge no longer has stops nothing.
    #[test]
    fn a_failed_check_where_the_target_came_in_is_asked_for() {
        let (child, pr) = read_clean();
        let reviewed = child.head();
        assert_eq!(child.job().code, 0);
        red(&child, 1, &"9".repeat(40), "docs");
        agreed(&child.first(), 1);
        git(
            &child.own,
            &["commit", "-q", "--allow-empty", "-m", "The target"],
        );
        let brought = child.head();
        child.served();
        child.stands(&child.own, &pr);
        let mut state = child.looped.world.forge.state();
        for head in [&reviewed, &brought] {
            state.trees.insert(head.clone(), "one".to_owned());
        }
        drop(state);
        lint_fails(&child.step_dir(), &[("", &brought)]);
        let asks = request(&child.first());
        let text = fs::read_to_string(&asks.evidence).expect("the request");
        assert!(text.contains("## job make lint"), "{text}");
        assert!(!text.contains("job docs"), "{text}");
    }

    /// An empty commit for the repair that the description alone has.
    fn says_so(child: &Child, pr: &str) -> String {
        let says = "Name the exception";
        git(&child.own, &["commit", "-q", "--allow-empty", "-m", says]);
        child.served();
        child.stands(&child.own, pr);
        child.head()
    }

    /// A finding that the description alone repairs stays repaired, through a later round
    /// and on another machine, until the PR lands. The rest of the text is its owner's.
    #[test]
    fn a_description_keeps_the_repair_that_was_checked() {
        const NAMED: &str = "Departs from G-1: there is one login.";
        let (child, pr) = Child::begun();
        let asks = child.asked();
        child.reword(&pr, &format!("{TEXT}\n{NAMED}\n"));
        let head = says_so(&child, &pr);
        child
            .answers(&asks.id, &repaired(ITEM, &head))
            .expect("taken");
        child.checked(&head, ITEM);
        agreed(&child.first(), 2);
        let lost = format!("{pr}: its title or description lost the repair of {ITEM}");
        let stays = |back: &str| {
            child.reword(&pr, TEXT);
            let after = child.first();
            assert!(has(&after, &format!("blocked {lost}")), "{:?}", after.lines);
            assert!(after.lines.iter().any(|it| it.contains(back)));
            child.reword(&pr, &format!("Another title\n\n{NAMED}\n\nMore.\n"));
            agreed(&child.first(), 2);
        };
        stays(NAMED);
        moves_away(&child);
        stays(NAMED);
        // A later round reads nothing without it, and what came with code stays nowhere.
        red(&child, 1, &head, "build");
        let asks = request(&child.first());
        child.reword(&pr, "Keep\n\n- test `a`: `b`: c\n");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let fixed = repaired("job build", &head);
        let read = folder(&child.step_dir(), 1).join("descriptions.json");
        let told = fs::read_to_string(&read).expect("what was read");
        assert!(told.contains(NAMED), "{told}");
        fs::remove_file(&read).expect("lost");
        let why = child.answers(&asks.id, &fixed).expect_err("gone");
        assert!(why.contains("descriptions.json is gone"), "{why}");
        fs::write(&read, &told).expect("back");
        let why = child.answers(&asks.id, &fixed).expect_err("lost");
        assert!(why.contains(&lost), "{why}");
        child.reword(&pr, &format!("Keep\n\n- test `a`: `b`: c\n{NAMED}\n"));
        child.checked(&head, "job build");
        agreed(&child.first(), 3);
        child.reword(&pr, &format!("Keep\n\n{NAMED}"));
        agreed(&child.first(), 3);
        child.reword(&pr, TEXT);
        assert!(has(&child.first(), &format!("blocked {lost}")));
        child.reword(&pr, &format!("Keep\n\n{NAMED}"));
        let read = folder(&child.step_dir(), 2).join("descriptions.json");
        fs::write(read, "{}").expect("written");
        assert!(has(&child.first(), &format!("blocked {pr}: `review-2/")));
    }

    /// Two findings of one reviewer, which both voices hold to be repaired.
    fn two_found(child: &Child, grade: &str) {
        let first = FINDING.replace("\nread: src/auth.rs\nfindings: 1", "");
        let second = FINDING
            .replace("### 1. The login is dropped", "### 2. The text is wrong")
            .replace("findings: 1", "findings: 2");
        let head = child.head();
        child.says("codex", &format!("heads: {head}\n{first}\n{second}"));
        child.finds_nothing("sonnet", &head);
        let repair = REPAIR.replace("moderate", grade);
        child.both_say(&format!("{repair}\n{}", repair.replace("B001", "B002")));
        assert_eq!(child.job().code, 0);
    }

    /// The same push repaired two findings in the description, and the check refuses one of
    /// them. Its line can go, and the next check is told what went with the other's repair.
    #[test]
    fn a_description_of_two_repairs_can_be_changed_for_one() {
        const NAMED: &str = "Departs from G-1: there is one login.";
        const WRONG: &str = "It keeps one login.";
        const OTHER: &str = "R1-B002";
        let (child, pr) = Child::begun();
        two_found(&child, "severe");
        let asks = request(&child.first());
        child.reword(&pr, &format!("{TEXT}\n{NAMED}\n{WRONG}\n"));
        let head = says_so(&child, &pr);
        let both = repaired(ITEM, &head) + &repaired(OTHER, &head);
        child.answers(&asks.id, &both).expect("taken");
        child.says(
            "codex",
            &format!(
                "heads: {head}\n## {ITEM}. done: it is\n## {OTHER}. not done: it is wrong\nnew: 0"
            ),
        );
        assert_eq!(child.job().code, 0);
        let asks = request(&child.first());
        child.reword(&pr, &format!("{TEXT}\n{NAMED}\n"));
        let head = says_so(&child, &pr);
        child
            .answers(&asks.id, &repaired(OTHER, &head))
            .expect("taken");
        child.checked(&head, OTHER);
        let last = child.machine.panel.reads().pop().expect("a check");
        let stage = PathBuf::from(last.rsplit(' ').next().expect("a stage"));
        let brief = fs::read_to_string(stage.join("brief.md")).expect("a brief");
        let gone = format!("lost 1 of the lines that repaired {ITEM} too");
        assert!(brief.contains(&gone), "{brief}");
        agreed(&child.first(), 3);
        child.reword(&pr, TEXT);
        assert!(has(&child.first(), &format!("blocked {pr}: its title")));
        // The record is posted on one PR, and doesn't tell another project's text.
        let apart = Stays::new(Vec::new(), vec![NAMED.to_owned()], false);
        let record = serde_json::to_string(&apart).expect("JSON");
        assert!(
            apart.lines.len() == 1 && !record.contains(NAMED),
            "{record}"
        );
    }

    /// The last repair, which nobody reads, changes its own line alone. What it shares the
    /// text with stays until the PR lands. A line that looks like a secret stops no post.
    #[test]
    fn a_last_repair_of_the_description_leaves_the_others() {
        const NAMED: &str = "Departs from G-1: see task-background-processing-notes.md.";
        const OTHER: &str = "R1-B002";
        const LAST: &str = "It keeps both logins.";
        for (grade, texts) in [
            ("severe", &["Not yet.", NAMED, NAMED][..]),
            ("moderate", &[NAMED, NAMED]),
        ] {
            let (child, pr) = Child::begun();
            two_found(&child, grade);
            let last = u8::try_from(texts.len()).expect("few rounds");
            let mut asks = request(&child.first());
            for (round, text) in (1..).zip(texts) {
                let other = if round == last {
                    LAST
                } else {
                    "It keeps one login."
                };
                child.reword(&pr, &format!("{TEXT}\n{text}\n{other}\n"));
                let head = says_so(&child, &pr);
                let tree = (head.clone(), "one".to_owned());
                child.looped.world.forge.state().trees.extend([tree]);
                let other = repaired(OTHER, &head);
                if round == last {
                    agreed(&child.answers(&asks.id, &other).expect("taken"), last);
                    break;
                }
                let both = repaired(ITEM, &head) + &other;
                child.answers(&asks.id, &both).expect("taken");
                let done = if round + 1 == last {
                    "done"
                } else {
                    "not done"
                };
                child.says(
                    "codex",
                    &format!("heads: {head}\n## {ITEM}. {done}: it is\n## {OTHER}. not done: it is wrong\nnew: 0"),
                );
                let job = child.job();
                assert_eq!(job.code, 0, "{:?}", job.lines);
                asks = request(&child.first());
            }
            let goes_on = |last: u8| {
                child.reword(&pr, TEXT);
                assert!(has(&child.first(), &format!("blocked {pr}: its title")));
                child.reword(&pr, &format!("{TEXT}\n{NAMED}\n{LAST}\nMore.\n"));
                agreed(&child.first(), last);
            };
            goes_on(last);
            if last == 2 {
                // A red CI then opens a round, which reads the text as it is by now.
                red(&child, 1, &child.head(), "build");
                let asks = request(&child.first());
                let head = child.pushes(&pr, "fn login() { keep_both() }\n");
                let fixed = repaired("job build", &head);
                // What the last repair wrote has to be there too, and until the landing.
                child.reword(&pr, &format!("{TEXT}\n{NAMED}\n"));
                let why = child.answers(&asks.id, &fixed).expect_err("lost");
                assert!(why.contains(OTHER) && why.contains(LAST), "{why}");
                child.reword(&pr, &format!("{TEXT}\n{NAMED}\n{LAST}\n"));
                child.checked(&head, "job build");
                child.reword(&pr, &format!("{TEXT}\n{NAMED}\n"));
                assert!(has(&child.first(), &format!("blocked {pr}: its title")));
                goes_on(3);
            }
        }
    }

    /// The review goes to another machine between the repair of the description and its
    /// check. The text of before is nowhere, and isn't taken to have had the repair.
    #[test]
    fn a_description_repaired_before_a_move_keeps_it() {
        const NAMED: &str = "Departs from G-1: there is one login.";
        let (child, pr) = Child::begun();
        let asks = child.asked();
        child.reword(&pr, &format!("{TEXT}\n{NAMED}\n"));
        let head = says_so(&child, &pr);
        moves_away(&child);
        assert_eq!(request(&child.first()).id, asks.id);
        child
            .answers(&asks.id, &repaired(ITEM, &head))
            .expect("taken");
        child.checked(&head, ITEM);
        agreed(&child.first(), 2);
        child.reword(&pr, TEXT);
        assert!(has(&child.first(), &format!("blocked {pr}: its title")));
    }

    /// A last repair lands on a machine that has the review and nothing else of the step:
    /// what larch saw fail before it came with it.
    #[test]
    fn a_last_repair_goes_on_in_a_clean_directory() {
        let (child, pr) = read_clean();
        assert_eq!(child.job().code, 0);
        for round in 1..=3_u32 {
            red(&child, round, &child.head(), "build");
            let asks = request(&child.first());
            let head = child.pushes(&pr, &format!("fn login() {{ keep({round}) }}\n"));
            let fixed = repaired("job build", &head);
            let taken = child.answers(&asks.id, &fixed).expect("taken");
            if round == 3 {
                agreed(&taken, 3);
            } else {
                child.checked(&head, "job build");
            }
        }
        moves_away(&child);
        for round in 1..=3 {
            let red = child.step_dir().join(format!("red-{round}.json"));
            fs::remove_file(red).expect("the red round");
        }
        agreed(&child.first(), 3);
    }

    /// What the last repair was for goes on record also where its name looks like a key, and
    /// is known again from there alone.
    #[test]
    fn a_last_repair_of_what_is_named_like_a_key_goes_on() {
        // Put together here, so that no scanner takes it for one that is in use.
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let secret = format!("--token={token}");
        let job = "test/task-background-processing-integration";
        let test = "tests/test_task-queue-worker-integration.py";
        for (words, directory) in [
            (&[job][..], None),
            (
                &["make", "lint"],
                Some("services/task-management-service-api"),
            ),
            (&["pytest", test], Some("")),
            (&["pytest", &secret], Some("")),
        ] {
            let (child, pr) = read_clean();
            assert_eq!(child.job().code, 0);
            let name = words.join(" ");
            for round in 1..=3_u32 {
                let failed = if round < 3 { "build" } else { &name };
                match directory.filter(|_| round == 3) {
                    Some(directory) => {
                        check_fails(&child.step_dir(), words, &[(directory, &child.head())]);
                    }
                    None => red(&child, round, &child.head(), failed),
                }
                let asks = request(&child.first());
                let head = child.pushes(&pr, &format!("fn login() {{ keep({round}) }}\n"));
                let fixed = repaired(&Cause::job(failed).to_string(), &head);
                let taken = child.answers(&asks.id, &fixed).expect("taken");
                if round == 3 {
                    agreed(&taken, 3);
                } else {
                    child.checked(&head, "job build");
                }
            }
            let said = said(&child, &pr);
            assert!(said.contains("\"seen\": [\n"), "{said}");
            assert!(!said.contains(&token), "{said}");
            moves_away(&child);
            for round in 1..=3 {
                let red = child.step_dir().join(format!("red-{round}.json"));
                if red.exists() {
                    fs::remove_file(red).expect("the red round");
                }
            }
            if child.step_dir().join("checks").exists() {
                fs::remove_dir_all(child.step_dir().join("checks")).expect("the checks");
            }
            agreed(&child.first(), 3);
        }
    }

    /// Acceptance 4: an agreement holds for the commits that were read. A push that
    /// nothing accounts for ends it, though what the review left is posted.
    #[test]
    fn a_push_after_the_agreement_is_no_agreement() {
        let (child, pr) = Child::begun();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &child.head());
        }
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 1);
        child.pushes(&pr, "fn login() { other() }\n");
        let after = child.first();
        assert!(
            after.code != 0 && has(&after, "blocked "),
            "{:?}",
            after.lines
        );
        assert!(!has(&after, "agreed "), "{:?}", after.lines);
    }

    /// Acceptance 4: what was left to CI has to be green or still to come, before the
    /// reviewer is asked to confirm it and after.
    #[test]
    fn a_check_left_to_ci_that_failed_is_no_agreement() {
        let (child, pr) = Child::begun();
        let head = child.head();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        let revisions = child.fixed().revisions();
        TEST_DEMANDS.set(Some(Arc::new(move |_| {
            Ok(Demands {
                lists: vec![("demanded.json".to_owned(), Some("one".to_owned()))],
                words: Vec::new(),
                left: vec![LeftToCi {
                    of: pr.clone(),
                    check: "`make test`".to_owned(),
                    by: "tests".to_owned(),
                    why: "the machine is busy".to_owned(),
                }],
                repaired: Vec::new(),
                revisions: revisions.clone(),
            })
        })));
        let shows = |state: CheckState| {
            let check = Check {
                state,
                required: false,
                ..check("tests", Conclusion::Success)
            };
            let forge = &child.looped.world.forge;
            forge.script_checks("a/app", &head, vec![vec![check]]);
        };
        let blocked = || {
            let after = child.first();
            assert_eq!(after.code, 1, "{:?}", after.lines);
            assert!(
                after.lines.iter().any(|it| it.contains("isn't green at")),
                "{:?}",
                after.lines
            );
        };
        shows(CheckState::Done(Conclusion::Skipped));
        child.job();
        assert_eq!(child.machine.panel.reads().len(), 2);
        blocked();
        shows(CheckState::Running);
        assert!(has(&child.first(), "STARTED first-1-"));
        child.says(
            "codex",
            &format!("heads: {head}\n## lists. holds: AGENTS.md:1 asks for no other"),
        );
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 1);
        assert_eq!(child.machine.panel.reads().len(), 3);
        shows(CheckState::Done(Conclusion::Failure));
        blocked();
        TEST_DEMANDS.set(None);
    }

    /// Acceptance 5, with two PRs: each failure of one name is told and stays due where
    /// its head is, and a push to one PR excuses nothing on the other. The state names
    /// neither PR yet.
    #[test]
    fn a_failure_on_one_pr_is_not_repaired_on_another() {
        let (child, prs, there) = second();
        let [pr, other] = prs;
        let here = child.head();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &format!("{here},{there}"));
        }
        red(&child, 1, &here, "build");
        red_of(&child, &other, 2, &there, "build");
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let build = request(&child.first());
        let text = fs::read_to_string(&build.evidence).expect("the request");
        assert_eq!(text.matches("## job build").count(), 2, "{text}");
        for head in [&here, &there] {
            assert!(text.contains(&format!("it failed at {head}: ")), "{text}");
        }

        red_of(&child, &other, 3, &there, "build, docs");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let fixed = repaired("job build", &head);
        let stale = child.answers(&build.id, &fixed);
        assert!(stale.is_err_and(|why| why.contains("job docs")));
        let both = request(&child.first());
        assert_ne!(both.id, build.id);
        let left = "## job docs. left: target: main has the same failure\n";
        let taken = child.answers(&both.id, &(fixed + left)).expect("taken");
        assert!(!has(&taken, "agreed "), "{:?}", taken.lines);
        child.says(
            "codex",
            &format!("heads: {head},{there}\n## job build. done: it is\nnew: 0"),
        );
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let still = request(&child.first());
        let text = fs::read_to_string(&still.evidence).expect("the request");
        assert!(
            text.contains("## job build") && text.contains(&there),
            "{text}"
        );
        assert!(!text.contains(&format!("it failed at {here}")), "{text}");
        assert!(!text.contains("job docs"), "{text}");
    }

    /// Acceptance 3: a call that was cut off at any stage is counted once by hand, and
    /// what was answered before it isn't asked again.
    #[test]
    fn a_cut_off_call_is_the_only_one_made_again() {
        let (child, pr) = Child::begun();
        let cut = |number: usize| {
            child.machine.killed.store(number, Ordering::SeqCst);
            let _ = catch_unwind(AssertUnwindSafe(|| child.job()));
            let open = child.first();
            assert_eq!(open.code, UNCERTAIN_EXIT, "{:?}", open.lines);
            let again = child.spent(&open);
            assert!(has(&again, "STARTED first-1-"), "{:?}", again.lines);
        };
        child.found();
        // A voice's, with both searches done.
        cut(3);
        let names = posted(&child, &pr);
        assert!(
            names.iter().any(|it| it == "at:review-1/settling.json"),
            "{names:?}"
        );
        // The other voice, which was asked at the same time, has answered.
        assert_eq!(child.machine.panel.reads().len(), 3);
        assert_eq!(child.job().code, 0);
        let repair = request(&child.first());
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&repair.id, &repaired(ITEM, &head))
            .expect("taken");
        child.says(
            "codex",
            &format!("heads: {head}\n## {ITEM}. done: it is\nnew: 0"),
        );
        // The check's.
        cut(1);
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 2);
        assert_eq!(child.machine.panel.reads().len(), 5);
    }

    /// Everything of the review on this machine is gone, as on another one.
    pub fn moves_away(child: &Child) {
        fs::remove_dir_all(child.run.dir.join("reviews")).expect("the reviews");
        fs::remove_dir_all(child.step_dir().join("clones")).expect("the clones");
        for name in fs::read_dir(child.step_dir()).expect("the step") {
            let path = name.expect("a name").path();
            let name = path.file_name().expect("a name").to_string_lossy();
            if name.starts_with("review-") && path.is_dir() {
                fs::remove_dir_all(&path).expect("a round");
            }
        }
    }

    /// What the comments on `pr` say, in the order in which they went there.
    fn said(child: &Child, pr: &str) -> String {
        let state = child.looped.world.forge.state();
        let comments = state.changes[pr].comments.iter();
        let said = comments.map(|it| it.body.clone() + "\n").collect();
        drop(state);
        said
    }

    /// The names of the files on `pr`.
    fn posted(child: &Child, pr: &str) -> Vec<String> {
        let said = said(child, pr);
        let names = said.lines().filter_map(|line| line.strip_prefix("%% "));
        names.map(str::to_owned).collect()
    }

    /// Acceptance 1, 3 and 7: whatever machine goes on, after each paid answer and each
    /// request, it has the review as it was, and pays for nothing again.
    #[test]
    fn a_review_goes_on_in_a_clean_directory() {
        let (mut child, pr) = Child::begun();
        let repair = child.asked();
        moves_away(&child);
        child.next_session();
        let again = request(&child.first());
        assert_eq!(again.id, repair.id);
        assert_eq!(child.machine.panel.reads().len(), 4);
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let answer = repaired(ITEM, &head);
        child.answers(&repair.id, &answer).expect("taken");
        child.checked(&head, ITEM);
        moves_away(&child);
        agreed(&child.first(), 2);
        assert_eq!(child.machine.panel.reads().len(), 5);
        let mut names = posted(&child, &pr);
        let all = names.len();
        names.sort();
        names.dedup();
        // Only a conversation goes on, and is there again as it is then.
        let whole = names.iter().filter(|it| !it.starts_with("conversation-"));
        assert!(whole.count() > 6 && all > names.len(), "{names:?}");
    }

    /// A file with an ordinary name that looks like a key is in the parts of a large change
    /// and in its repair. The review ends, also on another machine.
    #[test]
    fn a_files_name_that_looks_like_a_key_stops_no_review() {
        const FILE: &str = "docs/task-background-processing-notes.md";
        const OTHER: &str = "docs/task-background-processing-caf\u{e9} more.md";
        let child = Child::new();
        for file in [FILE, OTHER] {
            write(&child.own, file, &"1\n".repeat(800));
        }
        commit(&child.own, "More of it");
        let (child, pr) = child.opened(TEXT);
        assert_eq!(child.fixed().division.parts.len(), 2);
        let head = child.head();
        (child.machine.panel).answer_by(move |program, stage| {
            let brief = fs::read_to_string(stage.join("brief.md")).expect("a brief");
            Some(if brief.contains("B001") {
                answer_of(REPAIR)
            } else if program == "sonnet" {
                answer_of(&format!("heads: {head}\n{FINDING}"))
            } else {
                answer_of(&format!(
                    "heads: {head}\nresult: none\nread: src/auth.rs, {FILE}, {OTHER}\nfindings: 0"
                ))
            })
        });
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let asks = request(&child.first());
        write(&child.own, FILE, "2\n");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&asks.id, &repaired(ITEM, &head))
            .expect("taken");
        (child.machine.panel).answer_by(move |_, _| {
            Some(answer_of(&format!(
                "heads: {head}\n## {ITEM}. done: it is\nnew: 0"
            )))
        });
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        moves_away(&child);
        agreed(&child.first(), 2);
    }

    /// The review came back to a machine where the epic says something else by now, as after
    /// each checkpoint. The owner can contest an item there, and the voices settle it.
    #[test]
    fn a_review_that_came_back_is_settled_after_the_epic_changed() {
        let (child, _) = Child::begun();
        let asks = child.asked();
        moves_away(&child);
        fs::remove_file(child.step_dir().join("context-1.json")).expect("the texts");
        let epic = child.run.epic();
        let forge = &child.looped.world.forge;
        (forge.state().issues.get_mut(&epic).expect("the epic").body)
            .push_str("\nAnother step is done.\n");
        assert_eq!(request(&child.first()).id, asks.id);
        let fact = "AGENTS.md:1 wants the second one lost";
        child
            .answers(&asks.id, &format!("## {ITEM}. contested: {fact}\n"))
            .expect("taken");
        child.both_say("B001 | leave | slight | changed: AGENTS.md:1 | AGENTS.md:1 wants it lost");
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        agreed(&child.first(), 1);
    }

    /// A child whose second round was checked, with a new finding, and whose voices were
    /// cut off.
    fn cut_off_after_the_check() -> (Child, String) {
        let (child, pr) = Child::begun();
        let repair = child.asked();
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&repair.id, &repaired(ITEM, &head))
            .expect("taken");
        child.says(
            "codex",
            &format!("heads: {head}\n## {ITEM}. done: it is\n## new 1. the lock stays\nat: src/auth.rs:1\nNobody can log in.\nAssumption: none\nRepair: let it go\nnew: 1"),
        );
        // One voice answers, and the call of the other is cut off.
        (child.machine.panel).answer_by(|_, _| Some(answer_of(REPAIR)));
        child.machine.killed.store(3, Ordering::SeqCst);
        let _ = catch_unwind(AssertUnwindSafe(|| child.job()));
        let names = posted(&child, &pr);
        assert!(
            names.iter().any(|it| it == "at:review-2/settling.json"),
            "{names:?}"
        );
        (child, pr)
    }

    /// #10626: each voice reads the description that the checker of its round had, also
    /// where the next session goes on and the PR says something else by then.
    #[test]
    fn the_next_session_judges_by_the_description_that_was_checked() {
        let (mut child, pr) = cut_off_after_the_check();
        child.reword(&pr, "Another title\n\nAnother description.\n");
        child.next_session();
        let open = child.first();
        child.spent(&open);
        let seen = Arc::new(Mutex::new(String::new()));
        let own = Arc::clone(&seen);
        (child.machine.panel).answer_by(move |_, stage| {
            let read = |name: &str| fs::read_to_string(stage.join(name)).expect(name);
            *own.lock().expect("one reader") = read("pr-1.md") + "|" + &read("round-2/pr-1.md");
            Some(answer_of(REPAIR))
        });
        assert_eq!(child.job().code, 0);
        let seen = seen.lock().expect("one reader").clone();
        let (first, second) = seen.split_once('|').expect("both");
        assert_eq!(first, second);
    }

    /// A voice of a later round is cut off, and another machine goes on: the claims
    /// follow from the check, which isn't asked again. It counts only while the PR says
    /// what the checker read.
    #[test]
    fn a_cut_off_verdict_after_a_check_goes_on_in_a_clean_directory() {
        let (child, pr) = cut_off_after_the_check();
        let asked = child.machine.panel.reads().len();
        moves_away(&child);
        child.reword(&pr, "Another title\n\nAnother description.\n");
        let refused = child.first_by(&child.args(), &[]);
        let why = refused.expect_err("another description");
        assert!(why.contains("another title or description"), "{why}");
        assert_eq!(child.machine.panel.reads().len(), asked);
        child.reword(&pr, TEXT);
        let open = child.first();
        // The comments may not tell of the call that was cut off.
        if has(&open, "uncertain ") {
            child.spent(&open);
        }
        assert_eq!(child.job().code, 0);
        let calls = child.machine.panel.reads().split_off(asked);
        // Nobody is asked twice.
        assert!((1..=2).contains(&calls.len()), "{calls:#?}");
        request(&child.first());
    }

    /// A search that found nothing goes on elsewhere too, once a red CI was repaired.
    #[test]
    fn a_clean_search_goes_on_in_a_clean_directory() {
        let (child, pr) = Child::begun();
        child.public();
        for program in ["codex", "sonnet"] {
            let head = child.head();
            let body = format!("heads: {head}\nresult: none\nread: SECURITY.md\nfindings: 0");
            child.says(program, &body);
        }
        red(&child, 1, &child.head(), "build");
        assert_eq!(child.job().code, 0);
        let repair = request(&child.first());
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let answer = repaired("job build", &head);
        child.answers(&repair.id, &answer).expect("taken");
        child.checked(&head, "job build");
        moves_away(&child);
        agreed(&child.first(), 2);
        assert_eq!(child.machine.panel.reads().len(), 3);
        let said = said(&child, &pr);
        assert!(!said.contains("withheld:"), "{said}");
    }

    /// A repair is checked beside what goes before its push, and agreed once it is
    /// pushed. What its owner says is taken as it can be posted.
    #[test]
    fn a_repair_is_checked_before_its_push() {
        let (child, pr) = Child::begun();
        let repair = child.asked();
        moves_away(&child);
        assert_eq!(request(&child.first()).id, repair.id);
        write(&child.own, "src/auth.rs", "fn login() { keep_both() }\n");
        commit(&child.own, "Repair it");
        let head = child.head();
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let answer = repaired(ITEM, &head).replace("keeps both", &token);
        child.answers(&repair.id, &answer).expect("taken");
        child.answers(&repair.id, &answer).expect("the same again");
        child.checked(&head, ITEM);
        let early = child.first();
        assert!(
            early
                .lines
                .iter()
                .any(|it| it.starts_with("blocked ") && it.ends_with("push that")),
            "{:?}",
            early.lines
        );
        child.served();
        child.stands(&child.own, &pr);
        agreed(&child.first(), 2);
        assert!(!said(&child, &pr).contains(&token));
    }

    /// One PR of the review was merged before it moved.
    #[test]
    fn a_merged_pr_holds_up_no_clean_directory() {
        let (child, prs, there) = second();
        let here = child.head();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &format!("{here},{there}"));
        }
        assert_eq!(child.job().code, 0);
        let mut state = child.looped.world.forge.state();
        state.changes.get_mut(&prs[1]).expect("pr").state = ChangeState::Merged;
        drop(state);
        let mut table = child.run.table().expect("table");
        table.get_mut("s1").expect("a step").mr = prs.to_vec();
        child.run.save_table(&table).expect("table");
        moves_away(&child);
        let args = ReviewFirstArgs {
            prs: prs.to_vec(),
            clone: vec![child.own.clone()],
            ..child.args()
        };
        let lacks = child.first_by(&args, &[]);
        assert!(lacks.is_err_and(|why| why.contains("fetch it there first")));
        git(
            &child.own,
            &[
                "fetch",
                "-q",
                "origin",
                "+refs/heads/more:refs/remotes/origin/more",
            ],
        );
        let after = child.first_by(&args, &[]).expect("goes on");
        agreed(&after, 1);
        assert_eq!(child.machine.panel.reads().len(), 2);
    }

    /// Acceptance 7: a post that is refused, or whose answer is lost, ends the job with
    /// its paid work kept, and the next one puts each record there once.
    #[test]
    fn an_interrupted_post_is_made_once() {
        for posts in 0..3 {
            for lands in [false, true] {
                let (child, pr) = Child::begun();
                child.found();
                let mut state = child.looped.world.forge.state();
                state.pass_first.insert("post_comment".to_owned(), posts);
                if lands && posts == 0 {
                    state.landed_refusals = 1;
                } else {
                    state.fail_times.insert("post_comment".to_owned(), 3);
                }
                drop(state);
                for _ in 0..5 {
                    let args = ReviewFirstArgs {
                        clone: Vec::new(),
                        pr_text: Vec::new(),
                        in_job: true,
                        ..child.args()
                    };
                    match child.first_by(&args, &[]) {
                        Ok(ended) => assert_eq!(ended.code, 0, "{:?}", ended.lines),
                        Err(why) => assert!(why.contains("on its PR yet"), "{why}"),
                    }
                }
                let first = request(&child.first());
                assert_eq!(child.machine.panel.reads().len(), 4);
                let names = posted(&child, &pr);
                for name in names.iter().filter(|it| !it.starts_with("conversation-")) {
                    let there = names.iter().filter(|it| *it == name).count();
                    assert_eq!(there, 1, "{names:?}");
                }
                moves_away(&child);
                assert_eq!(request(&child.first()).id, first.id);
            }
        }
    }

    /// The operator cancels while the reviewers search: nobody else is called, and nothing
    /// goes to the PR.
    #[test]
    fn a_cancelled_review_calls_and_posts_nothing_more() {
        for kind in KINDS {
            let (child, pr) = Child::begun_on(kind);
            let head = child.head();
            child.finds_nothing("sonnet", &head);
            let mark = child.run.path("cancelled");
            child.machine.panel.answer_by(move |_, stage| {
                fs::write(&mark, "\n").expect("the mark");
                let found = format!("heads: {head}\n{FINDING}");
                Some(marked(&stage.display().to_string(), found))
            });
            let args = ReviewFirstArgs {
                in_job: true,
                ..child.args()
            };
            let job = child.first_by(&args, &[]);
            let why = job.map(drop).expect_err("the job goes on");
            assert_eq!(why, "the operator cancelled the invocation");
            let reads = child.machine.panel.reads();
            let judged = reads.iter().any(|read| read.starts_with("claude "));
            assert!(!judged, "{reads:?}");
            // What is reviewed went there before the calls.
            let inputs = match kind {
                ForgeKind::GitHub => "at:review-1/inputs.json",
                ForgeKind::GitLab => "withheld:at:review-1/inputs.json",
            };
            assert_eq!(posted(&child, &pr), [inputs]);
        }
    }

    /// What follows a claim about security stays off a public PR in any words, up to
    /// what the review left, and the step lands all the same.
    #[test]
    fn what_follows_a_security_claim_stays_off_a_public_pr() {
        const ATTACK: &str = "an attacker steals the credential";
        let finding = FINDING.replace("keep() drops it", ATTACK);
        private_from(Child::new(), [&finding, "it is lost", "open"], false);
        private_from(Child::new(), [FINDING, ATTACK, "open"], false);
        private_from(Child::new(), [FINDING, "it is lost", ATTACK], false);
    }

    /// So does what the review of an issue left that names one for members alone.
    #[test]
    fn what_a_review_of_a_members_issue_left_is_private() {
        let child = Child::on(ForgeKind::GitLab);
        names_issue(&child);
        private_from(child, [FINDING, "it is lost", "open"], false);
    }

    /// The issue of `child` names another of its project, which only members can read.
    fn names_issue(child: &Child) {
        let app = names(child.kind).app;
        let forge = &child.looped.world.forge;
        let other = format!("{app}#9");
        forge.add_issue(&other, "Limits", "Its limits.");
        let mut state = forge.state();
        (state.issues.get_mut(&other).expect("issue")).members_only = true;
        let own = state.issues.get_mut(&format!("{app}#5"));
        let body = &mut own.expect("issue").body;
        *body = format!("{body}\n\nIts limits are in {other}.\n");
        drop(state);
    }

    /// An older defect is told in other words where a project keeps the issues that its
    /// reviewers read to its members.
    #[test]
    fn an_older_defect_gets_other_words_where_issues_are_for_members() {
        for is_open in [false, true] {
            let (child, _) = Child::new().opened(TEXT);
            let mut state = child.looped.world.forge.state();
            let app = state.settings.get_mut(names(child.kind).app);
            app.expect("project").open_issues = is_open;
            drop(state);
            let head = child.head();
            child.says("codex", &format!("heads: {head}\n{FINDING}"));
            child.finds_nothing("sonnet", &head);
            child.both_say(OLDER);
            child.job();
            let after = child.first();
            agreed(&after, 1);
            assert_eq!(has(&after, "word 1 B001: "), !is_open, "{:?}", after.lines);
            assert_eq!(has(&after, "filed\t"), is_open, "{:?}", after.lines);
        }
    }

    /// #10719: where only the loop's folder is lost, the epic's review still reads the words.
    #[test]
    fn what_a_private_review_left_outlasts_the_folder() {
        let judged = "an attacker steals the credential";
        private_from(Child::new(), [FINDING, judged, "open"], true);
    }

    /// `finding`, what the voices say of it, and what a check says of its repair, one of
    /// which is the first to tell of security. The machine keeps the review if it `lasts`.
    fn private_from(child: Child, [finding, judged, checked]: [&str; 3], lasts: bool) {
        let (child, pr) = child.opened(TEXT);
        if lasts {
            outlasts(&child.run);
        }
        child.public();
        let head = child.head();
        child.says("codex", &format!("heads: {head}\n{finding}"));
        child.finds_nothing("sonnet", &head);
        child.both_say(&format!("B001 | repair | severe | src/auth.rs:1: {judged}"));
        assert_eq!(child.job().code, 0);
        let mut repair = request(&child.first());
        for round in 2..=4 {
            let head = child.pushes(&pr, &format!("fn login() {{ keep({round}) }}\n"));
            let mut answer =
                repaired(ITEM, &head).replace("keeps both", &format!("hides door {round}"));
            if round == 4 {
                answer += &repaired("job deploy-north", &head);
            }
            let taken = child.answers(&repair.id, &answer).expect("taken");
            if round == 4 {
                agreed(&taken, 3);
                break;
            }
            child.says(
                "codex",
                &format!("heads: {head}\n## {ITEM}. not done: {checked}\nnew: 0"),
            );
            assert_eq!(child.job().code, 0);
            if round == 3 {
                red_of(&child, &pr, 1, &head, "deploy-north");
            }
            repair = request(&child.first());
        }
        agreed(&child.first(), 3);
        let said = said(&child, &pr);
        assert!(said.contains("Unchecked: job 1 kept private"), "{said}");
        for told in ["attacker", "door 4", "deploy-north"] {
            assert!(!said.contains(told), "{told}: {said}");
        }
        // The review of the whole epic reads the words here, and elsewhere that there are some.
        let left = || {
            let table = child.run.table().expect("table");
            let forge: &dyn RunForge = &*child.looped.world.forge;
            let step = table.get("s1").expect("a step");
            let left = block_on(left_by(forge, &child.run, step)).expect("what is left");
            serde_json::to_string(&left).expect("JSON")
        };
        assert!(left().contains("door 4"), "{}", left());
        assert!(left().contains(r#""id":"kept-private."#), "{}", left());
        // What others read names an item by its id.
        let ids = left();
        let ids = ids.split(r#""id":""#).filter_map(|it| it.split('"').next());
        assert!(!ids.skip(1).any(|it| it.contains("deploy-north")));
        moves_away(&child);
        let there = left();
        assert_eq!(there.contains("door 4"), lasts, "{there}");
        assert_eq!(there.contains("kept private"), !lasts, "{there}");
        assert!(there.contains(r#""id":"kept-private."#), "{there}");
    }

    /// Acceptance 7: what the review says of security isn't on a PR that anyone reads,
    /// and a machine that lacks it names the claim and goes on with nothing.
    #[test]
    fn a_security_claim_stays_off_a_public_pr() {
        let (child, pr) = Child::begun();
        child.public();
        let head = child.head();
        let finding = FINDING.replace("keep() drops it", "an attacker steals the credential");
        child.says("codex", &format!("heads: {head}\n{finding}"));
        child.finds_nothing("sonnet", &head);
        child.both_say(REPAIR);
        assert_eq!(child.job().code, 0);
        request(&child.first());
        let names = posted(&child, &pr);
        assert!(names.iter().any(|it| it.contains("withheld:")), "{names:?}");
        let said = said(&child, &pr);
        assert!(!said.contains("attacker"), "{said}");
        moves_away(&child);
        let refused = child.first_by(&child.args(), &[]);
        let told = refused.map_or_else(|why| why, |it| it.lines.join("\n"));
        assert!(
            told.contains("kept private") && told.contains("B001"),
            "{told}"
        );
        assert_eq!(child.machine.panel.reads().len(), 4);
    }

    /// The reviewers can be given an issue that not everyone who reads the PR can read.
    /// Then the PR has the names of the review's records.
    #[test]
    fn a_pr_shows_a_review_only_of_what_its_readers_can_read() {
        for (kind, public) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, true), (kind, false)])
        {
            let n = names(kind);
            let child = Child::on(kind);
            let forge = &child.looped.world.forge;
            forge.add_project(n.lib);
            let other = format!("{}#9", n.lib);
            forge.add_issue(&other, "Limits", "Its limits.");
            let mut state = forge.state();
            let issue = state.issues.get_mut(&format!("{}#5", n.app));
            let body = &mut issue.expect("issue").body;
            *body = format!("{body}\n\nIts limits are in {other}.\n");
            let settings = state.settings.get_mut(n.lib).expect("project");
            (settings.public_files, settings.public_items) = (public, public);
            drop(state);
            let mut table = child.run.table().expect("table");
            let mut step = table.steps[0].clone();
            (step.name, step.issue) = ("s2".to_owned(), Some(other));
            (step.mr, step.head) = (Vec::new(), Vec::new());
            table.steps.push(step);
            child.run.save_table(&table).expect("table");
            let (child, pr) = child.opened(TEXT);
            child.asked();
            // Nobody knows who reads a group's epic.
            let public = public && kind == ForgeKind::GitHub;
            let said = said(&child, &pr);
            assert_eq!(said.contains("src/auth.rs:1"), public, "{said}");
            assert_eq!(said.contains(r#""branch": "keep""#), public, "{said}");
            let names = posted(&child, &pr);
            let sorted = names.iter().find(|it| it.ends_with("sorted.json"));
            let withheld = sorted.expect("named").starts_with("withheld:");
            assert_eq!(withheld, !public, "{names:?}");
        }
    }

    /// The step can get another issue once its review has read the first one.
    #[test]
    fn a_review_stays_one_of_the_issue_that_it_read() {
        for (kind, public) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, true), (kind, false)])
        {
            let n = names(kind);
            let child = Child::on(kind);
            let forge = child.looped.world.forge.clone();
            forge.add_project(n.lib);
            let first = format!("{}#9", n.lib);
            forge.add_issue(&first, "Limits", "Its limits.");
            let mut state = forge.state();
            let settings = state.settings.get_mut(n.lib).expect("project");
            (settings.public_files, settings.public_items) = (public, public);
            drop(state);
            let gets = |child: &Child, issue: String| {
                let mut table = child.run.table().expect("table");
                table.steps[0].issue = Some(issue);
                child.run.save_table(&table).expect("table");
            };
            gets(&child, first.clone());
            let (child, pr) = child.opened(TEXT);
            gets(&child, format!("{}#5", n.app));
            assert_eq!(
                child_inputs::given(&child.step_dir()),
                Ok(Some(vec![first]))
            );
            child.finds();
            child.both_say(OLDER);
            child.job();
            let after = child.first();
            agreed(&after, 1);
            let public = public && kind == ForgeKind::GitHub;
            let said = said(&child, &pr);
            assert_eq!(said.contains("src/auth.rs:1"), public, "{said}");
            // The session is asked for the words of what is to be filed.
            assert_eq!(has(&after, "word 1 B001: "), !public, "{:?}", after.lines);
        }
    }

    /// Where nobody knows what the reviewers were given, or the project keeps its issues
    /// to its members, the PR names the records alone.
    #[test]
    fn a_pr_shows_no_review_of_what_nobody_knows() {
        for (kind, is_lost) in [
            (ForgeKind::GitHub, true),
            (ForgeKind::GitLab, true),
            (ForgeKind::GitLab, false),
        ] {
            let (child, pr) = Child::on(kind).opened(TEXT);
            if is_lost {
                let list = child.step_dir().join("review-1/inputs/issues");
                fs::remove_file(list).expect("the list");
            } else {
                let app = names(kind).app;
                let mut state = child.looped.world.forge.state();
                let settings = state.settings.get_mut(app).expect("project");
                (settings.public_items, settings.open_issues) = (false, false);
                drop(state);
            }
            let table = child.run.table().expect("table");
            let prs = [pr.clone()];
            let shown = block_on(reads_review(
                &*child.looped.world.forge,
                &child.run,
                (&table.steps[0], &prs),
                &pr,
            ));
            assert_eq!(shown, Ok(false), "{kind:?}, {is_lost}");
        }
    }

    /// A round that is fixed again after its commits are lost keeps what its reviewers
    /// were given: where the issue names others by now, nobody knows it any more.
    #[test]
    fn a_round_fixed_again_is_not_of_other_issues() {
        for kind in KINDS {
            let (child, pr) = Child::on(kind).opened(TEXT);
            let table = child.run.table().expect("table");
            let (step, prs) = (&table.steps[0], [pr.clone()]);
            let given = || child_inputs::given(&child.step_dir()).expect("read");
            let was = given().expect("a list");
            let again = child.step_dir().join("review-1").join(AGAIN);
            fs::write(&again, "").expect("the mark");
            child.first();
            assert!(!again.exists());
            assert_eq!(given(), Some(was));
            let n = names(kind);
            let forge = &child.looped.world.forge;
            let other = format!("{}#99", n.app);
            forge.add_issue(&other, "Limits", "Its limits.\n");
            let issue = step.issue.clone().expect("an issue");
            let mut state = forge.state();
            let issue = state.issues.get_mut(&issue).expect("its issue");
            issue.body = format!("After {other}.\n");
            drop(state);
            // The second time nothing is as the first round was given it either.
            for _ in 0..2 {
                fs::remove_file(child.step_dir().join("context-1.json")).expect("the cache");
                fs::write(&again, "").expect("the mark");
                child.first();
                assert!(!again.exists());
                assert_eq!(given(), None);
            }
            let shown = block_on(reads_review(&**forge, &child.run, (step, &prs), &pr));
            assert_eq!(shown, Ok(false));
        }
    }

    /// A review begins on a PR only where something but the call shows that it is the
    /// step's.
    #[test]
    fn a_review_takes_no_pr_that_only_its_call_names() {
        for kind in KINDS {
            let child = Child::on(kind);
            let pr = child.open(TEXT);
            child.served();
            let args = ReviewFirstArgs {
                prs: vec![pr.clone()],
                ..child.args()
            };
            let why = child.first_by(&args, &[]).map(|it| it.lines);
            let why = why.expect_err("nobody's");
            assert!(why.contains("is not shown to be step s1's"), "{why}");
            assert_eq!(said(&child, &pr), "");
            assert!(!child.step_dir().join("review-1/inputs.json").exists());
            // An owner names the branch for the issue, and the description says so.
            git(&child.own, &["checkout", "-q", "-b", "5-keep"]);
            let mut state = child.looped.world.forge.state();
            let change = state.changes.get_mut(&pr).expect("pr");
            "5-keep".clone_into(&mut change.branch);
            "It was lost. Part of #5.".clone_into(&mut change.description);
            drop(state);
            let first = child.first_by(&args, &[]).expect("begun");
            assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
        }
    }

    /// Nothing is posted on a PR that is another step's.
    #[test]
    fn a_review_takes_no_pr_of_another_step() {
        for kind in KINDS {
            let child = Child::on(kind);
            let pr = child.open(TEXT);
            child.served();
            let mut table = child.run.table().expect("table");
            let mut step = table.steps[0].clone();
            (step.name, step.mr) = ("s2".to_owned(), vec![pr.clone()]);
            step.head = vec![child.head()];
            table.steps[0].mr.clear();
            table.steps[0].head.clear();
            table.steps.push(step);
            child.run.save_table(&table).expect("table");
            let args = ReviewFirstArgs {
                prs: vec![pr.clone()],
                ..child.args()
            };
            let why = child.first_by(&args, &[]).map(|it| it.lines);
            let why = why.expect_err("another's");
            assert!(why.contains("it is step s2's"), "{why}");
            assert_eq!(said(&child, &pr), "");
        }
    }

    /// The review that another step began on a PR says whose it is, before its row does.
    #[test]
    fn a_review_takes_no_pr_that_another_step_reviews() {
        for kind in KINDS {
            let (child, pr) = Child::on(kind).opened(TEXT);
            let steps = child.step_dir();
            let other = steps.with_file_name("s2").join("review-1");
            fs::create_dir_all(&other).expect("a folder");
            fs::rename(
                steps.join("review-1/inputs.json"),
                other.join("inputs.json"),
            )
            .expect("its inputs");
            let mut table = child.run.table().expect("table");
            let mut step = table.steps[0].clone();
            step.name = "s2".to_owned();
            (step.mr, step.head) = (Vec::new(), Vec::new());
            (table.steps[0].mr, table.steps[0].head) = (Vec::new(), Vec::new());
            table.steps.push(step);
            child.run.save_table(&table).expect("table");
            let why = round_inputs::taken(&child.run, "s1", &pr).expect("read");
            assert!(why.is_some_and(|it| it.contains("it is step s2's")));
            assert_eq!(round_inputs::taken(&child.run, "s2", &pr), Ok(None));
        }
    }

    /// What tells that the step repairs a private finding, if anything does.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum Told {
        /// The file with the finding's text.
        File,
        /// The step's issue, where that file is on another machine.
        Issue,
        /// The issue doesn't show the finding at all, so nobody knows.
        Nothing,
        /// It is no private one.
        Public,
    }

    /// The step repairs a finding of the epic's final review.
    pub fn repairs(child: &Child, told: Told) {
        let n = names(child.kind);
        let finding: [Reference; 1] = [format!("{} C1-R1-F1", n.app).parse().expect("a reference")];
        let mut table = child.run.table().expect("table");
        let step = table.get_mut("s1").expect("a step");
        step.note = noted(&step.note, &finding);
        child.run.save_table(&table).expect("table");
        let marker = marker(n.epic, &finding);
        let body = match told {
            Told::File => {
                let file = child.step_dir().join("private-C1-R1-F1.md");
                fs::write(file, "The finding.").expect("the finding");
                marker
            }
            Told::Issue => format!("## Where\n\nKept private.\n\n{marker}\n"),
            Told::Nothing => "Repair it.".to_owned(),
            Told::Public => marker,
        };
        let mut state = child.looped.world.forge.state();
        let issue = state.issues.get_mut(&format!("{}#5", n.app));
        issue.expect("issue").body = body;
        drop(state);
    }

    /// What is said of a private finding's repair tells of it in any words. The review
    /// stays here whole, and the PR has the names of its records, whoever reads it.
    #[test]
    fn the_review_of_a_private_repair_stays_here() {
        for (kind, told) in KINDS.into_iter().flat_map(|kind| {
            [Told::File, Told::Issue, Told::Nothing, Told::Public].map(|told| (kind, told))
        }) {
            // Nobody knows who reads a group's epic.
            let private = told != Told::Public || kind == ForgeKind::GitLab;
            let (child, pr) = Child::begun_on(kind);
            repairs(&child, told);
            let repair = child.asked();
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            child
                .answers(&repair.id, &repaired(ITEM, &head))
                .expect("taken");
            child.checked(&head, ITEM);
            agreed(&child.first(), 2);

            let said = said(&child, &pr);
            for words in ["login", "keeps both", "src/auth.rs:1", "moderate"] {
                assert_ne!(said.contains(words), private, "{told:?} {words}: {said}");
            }
            let names = posted(&child, &pr);
            for name in ["sorted.json", "settlement.json", "repairs-1.json"] {
                let of = |it: &&String| it.ends_with(name);
                let it = names.iter().find(of).expect("named");
                assert_eq!(it.starts_with("withheld:"), private, "{names:?}");
            }

            // Another machine has neither the records nor the finding.
            moves_away(&child);
            for name in fs::read_dir(child.step_dir()).expect("the step") {
                let path = name.expect("a name").path();
                let name = path.file_name().expect("a name").to_string_lossy();
                if name.starts_with("private-") {
                    fs::remove_file(&path).expect("a private file");
                }
            }
            let asked = child.machine.panel.reads().len();
            let there = child.first_by(&child.args(), &[]);
            if private {
                let why = there.map(|it| it.lines).expect_err("no review here");
                assert!(
                    why.contains("only the machine that ran the review"),
                    "{why}"
                );
            } else {
                agreed(&there.expect("goes on"), 2);
            }
            assert_eq!(child.machine.panel.reads().len(), asked);
        }
    }

    /// The epic is another project's: the PR names it by a digest, and the review goes on
    /// from there as it was.
    #[test]
    fn a_pr_elsewhere_names_the_epic_by_a_digest() {
        let (child, pr) = Child::begun_on(ForgeKind::GitLab);
        let n = names(ForgeKind::GitLab);
        outlasts(&child.run);
        let repair = child.asked();
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        (child.answers(&repair.id, &repaired(ITEM, &head))).expect("taken");
        child.checked(&head, ITEM);
        agreed(&child.first(), 2);
        let posted = said(&child, &pr);
        assert!(posted.contains(&epic_mark(n.epic, n.app)), "{posted}");
        assert!(!posted.contains(n.epic), "{posted}");
        // The name of the run's directory begins with the epic's.
        assert!(!posted.contains(&run_slug(n.epic)), "{posted}");
        moves_away(&child);
        let asked = child.machine.panel.reads().len();
        agreed(&child.first(), 2);
        assert_eq!(child.machine.panel.reads().len(), asked);
        assert_eq!(said(&child, &pr), posted);
    }

    /// The step's file says that the review stays here, also when the note names no finding.
    /// A note that is written anew keeps what the step repairs. And where the issue can't be
    /// read, nobody can tell, so its words are withheld.
    #[test]
    fn a_step_stays_private_without_its_note_or_its_issue() {
        let (child, _) = Child::begun();
        repairs(&child, Told::File);
        let forge: &dyn RunForge = &*child.looped.world.forge;
        let epic = child.run.epic();
        let mut table = child.run.table().expect("table");
        table.steps[0].note.clear();
        let is_hidden = |table: &StateTable, run: Option<&Run>| {
            let state = DurableState {
                table: table.clone(),
                ..DurableState::default()
            };
            block_on(Readers::new(forge, &epic).hidden(&state, run)).is("s1")
        };
        let mut state = child.looped.world.forge.state();
        let settings = state.settings.get_mut("a/app").expect("project");
        (settings.public_files, settings.public_items) = (true, true);
        drop(state);
        assert!(is_hidden(&table, Some(&child.run)));
        assert!(!is_hidden(&table, None));

        child.run.save_table(&table).expect("table");
        let table = child.run.table().expect("table");
        assert!(table.steps[0].note.contains("repairs C1-R1-F1"));
        // Without the run's files the issue tells it: this one shows each finding.
        assert!(!is_hidden(&table, None));
        let mut state = child.looped.world.forge.state();
        state.denied.insert("read_issue".to_owned());
        drop(state);
        assert!(is_hidden(&table, None));
    }

    /// Nothing else that the run writes by itself tells of a private finding's repair:
    /// no issue for an older defect beside it, no round file, and no words on the epic.
    #[test]
    fn nothing_else_tells_of_a_private_repair() {
        for (kind, told) in KINDS
            .into_iter()
            .flat_map(|kind| [Told::File, Told::Issue, Told::Public].map(|told| (kind, told)))
        {
            let private = told != Told::Public;
            let (child, pr) = Child::begun_on(kind);
            repairs(&child, told);
            let forge = &child.looped.world.forge;
            let mut state = forge.state();
            let settings = (state.settings.get_mut(names(kind).app)).expect("project");
            (settings.public_files, settings.public_items) = (true, true);
            drop(state);
            let head = child.head();
            child.says("codex", &format!("heads: {head}\n{FINDING}"));
            child.finds_nothing("sonnet", &head);
            child.both_say(OLDER);
            child.job();
            let before = forge.state().issues.len();
            let after = child.first();
            agreed(&after, 1);
            assert_eq!(
                has(&after, "private 1 B001: "),
                private,
                "{:?}",
                after.lines
            );
            let filed = forge.state().issues.len() - before;
            // Nobody knows who reads a group's epic, so the session is asked for its words.
            let asks = !private && kind == ForgeKind::GitLab;
            assert_eq!(has(&after, "word 1 B001: "), asks, "{:?}", after.lines);
            assert_eq!(filed, usize::from(!private && !asks), "{told:?}");

            let forge: &dyn RunForge = &**forge;
            let mut state = DurableState {
                table: child.run.table().expect("table"),
                ..DurableState::default()
            };
            // The rest of the repair is another step for the same issue, without the entry.
            let mut rest = state.table.steps[0].clone();
            "s1-rest".clone_into(&mut rest.name);
            rest.note.clear();
            state.table.steps.push(rest);
            child.run.save_table(&state.table).expect("table");
            let epic = child.run.epic();
            let mut readers = Readers::new(forge, &epic);
            let hidden = block_on(readers.hidden(&state, Some(&child.run)));
            for step in ["s1", "s1-rest"] {
                assert_eq!(hidden.is(step), private, "{told:?} {step}");
            }
            // The epic names no path of what the step landed.
            let landing = Landing {
                pr: pr.clone(),
                step: "s1".to_owned(),
                branch: "main".to_owned(),
                how: How::Unseen,
                reviewed: None,
                head: None,
                before: None,
                last: None,
                sure: Sure::Unknown("unread".to_owned()),
                within: None,
                identity: None,
                undo: None,
                paths: Paths {
                    names: Some(vec!["src/auth.rs".to_owned()]),
                    ..Paths::default()
                },
                text: None,
                left: Vec::new(),
            };
            state.landed = Some(Landed {
                landings: vec![landing],
                ..Landed::default()
            });
            let shown = published(&state, &hidden, &Marks::new("0123".to_owned()));
            let shown = shown.landed.expect("landed");
            assert_eq!(shown.landings[0].paths.names.is_none(), private, "{told:?}");
            // What was left, the epic's review has as private.
            let step = state.table.get("s1-rest").expect("a step");
            let left = block_on(left_by(forge, &child.run, step)).expect("what is left");
            assert_eq!(left.len(), 1, "{left:?}");
            for one in &left {
                assert_eq!(is_kept_private(&one.id), private, "{}", one.id);
            }

            fs::write(child.step_dir().join("findings-7.md"), "## 1. A hole\n").expect("a file");
            let file = ("s1", pr.as_str(), "findings-7.md");
            let put = block_on(round_files::posted(forge, &child.run, file, None));
            let refused = put.is_err_and(|why| why.to_string().contains("private finding"));
            assert_eq!(refused, private, "{told:?}");
        }
    }

    /// Anyone can read the project, and no word of the review reads like security: then
    /// nothing but the finding itself tells that the review is to stay here.
    #[test]
    fn a_public_project_hears_no_word_of_a_private_repair() {
        for kind in KINDS {
            let (child, pr) = Child::begun_on(kind);
            repairs(&child, Told::File);
            child.public();
            let repair = child.asked();
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            child
                .answers(&repair.id, &repaired(ITEM, &head))
                .expect("taken");
            child.checked(&head, ITEM);
            agreed(&child.first(), 2);
            let said = said(&child, &pr);
            for words in ["login", "keeps both", "src/auth.rs:1", "moderate"] {
                assert!(!said.contains(words), "{words}: {said}");
            }
            let names = posted(&child, &pr);
            assert!(
                names
                    .iter()
                    .any(|it| it.starts_with("withheld:") && it.ends_with("sorted.json")),
                "{names:?}"
            );
        }
    }

    /// The reviewer's word on the demanded checks comes with the answer that it gives
    /// anyway: there is no call for it alone.
    #[test]
    fn the_demanded_checks_are_confirmed_beside_the_search() {
        let (child, _) = Child::begun();
        let head = child.head();
        let revisions = child.fixed().revisions();
        TEST_DEMANDS.set(Some(Arc::new(move |_| {
            Ok(Demands {
                lists: vec![("demanded.json".to_owned(), Some("one".to_owned()))],
                words: Vec::new(),
                left: Vec::new(),
                repaired: Vec::new(),
                revisions: revisions.clone(),
            })
        })));
        child.says(
            "codex",
            &format!("heads: {head}\nresult: none\nread: src/auth.rs\nfindings: 0\n## lists. holds: AGENTS.md:1 asks for no other"),
        );
        child.finds_nothing("sonnet", &head);
        child.job();
        agreed(&child.first(), 1);
        assert_eq!(child.machine.panel.reads().len(), 2);
        TEST_DEMANDS.set(None);
    }

    /// A list that was wrong beside the search is corrected, and the reviewer's word on
    /// the new one counts, on another machine too.
    #[test]
    fn a_corrected_list_is_confirmed_once() {
        let (child, _) = Child::begun();
        let head = child.head();
        let revisions = child.fixed().revisions();
        let lists = |digest: &str| {
            let (digest, revisions) = (digest.to_owned(), revisions.clone());
            TEST_DEMANDS.set(Some(Arc::new(move |_| {
                Ok(Demands {
                    lists: vec![("demanded.json".to_owned(), Some(digest.clone()))],
                    words: Vec::new(),
                    left: Vec::new(),
                    repaired: Vec::new(),
                    revisions: revisions.clone(),
                })
            })));
        };
        lists("one");
        child.says(
            "codex",
            &format!("heads: {head}\nresult: none\nread: src/auth.rs\nfindings: 0\n## lists. fails: AGENTS.md:1 asks for one more"),
        );
        child.finds_nothing("sonnet", &head);
        child.job();
        let wrong = child.first();
        assert!(has(&wrong, "blocked "), "{:?}", wrong.lines);
        lists("two");
        assert!(has(&child.first(), "STARTED first-1-"));
        child.says(
            "codex",
            &format!("heads: {head}\n## lists. holds: AGENTS.md:1 asks for no other"),
        );
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 1);
        moves_away(&child);
        agreed(&child.first(), 1);
        assert_eq!(child.machine.panel.reads().len(), 3);
        TEST_DEMANDS.set(None);
    }

    /// What the reviewer says of the demanded checks stands by the same rule as its
    /// claims: on a public PR, what may be about security is only named.
    #[test]
    fn a_word_on_the_demanded_checks_is_named_alone() {
        let (child, pr) = Child::begun();
        child.public();
        let head = child.head();
        let revisions = child.fixed().revisions();
        let lists = |digest: &str| {
            let (digest, revisions) = (digest.to_owned(), revisions.clone());
            TEST_DEMANDS.set(Some(Arc::new(move |_| {
                Ok(Demands {
                    lists: vec![("demanded.json".to_owned(), Some(digest.clone()))],
                    words: Vec::new(),
                    left: Vec::new(),
                    repaired: Vec::new(),
                    revisions: revisions.clone(),
                })
            })));
        };
        lists("one");
        child.says(
            "codex",
            &format!("heads: {head}\nresult: none\nread: src/auth.rs\nfindings: 0\n## lists. fails: an attacker steals the credential"),
        );
        child.finds_nothing("sonnet", &head);
        child.job();
        let wrong = child.first();
        assert!(has(&wrong, "blocked "), "{:?}", wrong.lines);
        let said = said(&child, &pr);
        assert!(!said.contains("attacker"), "{said}");
        let names = posted(&child, &pr);
        assert!(
            (names.iter()).any(|it| it.starts_with("withheld:confirm-")),
            "{names:?}"
        );
        // A later word that holds takes nothing back.
        let place = child.fixed().place;
        let told = || told_in_private(&child.step_dir(), &place).expect("read");
        assert!(told());
        lists("two");
        assert!(has(&child.first(), "STARTED first-1-"));
        child.says(
            "codex",
            &format!("heads: {head}\n## lists. holds: it is there"),
        );
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 1);
        assert!(told());
        let names = posted(&child, &pr);
        let kept = "withheld:at:review-1/confirmed-private.json";
        assert!(names.iter().any(|it| it == kept), "{names:?}");
        TEST_DEMANDS.set(None);
    }

    /// An older defect is filed once when the review has ended, and holds nothing up.
    #[test]
    fn an_older_defect_is_filed_once() {
        let (child, _) = Child::begun();
        let head = child.head();
        child.says("codex", &format!("heads: {head}\n{FINDING}"));
        child.finds_nothing("sonnet", &head);
        child.both_say(OLDER);
        child.job();
        let issues = || child.looped.world.forge.state().issues.len();
        let before = issues();
        let after = child.first();
        agreed(&after, 1);
        assert!(has(&after, "filed\t"), "{:?}", after.lines);
        assert_eq!(issues(), before + 1);
        agreed(&child.first(), 1);
        assert_eq!(issues(), before + 1);
    }

    /// Contract 26: what the owner brings against an item counts too when the voices then
    /// call it older: what is about security goes to no forge.
    #[test]
    fn a_contest_about_security_keeps_its_filing_here() {
        for (fact, is_filed) in [
            ("AGENTS.md:1 wants the second one lost", true),
            ("AGENTS.md:1 lets an attacker steal the credential", false),
        ] {
            let (child, _) = Child::begun();
            let asks = child.asked();
            let answer = format!("## {ITEM}. contested: {fact}\n");
            child.answers(&asks.id, &answer).expect("taken");
            child.both_say(
                "B001 | file | moderate | changed: AGENTS.md:1 is older | AGENTS.md:1 is older",
            );
            assert_eq!(child.job().code, 0);
            let issues = || child.looped.world.forge.state().issues.len();
            let before = issues();
            let after = child.first();
            agreed(&after, 1);
            assert_eq!(
                issues(),
                before + usize::from(is_filed),
                "{:?}",
                after.lines
            );
        }
    }

    /// A step whose review ended with an older defect that isn't filed, and which is done.
    fn done_and_unfiled(kind: ForgeKind) -> (Child, String) {
        let (child, pr) = Child::on(kind).opened(TEXT);
        if kind == ForgeKind::GitLab {
            // The PR doesn't show this review, and the machine keeps it.
            outlasts(&child.run);
        }
        fs::write(child.looped.dir().join("protocol"), "3\n").expect("protocol");
        let root = child.looped.root().display().to_string();
        set_test_var("CLAUDE_PLUGIN_ROOT", &root);
        let forge = &child.looped.world.forge;
        child.finds();
        child.both_say(OLDER);
        let refused = "create_issue".to_owned();
        forge.state().fail_times.insert(refused.clone(), 9);
        child.job();
        agreed(&child.first(), 1);
        forge.state().fail_times.remove(&refused);
        let mut table = child.run.table().expect("table");
        table.get_mut("s1").expect("s1").state = StepState::Done;
        child.run.save_table(&table).expect("table");
        assert_eq!(unfiled(&child), ["s1 1 B001"]);
        (child, pr)
    }

    fn unfiled(child: &Child) -> Vec<String> {
        of_epic::open(&child.run).expect("read")
    }

    fn file_older(child: &Child, more: &[&str]) -> Vec<String> {
        let run = child.run.dir.display().to_string();
        let words = [&["file-older", "--run", &run], more].concat();
        verb(&words).expect("file-older").lines
    }

    const LOST_REVIEW: [&str; 1] = ["s1, whose review isn't here"];

    /// An older defect that wasn't filed when the loop's folder was lost is found on the
    /// step's PR, before the epic can be closed. What a stop left of an earlier look there
    /// is no review.
    #[test]
    fn an_older_defect_outlasts_the_folder() {
        for kind in KINDS {
            let (child, pr) = done_and_unfiled(kind);
            let inputs = child.step_dir().join("review-1/inputs.json");
            let text = fs::read(&inputs).expect("inputs");
            fs::remove_dir_all(child.step_dir()).expect("the folder");
            assert_eq!(unfiled(&child), LOST_REVIEW);
            if kind == ForgeKind::GitHub {
                // Only a part of the review was here.
                fs::create_dir_all(child.step_dir().join("review-1")).expect("a round");
                fs::write(&inputs, text).expect("inputs");
            } else {
                fs::create_dir_all(child.step_dir().join("review-2")).expect("a round");
            }
            // One of its PRs is there no more.
            let mut table = child.run.table().expect("table");
            let gone = format!("{pr}999");
            let step = table.get_mut("s1").expect("s1");
            step.mr.insert(0, gone);
            step.head.insert(0, step.head[0].clone());
            child.run.save_table(&table).expect("table");
            assert_eq!(unfiled(&child), LOST_REVIEW);
            let told = file_older(&child, &[]);
            // Nobody here knows what its reviewers read.
            assert!(told[0].starts_with("s1 word 1 B001: "), "{told:?}");
            assert_eq!(unfiled(&child), ["s1 1 B001"]);
        }
    }

    /// A PR that can't be read now is asked again, and fails no other step's filings.
    #[test]
    fn a_review_that_cannot_be_read_now_is_asked_for_again() {
        let (child, _) = done_and_unfiled(ForgeKind::GitHub);
        fs::remove_dir_all(child.step_dir()).expect("the folder");
        let forge = &child.looped.world.forge;
        // Whether its PR was deleted, or can't be read now, the forge doesn't say.
        forge.script_refusal("comments", FailureKind::NotFound, "404 Not Found");
        let told = file_older(&child, &[]);
        assert!(told[0].starts_with("s1 failed "), "{told:?}");
        assert_eq!(unfiled(&child), LOST_REVIEW);
        forge.state().failing.insert("comments".to_owned());
        let told = file_older(&child, &[]);
        assert!(told[0].starts_with("s1 failed "), "{told:?}");
        let waits = older_waiting(&child.step_dir()).expect("waits");
        assert!(waits[0].starts_with("failed "), "{waits:?}");
        assert_eq!(unfiled(&child), LOST_REVIEW);
        forge.state().failing.clear();
        file_older(&child, &["--step", "s1"]);
        assert_eq!(unfiled(&child), ["s1 1 B001"]);
    }

    /// The operator says that the PR was deleted. Then it holds the end no more, in no later
    /// session either, and the end names what was lost.
    #[test]
    fn a_deleted_pr_holds_the_end_only_until_the_operator_says_so() {
        let (mut child, pr) = done_and_unfiled(ForgeKind::GitHub);
        fs::remove_dir_all(child.step_dir()).expect("the folder");
        let answer = |question: &str, words: &str| {
            let pace = Pace::fake(0);
            record_answer(&child.looped.dir(), question, words, None, &pace).expect("recorded");
        };
        let waits = || child.run.waiting().expect("the questions");
        child.looped.world.forge.state().changes.remove(&pr);
        for _ in 0..2 {
            let told = file_older(&child, &[]);
            assert!(told[0].contains(" asks the operator"), "{told:?}");
            assert_eq!(unfiled(&child), LOST_REVIEW);
            assert!(waits().len() == 1 && waits()[0].why.contains(&pr));
            assert!(deciding::is_at_wall(&waits()[0].why), "nobody else decides");
        }
        let question = waits()[0].reference.clone();
        answer(&question, "I don't know");
        file_older(&child, &[]);
        assert_eq!(unfiled(&child), LOST_REVIEW);
        let run = child.run.dir.display().to_string();
        verb(&["waiting-settle", "--run", &run, "--reference", &question]).expect("settled");
        file_older(&child, &[]);
        let question = waits()[0].reference.clone();
        answer(&question, "Deleted.");
        // Settled first, the answer would be used up and do nothing.
        let settle = || verb(&["waiting-settle", "--run", &run, "--reference", &question]);
        let refused = settle().expect_err("not taken yet");
        assert!(refused.contains("file-older --step s1"), "{refused}");
        assert_eq!(file_older(&child, &["--step", "s1"]), [""; 0]);
        settle().expect("settled");
        for _ in 0..2 {
            assert_eq!(unfiled(&child), [""; 0]);
            assert_eq!(older_waiting(&child.step_dir()), Ok(Vec::new()));
            let told = "what the review of step s1 sent (its pull request was deleted)";
            assert_eq!(of_epic::withheld(&child.run), Ok(vec![told.to_owned()]));
            // The test's loop itself is of protocol 2.
            let protocol = child.looped.dir().join("protocol");
            fs::write(&protocol, "2\n").expect("protocol");
            child.next_session();
            fs::write(&protocol, "3\n").expect("protocol");
        }
    }

    /// A review that ended and is whole nowhere holds nothing up, and the end says so.
    #[test]
    fn a_review_that_is_lost_is_told() {
        let (child, pr) = done_and_unfiled(ForgeKind::GitHub);
        fs::remove_dir_all(child.step_dir()).expect("the folder");
        let forge = &child.looped.world.forge;
        if let Some(there) = forge.state().changes.get_mut(&pr) {
            there.comments.clear();
        }
        assert_eq!(file_older(&child, &[]), [""; 0]);
        assert_eq!(unfiled(&child), [""; 0]);
        let told = "what the review of step s1 sent (it is whole neither here nor on its PR)";
        assert_eq!(of_epic::withheld(&child.run), Ok(vec![told.to_owned()]));
    }

    /// A step that was dropped before its review ended: neither a PR that is gone nor what
    /// a stop left of the review holds the end.
    #[test]
    fn a_dropped_review_holds_nothing() {
        let (child, pr) = done_and_unfiled(ForgeKind::GitHub);
        fs::remove_dir_all(child.step_dir()).expect("the folder");
        fs::create_dir_all(child.step_dir().join("review-2")).expect("a round");
        let mut table = child.run.table().expect("table");
        table.get_mut("s1").expect("s1").note = "-".to_owned();
        child.run.save_table(&table).expect("table");
        child.looped.world.forge.state().changes.remove(&pr);
        assert_eq!(unfiled(&child), LOST_REVIEW);
        assert_eq!(file_older(&child, &[]), [""; 0]);
        assert_eq!(unfiled(&child), [""; 0]);
    }

    /// An issue that somebody deleted isn't counted as filed: the end names it.
    #[test]
    fn a_filed_issue_that_is_gone_is_told_at_the_end() {
        let (child, _) = done_and_unfiled(ForgeKind::GitHub);
        let filed = file_older(&child, &[]);
        let issue = filed[0].split('\t').nth(1).expect("an issue");
        assert_eq!(of_epic::withheld(&child.run), Ok(Vec::new()));
        child.looped.world.forge.state().issues.remove(issue);
        for _ in 0..2 {
            let told = file_older(&child, &["--step", "s1"]);
            assert_eq!(told, [format!("gone 1 B001 {issue}")]);
        }
        let all = of_epic::withheld(&child.run).expect("read");
        assert!(
            all.len() == 1 && all[0].ends_with("(its issue was deleted or moved)"),
            "{all:?}"
        );
        assert_eq!(unfiled(&child), [""; 0]);
    }

    /// A PR without a review is asked once.
    #[test]
    fn a_step_without_a_review_is_looked_for_once() {
        let (child, _) = Child::begun();
        fs::write(child.looped.dir().join("protocol"), "3\n").expect("protocol");
        let root = child.looped.root().display().to_string();
        set_test_var("CLAUDE_PLUGIN_ROOT", &root);
        fs::remove_dir_all(child.step_dir()).expect("the folder");
        let mut table = child.run.table().expect("table");
        table.get_mut("s1").expect("s1").state = StepState::Done;
        child.run.save_table(&table).expect("table");
        assert_eq!(unfiled(&child), LOST_REVIEW);
        assert_eq!(file_older(&child, &[]), [""; 0]);
        assert_eq!(unfiled(&child), [""; 0]);
        assert_eq!(of_epic::withheld(&child.run), Ok(Vec::new()));
    }

    /// The session's answer to a step's filing that waits goes by the command that the
    /// `session` command prints.
    #[test]
    fn file_older_takes_the_answer_for_a_step() {
        for kind in KINDS {
            let (child, _) = Child::begun_on(kind);
            // The loop as the command itself finds it.
            fs::write(child.looped.dir().join("protocol"), "3\n").expect("protocol");
            let root = child.looped.root().display().to_string();
            set_test_var("CLAUDE_PLUGIN_ROOT", &root);
            let head = child.head();
            let forge = &child.looped.world.forge;
            let like = format!("{}#8", names(kind).app);
            forge.add_issue(&like, "The login is slow", "See src/auth.rs.");
            child.says("codex", &format!("heads: {head}\n{FINDING}"));
            child.finds_nothing("sonnet", &head);
            child.both_say(OLDER);
            child.job();
            let before = forge.state().issues.len();
            let after = child.first();
            agreed(&after, 1);
            assert!(has(&after, "look 1 B001"), "{:?}", after.lines);
            let run = child.run.dir.display().to_string();
            let own = ["file-older", "--run", &run, "--step", "s1"];
            let waits = verb(&own).expect("file-older").lines;
            assert_eq!(waits, older_waiting(&child.step_dir()).expect("waits"));
            assert!(
                waits[1].starts_with(&format!("maybe 1 B001 {like} ")),
                "{waits:?}"
            );
            assert_eq!(forge.state().issues.len(), before);

            let file = child.own.with_file_name("looked.md");
            let looked = [&own[..], &["--looked", file.to_str().expect("a path")]].concat();
            fs::write(&file, "## 1 B009\nat: a/app#8\n").expect("looked");
            let why = verb(&looked).expect_err("no such claim");
            assert!(why.contains("sends no such defect"), "{why}");
            let mut answer = format!("## 1 B001\nat: {like}\n");
            // Nobody knows who reads a group's epic, so the issue has the session's words.
            if kind == ForgeKind::GitLab {
                let words = "title: a login drops its key\nfailure: a login drops its key\nevidence: code g~app@main/src/auth.rs:1: it returns early\n";
                answer.push_str(words);
            }
            fs::write(&file, answer).expect("looked");
            let filed = verb(&looked).expect("filed").lines;
            assert!(
                filed.len() == 1 && filed[0].starts_with("filed\t"),
                "{filed:?}"
            );
            assert_eq!(forge.state().issues.len(), before + 1);
            assert_eq!(older_waiting(&child.step_dir()), Ok(Vec::new()));
            let kept = verb(&own).expect("file-older").lines;
            assert!(
                kept.len() == 1 && kept[0].starts_with("kept 1 B001 "),
                "{kept:?}"
            );
            assert_eq!(forge.state().issues.len(), before + 1);
        }
    }

    /// Contract 11: a check that the repository demands before the push fails on what a
    /// clean search read. Its repair, which the first push has already, is still checked.
    #[test]
    fn a_repair_before_the_first_push_is_checked() {
        let child = Child::new();
        let reviewed = child.head();
        child.first();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &reviewed);
        }
        child.job();
        lint_fails(&child.step_dir(), &[("", &reviewed)]);
        write(&child.own, "src/auth.rs", "fn login() { keep_both() }\n");
        commit(&child.own, "Repair it");
        let pr = child.open(TEXT);
        child.served();
        child.listed(&pr);
        let asks = child.first();
        assert!(!has(&asks, "agreed "), "{:?}", asks.lines);
        let repair = request(&asks);
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains("## job make lint"), "{text}");
        let head = child.head();
        let answer = repaired("job make lint", &head);
        child.answers(&repair.id, &answer).expect("taken");
        child.checked(&head, "job make lint");
        agreed(&child.first(), 2);
    }

    /// #9738: a demanded check fails before the first push, beside a search that found
    /// something. Once the PR is open the owner is given both, and repairs both.
    #[test]
    fn findings_beside_a_failed_first_check_reach_the_owner() {
        let child = Child::new();
        let reviewed = child.head();
        child.first();
        child.found();
        child.job();
        lint_fails(&child.step_dir(), &[("", &reviewed)]);
        let pr = child.open(TEXT);
        child.served();
        child.listed(&pr);
        // It has waited for the PR, and goes on with the verdicts.
        assert!(has(&child.first(), "STARTED first-1-"));
        assert_eq!(child.job().code, 0);
        let repair = request(&child.first());
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains("The login is dropped"), "{text}");
        for due in [ITEM, "## job make lint"] {
            assert!(text.contains(due), "{due}: {text}");
        }
        write(&child.own, "src/auth.rs", "fn login() { keep_both() }\n");
        commit(&child.own, "Repair it");
        let head = child.head();
        let alone = child.answers(&repair.id, &repaired(ITEM, &head));
        assert!(alone.expect_err("one of two").contains("job make lint"));
    }
}
