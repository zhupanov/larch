#[cfg(test)]
mod caps_tests {
    use super::super::{decide as write, *};

    const FIX: &str = "abc1234";
    const ID: &str = "abc1234000000000000000000000000000000000";

    /// A file's `heads: <letter>` as a full id of that letter.
    fn whole(text: &str) -> String {
        text.lines()
            .map(|line| {
                line.strip_prefix("heads: ").map_or_else(
                    || format!("{line}\n"),
                    |head| format!("heads: {}\n", head.repeat(40)),
                )
            })
            .collect()
    }

    /// `decide` with its last fix read first, as the command does.
    fn decide(files: &Files, round: u32, number: u32, why: &str) -> Result<Decision, String> {
        decidable(files, round, number, why)?;
        let fix = last_fix(files, round, number, false)?;
        assert_eq!(fix.sha, FIX);
        write(files, round, number, why, Some((ID, "o/r#7")))
    }

    fn files(entries: &[(&str, &str)]) -> Files {
        entries
            .iter()
            .map(|(name, text)| ((*name).to_owned(), whole(text)))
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
            ("answers-5.md", "## 1. fixed in abc1234\n"),
            ("after-6.md", "after: 5\n"),
            (
                "findings-6.md",
                "heads: d\nsettled: none\nlater: none\n## 1. blocking: a (open after round 5)\n",
            ),
            ("answers-6.md", "## 1. fixed in abc1234\n"),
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
        let first = Origins::from([(1, 1)]);
        assert_eq!(check_rounds(&files, &first, 5), [3, 4]);
        assert_eq!(
            check_rounds(&files, &Origins::from([(3, 2)]), 5),
            Vec::<u32>::new()
        );
        assert_eq!(check_rounds(&files, &first, 8), [3, 4, 7]);
        assert_eq!(panel_rounds(&files, &first, 8), [(5, 1)]);
        assert_eq!(panel_rounds(&files, &first, 5), Vec::new());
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
                text: format!(
                    "## 1. the check wants a rewrite the issue rules out\nfix: {ID} o/r#7\n"
                ),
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
                other.insert(format!("findings-{round}.md"), whole(text));
            }
            let fault = decide(&other, round, 1, "x").expect_err("not its round");
            assert!(fault.contains("kept by no panel round"), "{fault}");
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
            (
                "answers-3.md",
                "## 1. fixed in abc1234\n## 2. fixed in abc1234\n",
            ),
        ]);
        let mut named = marked.clone();
        named.insert("after-3.md".to_owned(), "after: 2\n".to_owned());
        named.insert(
            "findings-3.md".to_owned(),
            whole(&check.replace("after: 2\n", "")),
        );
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

    /// #9766: no reason stands for a fix, and another item's is none.
    #[test]
    fn a_decision_needs_the_findings_own_last_fix() {
        for (round, answers) in [
            (7, "answers-5.md"),
            (5, "answers-5.md"),
            (6, "answers-6.md"),
        ] {
            for text in [
                None,
                Some("## 2. fixed in abc1234\n"),
                Some("## 1. disputed: no\n"),
                Some("## 1. fixed in soon\n"),
                Some("## 1. fixed in abc1234\n## 1. disputed: no\n"),
            ] {
                let mut files = step();
                files.remove(answers);
                if let Some(text) = text {
                    files.insert(answers.to_owned(), text.to_owned());
                }
                let fault = last_fix(&files, round, 1, false).expect_err("no fix");
                assert!(
                    fault.contains(&format!(
                        "{answers} does not answer finding 1 once, `fixed in <sha>`"
                    )),
                    "{fault}"
                );
            }
        }
        let fix = last_fix(&step(), 7, 1, false).expect("fix");
        assert_eq!(fix.round, 5);
        assert_eq!(fix.before, ["c".repeat(40)]);
        assert_eq!(fix.checked, Some(vec!["e".repeat(40)]));
        assert_eq!(last_fix(&step(), 5, 1, false).expect("fix").checked, None);
        // What the panel read, as its record says, before its triage's heads.
        let mut files = step();
        let record = inputs::Inputs {
            step: "s1".to_owned(),
            round: 5,
            role: inputs::PANEL.to_owned(),
            prs: vec![
                inputs::PrInput::parse(&format!(
                    "o/r#7\topen\t{}\tb\to/r\tx\tmain\tt\t-",
                    "9".repeat(40)
                ))
                .expect("pr"),
            ],
            ..inputs::Inputs::default()
        };
        files.insert("inputs-5.md".to_owned(), record.text());
        let fix = last_fix(&files, 7, 1, false).expect("fix");
        assert_eq!(fix.before, ["9".repeat(40)]);
    }

    /// #9766: the panel's list takes no decision while a check is due.
    #[test]
    fn a_due_check_must_hold_the_last_fix_short() {
        let mut files = step();
        // A later check that takes the step's last round changes nothing.
        files.remove("findings-3.md");
        let four = files["findings-4.md"].replace("round 3", "round 1");
        files.insert("findings-4.md".to_owned(), four);
        let fault = last_fix(&files, 5, 1, false).expect_err("a check is due");
        assert!(fault.contains("was due a check"), "{fault}");
    }

    /// #9766: two findings printed as 1 each have their own check count and
    /// their own panel; a finding carried keeps its count.
    #[test]
    fn equal_numbers_are_two_findings() {
        let mut files = step();
        files.insert(
            "findings-8-codex.md".to_owned(),
            "## 1. blocking: z\n".to_owned(),
        );
        files.insert("findings-8.md".to_owned(), "## 1. blocking: z\n".to_owned());
        files.insert(
            "findings-9.md".to_owned(),
            "settled: none\nlater: none\n## 1. blocking: z (open after round 8)\n".to_owned(),
        );
        let of = |round| finding_origin::of(&files, round, 1).expect("origin");
        assert_eq!(check_rounds(&files, &of(9), 10), [9]);
        assert_eq!(check_rounds(&files, &of(7), 10), [3, 4, 7]);
        assert_eq!(panel_rounds(&files, &of(9), 10), Vec::new());
        assert_eq!(panel_rounds(&files, &of(7), 10), [(5, 1)]);
        let raised = BTreeMap::from([(1, vec!["check-1".to_owned()])]);
        let check = BTreeMap::from([(1, true)]);
        assert_eq!(
            panel_faults(10, &raised, &check, &files, false),
            Vec::<String>::new()
        );
    }
}
