#[cfg(test)]
mod checks_tests {
    use super::super::*;

    const H: &str = "heads: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn files(pairs: &[(&str, &str)]) -> Files {
        pairs
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    fn lines(shares: &[Share]) -> Vec<String> {
        shares.iter().map(Share::line).collect()
    }

    /// Acceptance 1: each finding goes to its triage raisers; one raised by
    /// none of those given, and a failed job's, to the first; a panel
    /// item's `check-<i>` by finding `i`'s raisers in the latest earlier
    /// file; a merged check's by its `raised by:`.
    #[test]
    fn each_finding_goes_to_its_raisers() {
        let step = files(&[
            (
                "findings-1.md",
                "heads: x\nsettled: none\nlater: none\n## 2. blocking: old (open after round 0)\nraised by: opus\n",
            ),
            (
                "triage-2.md",
                "reviewers: codex cursor opus\n## 1. accepted: a\nraised: codex-1\nseverity: blocking\n## 2. contested: b\nraised: cursor-1, codex-2\n## 3. accepted: c\nraised: fable-1\n## 4. accepted: d\nraised: check-2\n",
            ),
            (
                "findings-2.md",
                "## 1. blocking: a\n## 2. not blocking: b\n## 3. blocking: c\n## 4. blocking: d\n## 5. blocking: the job test failed\n",
            ),
        ]);
        let reviewers = names(&["codex", "cursor", "opus"]);
        assert_eq!(
            lines(&plan(2, &reviewers, &step).expect("plan")),
            ["codex 1,2,3,5", "cursor 2", "opus 4"]
        );
        // With opus not among those given, its panel item goes to the first.
        assert_eq!(
            lines(&plan(2, &names(&["cursor", "codex"]), &step).expect("plan")),
            ["cursor 2,3,4,5", "codex 1,2"]
        );
        let merged = files(&[(
            "findings-3.md",
            "heads: x\nsettled: 1\nlater: none\n## 2. not blocking: b (open after round 2)\nraised by: cursor, codex\n## 6. blocking: n (new)\nraised by: opus\n",
        )]);
        assert_eq!(
            lines(&plan(3, &reviewers, &merged).expect("plan")),
            ["codex 2", "cursor 2", "opus 6"]
        );
    }

    /// A step after its first review: three findings of `triage-1.md`,
    /// codex and cursor raising 1, cursor 2 and opus 3, and codex's review
    /// numbering up to 4.
    fn reviewed() -> Files {
        files(&[
            (
                "triage-1.md",
                "reviewers: codex cursor opus\n## 1. accepted: a\nraised: codex-1, cursor-2\n## 2. accepted: b\nraised: cursor-1\n## 3. accepted: c\nraised: opus-1\n",
            ),
            (
                "findings-1.md",
                "## 1. blocking: a\n## 2. not blocking: b\n## 3. not blocking: c\n",
            ),
            ("findings-1-cursor.md", "heads: a\nresult: none\n"),
            ("findings-1-opus.md", "heads: a\nresult: none\n"),
            (
                "findings-1-codex.md",
                "heads: x\n## 1. blocking: a\n## 2. not blocking: x\n## 3. not blocking: y\n## 4. not blocking: z\n",
            ),
        ])
    }

    fn with(mut step: Files, pairs: &[(&str, &str)]) -> Files {
        step.extend(files(pairs));
        step
    }

    fn checked() -> Files {
        with(
            reviewed(),
            &[
                (
                    "findings-2-codex.md",
                    &format!(
                        "{H}\nsettled: 1\nlater: none\n## 5. not blocking: codex new (new)\nsrc/a.rs:1\nwhy\nFix: x\n"
                    ),
                ),
                (
                    "findings-2-cursor.md",
                    &format!(
                        "{H}\nsettled: none\nlater: 2\n## 1. blocking: a still (open after round 1)\nsrc/b.rs:2\n\n## 5. blocking: cursor new (new)\n"
                    ),
                ),
                (
                    "findings-2-opus.md",
                    &format!(
                        "{H}\nsettled: none\nlater: none\n## 3. not blocking: c still (open after round 1)\n## 6. not blocking: opus new (new)\n"
                    ),
                ),
            ],
        )
    }

    const MERGED: &str = "settled: none\nlater: 2\n## 1. blocking: a still (open after round 1)\nraised by: cursor\nsrc/b.rs:2\n## 3. not blocking: c still (open after round 1)\nraised by: opus\n## 5. not blocking: codex new (new)\nraised by: codex\nsrc/a.rs:1\nwhy\nFix: x\n## 6. blocking: cursor new (new)\nraised by: cursor\n## 7. not blocking: opus new (new)\nraised by: opus\n";

    /// [`reviewed`] by codex and cursor alone.
    fn two_reviewed() -> Files {
        let mut files = reviewed();
        files.remove("findings-1-opus.md");
        files
    }

    /// Acceptance 2: codex settles 1, cursor holds it open and leaves 2 for
    /// later, opus holds 3 open, and each raises one new finding.
    #[test]
    fn a_merge_keeps_what_any_checker_holds_open() {
        let reviewers = names(&["codex", "cursor", "opus"]);
        let step = checked();
        assert_eq!(
            lines(&plan(1, &reviewers, &step).expect("plan")),
            ["codex 1", "cursor 1,2", "opus 3"]
        );
        let merged = merge(1, 2, &reviewers, &step).expect("merge");
        assert_eq!(merged.text, format!("{H}\n{MERGED}"));
        assert_eq!((merged.blocking, merged.not_blocking), (2, 3));
        assert!(!merged.kept);
        let again = merge(
            1,
            2,
            &reviewers,
            &with(step, &[("findings-2.md", &merged.text)]),
        )
        .expect("again");
        assert!(again.kept);
        assert_eq!(again.text, merged.text);
    }

    /// Two checkers holding one finding open with different text: the
    /// blocking one's text, both named.
    #[test]
    fn a_blocking_checkers_text_wins() {
        let step = with(
            two_reviewed(),
            &[
                (
                    "findings-2-codex.md",
                    &format!(
                        "{H}\nsettled: 3\nlater: none\n## 1. not blocking: soft (open after round 1)\n"
                    ),
                ),
                (
                    "findings-2-cursor.md",
                    &format!(
                        "{H}\nsettled: 2\nlater: none\n## 1. blocking: hard (open after round 1)\n"
                    ),
                ),
            ],
        );
        let merged = merge(1, 2, &names(&["codex", "cursor"]), &step).expect("merge");
        assert_eq!(
            merged.text,
            format!(
                "{H}\nsettled: 2,3\nlater: none\n## 1. blocking: hard (open after round 1)\nraised by: codex, cursor\n"
            )
        );
    }

    /// Acceptance 3: each refusal of `merge`, one case each.
    #[test]
    fn every_refusal_of_a_merge() {
        let reviewers = names(&["codex", "cursor", "opus"]);
        let refused =
            |step: &Files, reviewers: &[String]| merge(1, 2, reviewers, step).expect_err("refused");
        let mut missing = checked();
        missing.remove("findings-2-opus.md");
        assert_eq!(
            refused(&missing, &reviewers),
            "planned reviewer opus has no findings-2-opus.md"
        );
        let heads = with(
            checked(),
            &[(
                "findings-2-opus.md",
                "heads: bbbbbbb\nsettled: none\nlater: none\n## 3. not blocking: c (open after round 1)\n",
            )],
        );
        assert!(
            refused(&heads, &reviewers).contains("give different heads"),
            "{}",
            refused(&heads, &reviewers)
        );
        let not_given = with(
            checked(),
            &[(
                "findings-2-opus.md",
                &format!(
                    "{H}\nsettled: 2\nlater: none\n## 3. not blocking: c (open after round 1)\n"
                ),
            )],
        );
        assert_eq!(
            refused(&not_given, &reviewers),
            "findings-2-opus.md checks finding 2, which `checks plan` gave not to opus"
        );
        let none = with(
            checked(),
            &[(
                "findings-2-opus.md",
                &format!("{H}\nsettled: none\nlater: none\n"),
            )],
        );
        assert_eq!(
            refused(&none, &reviewers),
            "findings-2-opus.md gives finding 3 no disposition"
        );
        let two = with(
            checked(),
            &[(
                "findings-2-opus.md",
                &format!(
                    "{H}\nsettled: 3\nlater: none\n## 3. not blocking: c (open after round 1)\n"
                ),
            )],
        );
        assert_eq!(
            refused(&two, &reviewers),
            "findings-2-opus.md gives finding 3 two dispositions"
        );
        let other = with(checked(), &[("findings-2.md", "heads: x\nsettled: 1\n")]);
        assert_eq!(
            refused(&other, &reviewers),
            "findings-2.md is there with other text"
        );
        let mut nothing = checked();
        nothing.insert(
            "findings-1.md".to_owned(),
            "settled: 1\nlater: none\n".to_owned(),
        );
        assert_eq!(
            refused(&nothing, &reviewers),
            "findings-1.md holds no finding to check"
        );
        assert_eq!(
            refused(&checked(), &names(&["codex", "cursor", "codex"])),
            "reviewer codex is named twice"
        );
        assert_eq!(
            refused(&checked(), &names(&["codex", "Cursor"])),
            "`Cursor` is no reviewer's name: lowercase letters only"
        );
    }

    /// Acceptance 5: the next reviewer of the panel after the failed one,
    /// wrapping, none failed; none left; the substitute's new finding is
    /// raised by it and goes to it in the next plan.
    #[test]
    fn a_substitute_checks_for_a_failed_reviewer() {
        let panel = names(&["codex", "cursor", "opus"]);
        assert_eq!(
            substitute(&names(&["codex"]), &panel),
            Ok(Some("cursor".to_owned()))
        );
        assert_eq!(
            substitute(&names(&["opus"]), &panel),
            Ok(Some("codex".to_owned()))
        );
        assert_eq!(
            substitute(&names(&["codex", "cursor"]), &panel),
            Ok(Some("opus".to_owned()))
        );
        assert_eq!(
            substitute(&names(&["codex", "cursor", "opus"]), &panel),
            Ok(None)
        );
        assert_eq!(
            substitute(&names(&["fable"]), &panel),
            Err("failed reviewer `fable` is none of the reviewers".to_owned())
        );
        let reviewers = names(&["codex", "cursor"]);
        let step = with(
            two_reviewed(),
            &[
                (
                    "findings-2-codex.md",
                    &format!(
                        "{H}\nchecked by: cursor\nsettled: 1,3\nlater: none\n## 5. blocking: seen by cursor (new)\n"
                    ),
                ),
                (
                    "findings-2-cursor.md",
                    &format!("{H}\nsettled: 1,2\nlater: none\n"),
                ),
            ],
        );
        let merged = merge(1, 2, &reviewers, &step).expect("merge");
        assert!(
            merged
                .text
                .ends_with("## 5. blocking: seen by cursor (new)\nraised by: cursor\n"),
            "{}",
            merged.text
        );
        let next = with(step, &[("findings-2.md", &merged.text)]);
        assert_eq!(
            lines(&plan(2, &reviewers, &next).expect("plan")),
            ["cursor 5"]
        );
    }
}
