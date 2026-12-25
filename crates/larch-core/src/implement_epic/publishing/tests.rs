#[cfg(test)]
mod publishing_tests {
    use super::super::*;
    use crate::implement_epic::inputs::{Inputs, PrInput, assignment};

    const HEAD: &str = "abcdef1abcdef1abcdef1abcdef1abcdef1abcde";
    const PRIVATE: &str = "private";

    fn files(of: &[(&str, &str)]) -> Files {
        of.iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    /// Whether `text` may be posted as `name` beside `others`; a refusal names
    /// the file and none of its text.
    fn passes(others: &Files, name: &str, text: &str, migrated: bool) -> bool {
        let mut files = others.clone();
        files.insert(name.to_owned(), text.to_owned());
        let prs = ["a/lib#7".to_owned(), "a/lib#8".to_owned()];
        match check(("s1", &prs), name, text, &files, migrated) {
            Ok(()) => true,
            Err(why) => {
                assert!(why.starts_with(name) && !why.contains(PRIVATE), "{why}");
                false
            }
        }
    }

    fn record(round: u32, role: &str) -> String {
        Inputs {
            step: "s1".to_owned(),
            round,
            role: role.to_owned(),
            prs: vec![PrInput {
                reference: "a/lib#7".to_owned(),
                head: HEAD.to_owned(),
                base: HEAD.to_owned(),
                source_project: "a/lib".to_owned(),
                source_branch: "2-lower".to_owned(),
                target: "main".to_owned(),
                target_revision: HEAD.to_owned(),
                merge_commit: "-".to_owned(),
                merged: false,
            }],
            ..Inputs::default()
        }
        .text()
    }

    #[test]
    fn a_reviewers_file_answers_what_its_round_asked() {
        let review = format!("heads: {HEAD}\n## 1. blocking: one\n");
        let none = format!("heads: {HEAD}\nresult: none\n");
        let checked = format!("heads: {HEAD}\nchecked by: opus\nsettled: 1\nlater: none\n");
        let name = "findings-3-codex.md";
        let old = Files::new();
        for text in [&review, &none, &checked] {
            assert!(passes(&old, name, text, false), "{text}");
        }
        for text in [
            "",
            "note: private\n",
            "settled: 1\nlater: private\n",
            &checked.replace("opus", PRIVATE),
            // The merger reads one checker, so a second one is refused.
            &checked.replace("opus\n", "opus\nchecked by: private\n"),
            &checked.replace("opus\n", "opus\nchecked by: opus\n"),
        ] {
            assert!(!passes(&old, name, text, false), "{text}");
        }
        for (role, fits, not) in [
            ("review", [&review, &none], [&checked, &checked]),
            ("check", [&checked, &checked], [&review, &none]),
            ("after", [&checked, &checked], [&review, &none]),
        ] {
            let record = record(3, role);
            let (part, text) = assignment(&record, 3, "codex", &[]);
            let of_round = files(&[("inputs-3.md", &record), (&part, &text)]);
            for text in fits {
                assert!(passes(&of_round, name, text, false), "{role}: {text}");
            }
            for text in not {
                assert!(!passes(&of_round, name, text, false), "{role}: {text}");
            }
            // A part of another record, and none, give it no round.
            let (_, text) = assignment("another", 3, "codex", &[]);
            let stray = files(&[("inputs-3.md", &record), (&part, &text)]);
            assert!(!passes(&stray, name, fits[0], false));
            let alone = files(&[("inputs-3.md", &record)]);
            assert!(!passes(&alone, name, fits[0], false));
        }
    }

    #[test]
    fn a_list_is_what_its_round_makes() {
        let red = "## 1. blocking: the job ci/test failed\nhttps://ci\n";
        let own = "## 1. blocking: private\n";
        let name = "findings-3.md";
        let none = Files::new();
        assert!(passes(&none, name, red, false));
        assert!(!passes(&none, name, own, false));
        assert!(passes(&none, name, own, true), "version 58's");
        assert!(!passes(&none, name, "settled: 1\nlater: none\n", false));
        // A recorded review has no list before its triage, and a recorded
        // check none but its checkers'.
        for role in ["review", "check", "after"] {
            let recorded = files(&[("inputs-3.md", &record(3, role))]);
            for text in [red, own] {
                for migrated in [false, true] {
                    assert!(!passes(&recorded, name, text, migrated), "{role}");
                }
            }
        }
        let check = files(&[
            ("findings-1-codex.md", &format!("heads: {HEAD}\n{own}")),
            ("findings-1.md", own),
            (
                "findings-3-codex.md",
                &format!("heads: {HEAD}\nsettled: 1\nlater: none\n"),
            ),
        ]);
        let merged = checks::merge(1, 3, &["codex".to_owned()], &check).expect("merged");
        assert!(passes(&check, name, &merged.text, false));
        assert!(!passes(&check, name, own, false));
    }

    #[test]
    fn the_marks_are_what_checks_would_write() {
        let red = "## 1. blocking: the job ci/test failed\nhttps://ci\n";
        let step = files(&[
            ("findings-1-codex.md", "result: none\n"),
            ("findings-2.md", red),
        ]);
        assert!(passes(&step, "after-3.md", "after: 2\n", false));
        assert!(
            !passes(&step, "after-3.md", "after: 1\n", false),
            "a review"
        );
        assert!(!passes(&step, "exhausted-3.md", "exhausted: 2\n", false));
        let mut marked = step;
        marked.insert("after-3.md".to_owned(), "after: 2\n".to_owned());
        assert!(passes(&marked, "exhausted-3.md", "exhausted: 2\n", false));
        let ran = "settled: 1\nlater: none\n";
        marked.insert("findings-3-codex.md".to_owned(), ran.to_owned());
        assert!(!passes(&marked, "exhausted-3.md", "exhausted: 2\n", false));
    }

    #[test]
    fn a_decision_has_its_number_once_and_a_fix_in_the_steps_pr() {
        let fix = format!("fix: {HEAD} a/lib#8\n");
        for text in [
            format!("## 1. so\n{fix}"),
            format!("## 1. so\n## 2. and so\n{fix}"),
            "## 1. so\n".to_owned(),
        ] {
            assert!(
                passes(&Files::new(), "decided-1.md", &text, false),
                "{text}"
            );
        }
        for text in [
            "## 1. so\nfix: private\n".to_owned(),
            format!("## 1. so\nfix: abcdef1 a/lib#8\nfix: {PRIVATE}\n"),
            format!("## 1. so\n{fix}{fix}"),
            format!("## 1. so\n{fix}## 1. and so\n"),
            format!("{fix}## 1. so\n"),
            format!("## 1. so\n{PRIVATE}\n{fix}"),
        ] {
            assert!(!in_form("decided-1.md", &text), "{text}");
        }
        let foreign = format!("## 1. so\n{}", fix.replace("a/lib#8", "b/other#8"));
        assert!(in_form("decided-1.md", &foreign));
        assert!(!passes(&Files::new(), "decided-1.md", &foreign, false));
    }

    const KEEP: &str = "## 1. keep: yes\nseverity: blocking\n## 2. keep: yes\nseverity: blocking\n";

    /// Round 1 with items 1 and 2 contested and 3 accepted, `reviewers` its
    /// panel, and the `votes` there.
    fn discussed(reviewers: &str, votes: &[(&str, &str)]) -> Files {
        let item = |m: u32, kind: &str| {
            format!(
                "## {m}. {kind}: x\nraised: codex-{m}\nseverity: blocking\nfix {m}a (codex-{m}): do it\n"
            )
        };
        let triage = format!(
            "reviewers: {reviewers}\n{}{}{}",
            item(1, "contested"),
            item(2, "contested"),
            item(3, "accepted")
        );
        let mut all = files(votes);
        all.insert("triage-1.md".to_owned(), triage);
        all
    }

    #[test]
    fn a_vote_is_an_expected_partys_on_the_open_items() {
        let step = discussed("codex cursor", &[("vote-1-1-codex.md", "none: x\n")]);
        for party in ["owner", "codex", "cursor"] {
            let name = format!("vote-1-1-{party}.md");
            assert!(passes(&step, &name, KEEP, false), "{party}");
            // Of no open item, one short, one accepted, and an unknown fix.
            for text in [
                "## 9. keep: yes\nseverity: blocking\n",
                "## 1. keep: yes\nseverity: blocking\n",
                &format!("{KEEP}## 3. keep: yes\nseverity: blocking\n"),
                &KEEP.replace("1. keep", "1. amend 1z"),
            ] {
                assert!(!passes(&step, &name, text, false), "{party}: {text}");
            }
            let marker = passes(&step, &name, "none: private\n", false);
            assert_eq!(marker, party != "owner");
        }
        // Another party's fault is not this vote's.
        let broken = discussed("codex", &[("vote-1-1-codex.md", "## 9. keep: x\n")]);
        assert!(passes(&broken, "vote-1-1-owner.md", KEEP, false));
        // Opus stands in only once every reviewer failed.
        assert!(!passes(&step, "vote-1-1-opus.md", KEEP, false));
        assert!(!passes(&step, "vote-1-1-fable.md", KEEP, false));
        let failed = [
            ("vote-1-1-codex.md", "none: x\n"),
            ("vote-1-1-cursor.md", "none: x\n"),
        ];
        let failed = discussed("codex cursor", &failed);
        assert!(passes(&failed, "vote-1-1-opus.md", KEEP, false));
        // With no triage, as in an older run, its form is enough.
        assert!(passes(&Files::new(), "vote-1-1-opus.md", KEEP, false));
    }

    #[test]
    fn a_second_discussion_is_of_what_the_first_left_open() {
        // The parties agree on item 1 and split on item 2.
        let split = KEEP.replace("2. keep", "2. drop");
        let votes = [
            ("vote-1-1-owner.md", KEEP),
            ("vote-1-1-codex.md", split.as_str()),
        ];
        let step = discussed("codex", &votes);
        let two = "## 2. keep: yes\nseverity: blocking\n";
        assert!(passes(&step, "vote-1-2-owner.md", two, false));
        assert!(!passes(
            &step,
            "vote-1-2-owner.md",
            "## 1. keep: yes\nseverity: blocking\n",
            false
        ));
        assert!(passes(&step, "discuss-1-2.md", "## 2. x\n", false));
        assert!(!passes(&step, "discuss-1-2.md", "## 1. x\n", false));
        // Nothing of the second before the first is complete, without a fault,
        // and left an item open.
        let faulty = [votes[0], ("vote-1-1-codex.md", "## 9. keep: x\n")];
        let agreed = [votes[0], ("vote-1-1-codex.md", KEEP)];
        for first in [&votes[..1], &faulty, &agreed] {
            let step = discussed("codex", first);
            for text in [two, KEEP, "none: x\n"] {
                assert!(!passes(&step, "vote-1-2-codex.md", text, false), "{text}");
            }
            for text in ["## 2. x\n", "## 1. x\n## 2. y\n"] {
                assert!(!passes(&step, "discuss-1-2.md", text, false), "{text}");
            }
        }
        // The first's own votes are taken while others are missing.
        assert!(passes(
            &discussed("codex", &[]),
            "vote-1-1-codex.md",
            KEEP,
            false
        ));
    }

    #[test]
    fn a_thread_and_an_outage_are_the_triages() {
        let failed = [
            ("vote-1-1-owner.md", KEEP),
            ("vote-1-1-codex.md", "none: x\n"),
            ("vote-1-1-opus.md", "none: x\n"),
        ];
        let mut step = discussed("codex", &failed);
        step.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. blocking: x\n## 2. blocking: x\n## 3. blocking: x\n".to_owned(),
        );
        assert!(passes(&step, "discuss-1-1.md", "## 1. x\n## 2. y\n", false));
        for text in ["## 1. x\n", "## 1. x\n## 2. y\n## 3. private\n"] {
            assert!(!passes(&step, "discuss-1-1.md", text, false), "{text}");
        }
        let outage = "outage 1 fix\nitems: 1, 2\ncodex: x\nopus: x\n";
        assert!(passes(&step, "outage-1-1.md", outage, false));
        for text in [
            outage.replace("1, 2", "1"),
            outage.replace("1, 2", "1, 2, 3"),
            outage.replace("codex", "cursor"),
        ] {
            assert!(!passes(&step, "outage-1-1.md", &text, false), "{text}");
        }
        // Neither one short of the stand-in nor one `settle` refuses.
        let mut voted = step.clone();
        voted.remove("vote-1-1-opus.md");
        assert!(!passes(&voted, "outage-1-1.md", outage, false));
        for owner in ["none: x\n", "## 9. keep: x\n"] {
            step.insert("vote-1-1-owner.md".to_owned(), owner.to_owned());
            settle::tally(1, &step, false).expect_err("refused");
            assert!(!passes(&step, "outage-1-1.md", outage, false), "{owner}");
        }
    }

    #[test]
    fn a_triages_faults_are_counted_and_not_quoted() {
        let text = "reviewers: private\n## private\n## 1. accepted: x\nseverity: private\n";
        let files = files(&[("triage-1.md", text)]);
        let why = check(("s1", &[]), "triage-1.md", text, &files, false).expect_err("faults");
        let faults = settle::check_triage(1, &files, false).expect_err("faults");
        assert_eq!(
            why,
            format!(
                "triage-1.md was not posted: it has {} faults, which `settle --dir <the step directory> --round 1` lists",
                faults.len()
            )
        );
    }
}
