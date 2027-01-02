#[cfg(test)]
mod review_engine_searching_tests {
    use super::super::{
        call::{CallId, Duty},
        claims::{Group, Outcome, Sorting},
        conversation::{Began, Launch, RunsOn},
        evidence::Findings,
        panel::{Panel, ROLES, Right, Setup, Specialty},
        searching::{A_CLONE, Material, Search, Task, Texts, collect, declines, form, read_answer},
        settled::Said,
        subject::{Assignment, Commit, Party, Place, Revision, Unit},
        verdict::{Grade, Side, Verdict},
    };

    use crate::implement_epic::{
        brief::child_scope,
        cost::prices::Billing,
        panel_answer::{CLOSE, OPEN},
    };

    const CHANGE: &str = "Judge against:";
    const BUGS: &str = "Find as many real bugs as you can";
    const ALONE: &str = "Leave unrelated bugs to others unless you've already found one";
    const ALL_RULES: &str = "You answer for all of the repository's rules.";

    fn call(reviewer: &str) -> CallId {
        let role = ROLES.iter().find(|role| role.id == reviewer);
        let stands_for = role.and_then(|role| role.covers);
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: if reviewer.starts_with("epic") {
                    Unit::Epic { cycle: 1 }
                } else {
                    Unit::Child {
                        step: "7b".to_owned(),
                    }
                },
                round: 1,
            },
            reviewer: Party::new(reviewer).expect("party"),
            stands_for: stands_for.map(|role| Party::new(role).expect("party")),
            assignment: Assignment::new("whole").expect("assignment"),
            duty: Duty::Search,
            part: 1,
            attempt: 1,
        }
    }

    fn revisions() -> Vec<Revision> {
        vec![Revision {
            of: "acme/widgets#12".to_owned(),
            base: Commit::new(&"a".repeat(40)).expect("commit"),
            head: Commit::new(&"b".repeat(40)).expect("commit"),
        }]
    }

    fn brief(call: &CallId, rules: &[(String, String)], scope: &str) -> String {
        brief_on(setup(), call, rules, scope)
    }

    fn brief_on(setup: Setup, call: &CallId, rules: &[(String, String)], scope: &str) -> String {
        let files = [("issue.md".to_owned(), "the issue".to_owned())];
        let material = Material {
            scope,
            files: &files,
            rules,
            rule_lists: "",
            revisions: &revisions(),
            holds: A_CLONE,
            owes: &[],
        };
        let launch = Launch {
            runs_on: RunsOn {
                setup,
                account: "own".to_owned(),
                billing: Billing::Metered,
            },
            resume: None,
            began: Began::First,
            unseen: Vec::new(),
        };
        let staged = Texts::of(call)
            .expect("texts")
            .files(&material, &launch, None);
        assert_eq!(staged.len(), 2 + rules.len());
        staged[0].1.clone()
    }

    fn rules() -> Vec<(String, String)> {
        vec![("AGENTS.md".to_owned(), "Write no global.".to_owned())]
    }

    /// #9558: a reviewer judges apart from the owner, and is told where both are
    /// assigned one model.
    #[test]
    fn a_reviewer_on_the_owners_model_is_told_so() {
        let call = call("child-proposer");
        let on = |model: &str| {
            let model = model.to_owned();
            let setup = Setup { model, ..setup() };
            brief_on(setup, &call, &rules(), "x")
        };
        let owner = super::super::panel::Panel::shipped().expect("the table");
        let owner = owner.hosted(super::super::panel::HostRole::Owner);
        let same = on(&owner.expect("a row").setup.model);
        let other = on("claude-sonnet-5-6");
        for brief in [&same, &other] {
            assert!(brief.contains("You judge apart from whoever wrote the change"));
        }
        assert!(same.contains("the same model as you"), "{same}");
        assert!(!other.contains("the same model as you"), "{other}");
    }

    /// Acceptance 1: every role's search, focus and duty for the rules, by the
    /// role alone.
    #[test]
    fn a_roles_brief_holds_its_whole_task() {
        for role in ROLES.iter().filter(|role| role.may(Right::Propose)) {
            let call = call(role.id);
            let brief = brief(&call, &rules(), "What the epic landed.");
            let own = role.id.starts_with("child-generic");
            assert_eq!(brief.contains(CHANGE), own, "{}", role.id);
            assert_eq!(brief.contains(BUGS), !own, "{}", role.id);
            assert_eq!(brief.contains(ALL_RULES), role.answers_for_rules());
            assert!(brief.contains("What the epic landed."), "the scope's slot");
            let focuses = [
                (
                    Specialty::Requirements,
                    "Focus on behavior.",
                    "a rename reaches prose",
                ),
                (
                    Specialty::Data,
                    "Focus on interfaces",
                    "multibyte text included",
                ),
                (Specialty::State, "Focus on state", "refusals come before"),
                (
                    Specialty::Security,
                    "Focus on security.",
                    "untrusted text is escaped",
                ),
                (Specialty::Tests, "Focus on tests", "each test can fail"),
            ];
            for (focus, text, reminder) in focuses {
                let has = role.specialty.is_none_or(|own| own == focus);
                assert_eq!(brief.contains(text), has, "{} {text}", role.id);
                assert_eq!(brief.contains(reminder), has, "{} {reminder}", role.id);
            }
            assert_eq!(brief.contains(ALONE), role.specialty.is_some());
            let generic = role.specialty.is_none();
            assert_eq!(brief.contains("a second implementation"), generic);
            // The search comes before the sweep.
            let search = brief.find(if own { CHANGE } else { BUGS });
            assert!(search < brief.find("Focus on"), "{}", role.id);
            assert!(brief.contains("Give no severity"));
            assert!(!form(&revisions(), false).contains("severity"));
        }
        let peer = Task::of(&call("epic-peer")).expect_err("it proposes nothing");
        assert!(peer.contains("epic-peer makes no search"), "{peer}");
    }

    /// Acceptance 1: the leaf's search text is the one that is sent.
    #[test]
    fn the_original_search_stays_with_the_childs_first_reviewer() {
        let of = |id: &str| Task::of(&call(id)).expect("task").search;
        assert_eq!(of("child-generic"), Search::Change);
        assert_eq!(of("child-generic-substitute"), Search::Change);
        assert_eq!(of("child-proposer"), Search::Bugs);
        assert_eq!(of("epic-generic"), Search::Bugs);
        let texts = |id: &str| Texts::of(&call(id)).expect("texts").version();
        assert_eq!(texts("child-generic"), texts("child-generic-substitute"));
        assert_ne!(texts("child-generic"), texts("child-proposer"));
    }

    /// Acceptance 1: the scope of a child, filled whole, in both finders' briefs.
    #[test]
    fn a_childs_scope_names_its_requirements() {
        let scope = child_scope("7b", "acme/widgets#1", "acme/widgets#7");
        assert!(scope.contains("step 7b of epic acme/widgets#1"));
        assert!(!scope.contains("{{") && !scope.contains("**Consumer**"));
        for id in ["child-generic", "child-proposer"] {
            let brief = brief(&call(id), &rules(), &scope);
            for part in [
                "implements issue acme/widgets#7",
                "the acceptance criteria of the issue",
                "the decisions that apply to it",
                "the behavior that the change itself promises",
                "- `issue.md`",
            ] {
                assert!(brief.contains(part), "{id}: {part}");
            }
        }
    }

    /// Acceptance 5.
    #[test]
    fn the_rule_files_are_named_and_missing_ones_leave_no_part() {
        for id in ["child-generic", "child-proposer", "epic-data"] {
            let with = brief(&call(id), &rules(), "x");
            assert!(with.contains("## The rules\n") && with.contains("- `rules/AGENTS.md`"));
            let without = brief(&call(id), &[], "x");
            assert!(!without.contains("## The rules\n") && !without.contains("rules/"));
        }
    }

    fn setup() -> Setup {
        let panel = Panel::shipped().expect("panel");
        let id = Party::new("child-proposer").expect("party");
        panel.reviewer(&id).expect("reviewer").setup.clone()
    }

    fn read(call: &CallId, before: u32, body: &str) -> Result<Findings, String> {
        read_on(&setup(), call, before, body)
    }

    fn read_on(setup: &Setup, call: &CallId, before: u32, body: &str) -> Result<Findings, String> {
        let head = "b".repeat(40);
        let answer = format!(
            "Done.\n<<<IMPLEMENT-EPIC-ANSWER\nheads: {head}\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n"
        );
        read_answer((call, setup, "v"), (&revisions(), &[]), before, &answer)
            .map_err(|fault| fault.to_string())
    }

    fn finding(number: usize) -> String {
        format!(
            "### {number}. defect {number}\nat: src/a.rs:{number}\nSituation: a cut file\nExpected: a refusal\nActual: it reads as empty\nRules: none\nAssumption: no guard above\nRepair: refuse it\n"
        )
    }

    fn many(count: usize) -> String {
        let all: String = (1..=count).map(finding).collect();
        format!("{all}read: src/a.rs, src/b.rs\nfindings: {count}")
    }

    /// Acceptance 1 and 2: a role on any other model is asked the same, and the
    /// same answer gives the judge the same claims.
    #[test]
    fn another_model_in_a_role_changes_nothing() {
        let setups = Panel::shipped().expect("panel").setups();
        assert!(setups.len() > 1);
        for role in ROLES.iter().filter(|role| role.may(Right::Propose)) {
            let call = call(role.id);
            let results = setups.iter().map(|setup| {
                let found = read_on(setup, &call, 0, &many(2)).expect(role.id);
                assert_eq!(found.setup, *setup);
                let round = (&call.place, &revisions()[..]);
                let mut claims = collect(round, &[found], Vec::new(), &[]).expect("claims");
                // They name the answer, which is of its setup.
                for claim in &mut claims.claims {
                    assert_eq!(std::mem::take(&mut claim.from).len(), 1);
                }
                let brief = brief_on(setup.clone(), &call, &rules(), "x");
                // Alone the one that shares the owner's model is told of that (#9558).
                let told = brief
                    .lines()
                    .find(|line| line.contains("the same model as you"));
                let alike = told.map_or_else(
                    || brief.clone(),
                    |told| {
                        let (own, more) = told.split_once(" They are assigned").expect("it");
                        let (_, rest) = more.split_once("right to you too.").expect("its end");
                        brief.replace(told, &format!("{own}{rest}"))
                    },
                );
                (alike, claims)
            });
            let results: Vec<_> = results.collect();
            assert!(results.iter().all(|one| *one == results[0]), "{}", role.id);
        }
    }

    /// Acceptance 2: any number, from every finder.
    #[test]
    fn every_finder_may_report_any_number() {
        for role in ROLES.iter().filter(|role| role.may(Right::Propose)) {
            for count in [6, 12] {
                let found = read(&call(role.id), 3, &many(count)).expect(role.id);
                assert_eq!(found.findings.len(), count);
                // The numbers go on from the rounds before.
                assert_eq!(found.findings[0].number, 4);
                assert_eq!(found.read, ["src/a.rs", "src/b.rs"]);
                assert!(
                    found.findings[0]
                        .text
                        .contains("Assumption: no guard above")
                );
            }
        }
    }

    /// What says that a part is declined, in whichever dress, and what doesn't.
    #[test]
    fn a_declined_part_is_told_from_none() {
        let marked = |body: &str| format!("words\n{OPEN}\nheads: x\n{body}\n{CLOSE}\n");
        for body in [
            "declined: a part",
            "**Declined:** no access, by policy",
            "- declined: none of the private files is examined",
            "declined:\n- a part",
            "* declined: examining authentication",
            "__declined__: a part",
            "\u{2022} declined: a part",
            "*\u{a0}declined: a part",
            "read: a.rs\n  * **declined:** no review of authentication\nfindings: 0",
        ] {
            assert!(declines(&marked(body)), "{body}");
            assert!(
                declines(&format!("```text\n{}```\n", marked(body))),
                "{body}"
            );
            assert!(declines(body), "{body}");
        }
        for body in [
            "declined: none",
            "declined: Nothing.",
            "**Declined:** none",
            "**Declined**: None.",
            "> declined: a part",
            "\u{ab}declined: a part\u{bb}",
            "```\ndeclined: a part\n```",
        ] {
            assert!(!declines(&marked(body)), "{body}");
        }
        assert!(!declines(&format!(
            "declined: a thing\n{}",
            marked("result: none")
        )));
    }

    /// Acceptance 2: only an explicit clean answer is one.
    #[test]
    fn who_read_nothing_reviewed_nothing() {
        let generic = call("child-generic");
        for none in [
            "none",
            "None: the clone is empty",
            "`none`",
            "nothing",
            "n/a",
            "none, checkout unavailable",
            "None of the files, src/a.rs was locked",
            "0 files",
            "0 of 3 files, src/a.rs",
            "checkout unavailable",
            "unavailable",
            "I could not open src/a.rs",
            "src/a.rs can\u{2019}t be opened",
            "src/a.rs: No such file or directory",
            "src/a.rs (permission denied)",
            "src/a.rs wasn't opened",
            "could not open src/a.rs, src/b.rs",
            "checkout unavailable (sandbox, EPERM)",
            "rules/AGENTS.md, checkout unavailable",
            "\n  unread: src/a.rs",
            "src/a.rs (unreadable), src/b.rs can't be opened",
        ] {
            let why = read(
                &generic,
                0,
                &format!("result: none\nread: {none}\nfindings: 0"),
            );
            let why = why.expect_err(none);
            assert!(why.contains("names no file"), "{none}: {why}");
        }
        let why = read(
            &generic,
            0,
            "unread: the clone is empty\nresult: none\nread: a.rs\nfindings: 0",
        );
        assert!(why.expect_err("unread").contains("could not read"));
        for body in [
            "result: none\nread: a.rs\nunread: src/b.rs, the clone is cut\nfindings: 0",
            "result: none\nread:\n- a.rs\n- **unread:** the rest\nfindings: 0",
        ] {
            let why = read(&generic, 0, body).expect_err(body);
            assert!(why.contains("could not read"), "{body}: {why}");
        }
        for some in [
            "Makefile",
            "the supplied diff, ../since.patch",
            "src/a.rs (lines 1-90), src/b.rs could not be opened",
            "src/not found/a.rs, src/b.rs",
            "src/a.rs (not needed whole)",
            "src/a.rs (not read whole)",
            "src/a.rs (error handling)",
            "src/a.rs, src/b.rs, the rest of the repository was not read",
            "Makefile (deleted)",
            "src/a.rs, CI logs unavailable, used no network",
        ] {
            let found = read(
                &generic,
                0,
                &format!("result: none\nread: {some}\nfindings: 0"),
            );
            assert!(found.is_ok(), "{some}: {found:?}");
        }
        let some = read(
            &generic,
            0,
            "result: none\nread: none.rs, no/a.rs\nfindings: 0",
        );
        assert!(some.is_ok(), "{some:?}");
    }

    #[test]
    fn a_clean_answer_says_so() {
        let call = call("child-proposer");
        let clean = read(&call, 0, "result: none\nread: src/a.rs\nfindings: 0").expect("clean");
        assert_eq!(clean.findings.len(), 0);
        for (body, why) in [
            ("read: src/a.rs\nfindings: 0", "no `result: none`"),
            ("result: none\nfindings: 0", "no `read:` line"),
            ("result: none\nread:\nfindings: 0", "names no file"),
            ("result: none\nread: a", "`findings: <count>`"),
            ("result: none\nread: a\nfindings: 1", "differs from the 0"),
            (
                "None found.\nread: a\nfindings: 0",
                "before the first finding",
            ),
        ] {
            let told = read(&call, 0, body).expect_err(body);
            assert!(told.contains(why), "{body}: {told}");
        }
        let beside = format!("result: none\n{}", many(1));
        assert!(read(&call, 0, &beside).is_err_and(|why| why.contains("beside")));
        assert!(read(&call, 0, "").is_err());
        let gone = read_answer(
            (&call, &setup(), "v"),
            (&revisions(), &[]),
            0,
            "I found nothing.",
        );
        assert!(gone.is_err_and(|why| why.to_string().contains("no markers")));
    }

    /// Acceptance 3: what a finding lacks is said by its number.
    #[test]
    fn a_finding_without_a_place_or_a_failure_is_refused_by_name() {
        let call = call("child-proposer");
        let two = many(2);
        for (from, to, why) in [
            ("at: src/a.rs:2\n", "", "finding 2 names no place"),
            ("at: src/a.rs:2\n", "at:\n", "finding 2 names no place"),
            (
                "2\nSituation: a cut file\n",
                "2\nSituation:\n",
                "finding 2 has no `Situation:`",
            ),
            ("### 2.", "### 3.", "`### 2. <title>`"),
            ("### 2. defect 2", "### 2. ", "`### 2. <title>`"),
        ] {
            let told = read(&call, 0, &two.replace(from, to)).expect_err(to);
            assert!(told.contains(why), "{to}: {told}");
        }
        let bare = "### 1. it is bad\nat: src/a.rs:1\nI don't like it.\nread: a\nfindings: 1";
        let told = read(&call, 0, bare).expect_err("no failure");
        assert!(told.contains("finding 1 has no `Situation:`, `Expected:`, `Actual:`"));
    }

    /// Item 6: only a label's own stress goes, and a blank line changes nothing.
    #[test]
    fn a_findings_words_stay_as_they_were_written() {
        let body = "### 1. a leak\n\nat: src/**/a.rs:3\n\n**older**: `2**32` was there\n\nSituation: src/**/*.rs\n**Expected:** a **strong** one\nActual: x ** 2 ** 3\nAssumption: none\nRepair: z\nread: a\nfindings: 1";
        let found = read(&call("epic-data"), 0, body).expect("read");
        let one = &found.findings[0];
        assert_eq!(one.at, "src/**/a.rs:3");
        assert_eq!(one.older.as_deref(), Some("`2**32` was there"));
        assert_eq!(
            one.text,
            "Situation: src/**/*.rs\nExpected: a **strong** one\nActual: x ** 2 ** 3\nAssumption: none\nRepair: z"
        );
    }

    /// What models make of the form, and still say what is asked.
    #[test]
    fn stressed_labels_and_parts_of_several_lines_are_read() {
        let body = "### 1. a leak\n**at:** `src/a.rs:3`\n- older: the base has it\n**Situation:** x\n```text\n### 9. no heading\nread: nothing\n```\nExpected:\n- a refusal\nActual: y\nAssumption: none\nRepair: z\n\nread:\n- `src/a.rs`\n- src/b.rs\nfindings: 1";
        let found = read(&call("epic-data"), 0, body).expect("read");
        let one = &found.findings[0];
        assert_eq!(
            (one.at.as_str(), one.title.as_str()),
            ("src/a.rs:3", "a leak")
        );
        assert_eq!(one.older.as_deref(), Some("the base has it"));
        assert!(
            one.text
                .starts_with("Situation: x\n```text\n### 9. no heading")
        );
        assert_eq!(found.read, ["src/a.rs", "src/b.rs"]);
    }

    /// Acceptance 6: the form that a brief shows is one that its reader takes.
    #[test]
    fn the_form_shown_is_the_form_read() {
        let call = call("child-proposer");
        let shown = form(&revisions(), false);
        let read =
            read_answer((&call, &setup(), "v"), (&revisions(), &[]), 0, &shown).expect("read");
        assert_eq!(read.findings.len(), 1);
        assert!(brief(&call, &[], "x").contains(&shown));
    }

    /// A finder may give the parts in another order. What fails is told from them by their
    /// names, so another failure at the same place is no known claim, and no part of the
    /// repair that is named.
    #[test]
    fn the_parts_of_a_finding_have_one_order() {
        let finder = call("child-generic");
        let of = |title: &str, fails: &str| {
            format!(
                "### 1. {title}\nat: src/a.rs:3\nRepair: refuse it\nin both\nAssumption: none\nRules: none\nActual: {fails}\n\nSituation: a cut file\nExpected: a refusal\nread: src/a.rs\nfindings: 1"
            )
        };
        let one = read(&finder, 0, &of("a leak", "it reads as empty")).expect("one");
        assert_eq!(
            one.findings[0].text,
            "Situation: a cut file\nExpected: a refusal\nActual: it reads as empty\n\nRules: none\nAssumption: none\nRepair: refuse it\nin both"
        );
        let place = finder.place.clone();
        let mut first = collect((&place, &revisions()), &[one], Vec::new(), &[]).expect("claims");
        let said = |voice: &str| Said {
            by: Party::new(voice).expect("party"),
            exchange: 0,
            verdict: Verdict {
                claim: first.claims[0].id.clone(),
                side: Side::Leave,
                grade: Grade::Slight,
                why: "src/a.rs:2 stops it".to_owned(),
                changed: None,
            },
        };
        let outcome = Outcome {
            side: Side::Leave,
            said: vec![said("child-generic"), said("child-peer")],
            joined: Vec::new(),
            private: false,
        };
        let claims = vec![first.claims[0].id.clone()];
        first.sorting = Sorting::Ended {
            calls: Vec::new(),
            groups: vec![Group { claims, outcome }],
        };
        let mut later = finder;
        later.place.round = 2;
        for (fails, known) in [("it reads as empty", 1), ("it is deleted", 0)] {
            let two = read(&later, 1, &of("another", fails)).expect("two");
            let of = (&later.place, &revisions()[..]);
            let before = std::slice::from_ref(&first);
            let second = collect(of, &[two], Vec::new(), before).expect("claims");
            let counts = (second.known.len(), second.claims.len());
            assert_eq!(counts, (known, 1 - known), "{fails}");
        }
    }

    /// Acceptance 4: the same words from two finders are one claim with both,
    /// and an older defect keeps its mark.
    #[test]
    fn answers_become_one_inventory() {
        let marked = many(2).replace(
            "at: src/a.rs:1\n",
            "at: src/a.rs:1\nolder: the base has it\n",
        );
        let one = read(&call("child-generic"), 0, &many(1)).expect("one");
        let two = read(&call("child-proposer"), 0, &marked).expect("two");
        let place = one.call.place.clone();
        let both = [one, two];
        let claims = collect((&place, &revisions()), &both, Vec::new(), &[]).expect("claims");
        assert_eq!(claims.claims.len(), 2);
        assert_eq!(claims.claims[0].from.len(), 2);
        assert_eq!(claims.claims[0].older.as_deref(), Some("the base has it"));
        let mut later = place;
        later.round = 2;
        assert!(collect((&later, &revisions()), &both, Vec::new(), &[]).is_err());
        assert!(collect((&later, &[]), &both, Vec::new(), &[]).is_err());
    }
}
