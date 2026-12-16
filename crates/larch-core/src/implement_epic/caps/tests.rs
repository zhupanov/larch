#[cfg(test)]
mod caps_tests {
    use super::super::*;

    fn files(entries: &[(&str, &str)]) -> Files {
        entries
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    /// A first review, its compiled list, a red pipeline's round 2, checks in
    /// rounds 3 and 4, a panel round 5 keeping finding 1, and its last fix's
    /// check in round 7 after an after-agreement check in round 6.
    fn step() -> Files {
        files(&[
            ("findings-1-codex.md", "## 1. blocking: a\n"),
            ("findings-1.md", "heads: a\n## 1. blocking: a\n"),
            ("findings-2.md", "## 1. blocking: the job ci failed\n"),
            (
                "findings-3.md",
                "heads: b\nsettled: none\nlater: none\n## 1. blocking: a (open after round 1)\nraised by: codex\n## 2. blocking: b (new)\nraised by: codex\n",
            ),
            (
                "findings-4.md",
                "heads: c\nsettled: 2\nlater: none\n## 1. blocking: a (open after round 3)\nraised by: codex\n",
            ),
            (
                "triage-5.md",
                "reviewers: codex\n## 1. contested: a\nraised: check-1\nseverity: blocking\nfix 1a (check-1): fix a\n",
            ),
            (
                "findings-5.md",
                "heads: c\n## 1. blocking: a\nFix 1a: fix a\nsettled: accepted\n",
            ),
            ("after-6.md", "after: 5\n"),
            (
                "findings-6.md",
                "heads: d\nsettled: none\nlater: none\n## 1. blocking: a (open after round 5)\n",
            ),
            (
                "findings-7.md",
                "heads: e\nsettled: none\nlater: none\n## 1. blocking: a (open after round 5)\n",
            ),
        ])
    }

    #[test]
    fn a_finding_counts_the_check_rounds_it_was_open_in() {
        let files = step();
        // A red pipeline's round and the check after agreement count for no
        // finding; a new finding starts at none.
        assert_eq!(check_rounds(&files, 1, 5), [3, 4]);
        assert_eq!(check_rounds(&files, 2, 5), Vec::<u32>::new());
        assert_eq!(check_rounds(&files, 1, 8), [3, 4, 7]);
        assert_eq!(panel_rounds(&files, 1, 8), [5]);
        assert_eq!(panel_rounds(&files, 1, 5), Vec::<u32>::new());
    }

    #[test]
    fn a_decision_is_written_once_and_its_words_never_change() {
        let mut files = step();
        let first = decide(
            &files,
            7,
            1,
            " the check wants a rewrite the issue rules out ",
        )
        .expect("decided");
        assert_eq!(
            first,
            Decision {
                text: "## 1. the check wants a rewrite the issue rules out\n".to_owned(),
                kept: false,
            }
        );
        files.insert("decided-7.md".to_owned(), first.text.clone());
        let again = decide(
            &files,
            7,
            1,
            "the check wants a rewrite the issue rules out",
        )
        .expect("again");
        assert_eq!(
            again,
            Decision {
                text: first.text,
                kept: true
            }
        );
        let other = decide(&files, 7, 1, "other words").expect_err("other words");
        assert!(
            other.contains("decided-7.md decides finding 1 already"),
            "{other}"
        );
    }

    #[test]
    fn the_panels_own_list_takes_a_decision_with_no_check_left() {
        let files = step();
        assert!(decide(&files, 5, 1, "short, and no check left").is_ok());
    }

    #[test]
    fn decide_refuses_what_no_panel_kept_and_bad_words() {
        let files = step();
        for (round, number, why, want) in [
            (7, 2, "x", "findings-7.md holds no finding 2"),
            (8, 1, "x", "there is no findings-8.md"),
            (4, 1, "x", "kept by no panel round up to round 4"),
            (7, 1, " ", "--why must be one line"),
            (7, 1, "two\nlines", "--why must be one line"),
        ] {
            let fault = decide(&files, round, number, why).expect_err(want);
            assert!(fault.contains(want), "want `{want}` in `{fault}`");
        }
        let mut dropped = step();
        dropped.insert("findings-5.md".to_owned(), "heads: c\n".to_owned());
        let fault = decide(&dropped, 7, 1, "x").expect_err("dropped");
        assert!(fault.contains("kept by no panel round"), "{fault}");
        // After the panel: a red pipeline's round, and a check holding the
        // number only as a new finding.
        for (round, text) in [
            (8, "## 1. blocking: the job ci failed\n"),
            (
                8,
                "heads: f\nsettled: 1\nlater: none\n## 1. blocking: z (new)\n",
            ),
        ] {
            let mut other = step();
            if !text.is_empty() {
                other.insert(format!("findings-{round}.md"), text.to_owned());
            }
            let fault = decide(&other, round, 1, "x").expect_err("not its round");
            assert!(
                fault.contains(&format!(
                    "round {round} is neither the list of a panel round that kept finding 1"
                )),
                "{fault}"
            );
        }
    }

    /// #9190's outcome: what the owner finds short of the last fix after the
    /// check after agreement it decides alone in that check's round, with
    /// no panel, whether the check held the finding open or raised it; a
    /// finding that doesn't block is a `found` line.
    #[test]
    fn the_check_after_agreement_takes_a_decision_on_a_blocking_finding() {
        assert!(decide(&step(), 6, 1, "short, and no check left").is_ok());
        let check = "heads: b\nafter: 2\nsettled: none\nlater: none\n## 1. blocking: the job ci failed (open after round 2)\n## 2. blocking: z (new)\n## 3. not blocking: y (new)\n";
        let marked = files(&[
            ("findings-1-codex.md", "## 1. blocking: a\n"),
            ("findings-1.md", "heads: a\n## 1. blocking: a\n"),
            ("findings-2.md", "## 1. blocking: the job ci failed\n"),
            ("findings-3.md", check),
        ]);
        let mut named = marked.clone();
        named.insert("after-3.md".to_owned(), "after: 2\n".to_owned());
        named.insert("findings-3.md".to_owned(), check.replace("after: 2\n", ""));
        for files in [&marked, &named] {
            assert!(is_after(files, 3));
            for number in [1, 2] {
                assert!(decide(files, 3, number, "short").is_ok(), "{number}");
            }
            let fault = decide(files, 3, 3, "short").expect_err("not blocking");
            assert!(
                fault.contains("finding 3 of the check after agreement in round 3 does not block"),
                "{fault}"
            );
        }
        // The red pipeline's own round is no check after agreement.
        assert!(!is_after(&marked, 2));
        let fault = decide(&marked, 2, 1, "short").expect_err("red round");
        assert!(fault.contains("kept by no panel round"), "{fault}");
    }

    #[test]
    fn only_a_panel_rounds_list_refuses_later() {
        let files = step();
        assert!(is_panel(&files, 5));
        assert!(!is_panel(&files, 1));
        assert_eq!(
            panel_later_faults(&files, 5, &[1], "answer"),
            ["answer 1 is `later` on a panel's kept finding: its last fix is answered `fixed`"]
        );
        assert_eq!(
            panel_later_faults(&files, 1, &[1], "answer"),
            Vec::<String>::new()
        );
    }
}
