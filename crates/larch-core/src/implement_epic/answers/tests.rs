#[cfg(test)]
mod answers_tests {
    use super::super::*;

    const THREE: &str = "## 1. blocking: a\nsettled: blocking\n## 2. not blocking: b\nsettled: not blocking\n## 3. blocking: c\n";

    fn counts(fixed: usize, disputed: usize, later: usize) -> Counts {
        Counts {
            fixed,
            disputed,
            later,
        }
    }

    fn faults(result: Result<Counts, Vec<String>>) -> Vec<String> {
        result.expect_err("refused")
    }

    #[test]
    fn answers_matching_their_findings_pass() {
        let answers = "## 1. fixed in abc1234\nDone.\n## 2. later\nA separate issue.\n## 3. fixed in def5678\n";
        assert_eq!(
            check(answers, counts(2, 0, 1), Some(THREE), None),
            Ok(counts(2, 0, 1))
        );
        assert_eq!(
            check(
                "## 1. later: a separate issue\n",
                counts(0, 0, 1),
                None,
                None
            ),
            Ok(counts(0, 0, 1))
        );
    }

    #[test]
    fn later_on_a_blocking_finding_is_refused() {
        let answers = "## 1. later\n## 2. later\n## 3. fixed in def5678\n";
        let faults = faults(check(answers, counts(1, 0, 2), Some(THREE), None));
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].starts_with("answer 1 is `later` on a blocking finding"));
    }

    #[test]
    fn disputed_only_on_a_new_finding_or_an_unsettled_failed_job() {
        let findings = "## 1. blocking: a\nsettled: blocking\n## 2. not blocking: b (new)\n## 3. blocking: c\n## 4. blocking: the job unit-tests failed\n";
        let answers = "## 1. disputed\n## 2. disputed\n## 3. disputed\n## 4. disputed\n";
        let faults = faults(check(answers, counts(0, 4, 0), Some(findings), None));
        assert_eq!(faults.len(), 2, "{faults:?}");
        assert!(faults[0].starts_with("answer 1 is `disputed` on a settled finding"));
        assert!(faults[1].starts_with("answer 3 is `disputed` on a finding that is neither"));
        let settled_job = "## 1. blocking: the job unit-tests failed\nsettled: blocking\n";
        assert!(check("## 1. disputed\n", counts(0, 1, 0), Some(settled_job), None).is_err());
        let settled_new = "## 1. blocking: x (new)\nsettled: blocking\n";
        assert!(check("## 1. disputed\n", counts(0, 1, 0), Some(settled_new), None).is_err());
    }

    #[test]
    fn every_fault_is_listed_at_once() {
        let answers = "## 1. fixed in abc1234\n## 3. fixed in abc1234\n## 3. fixed in abc1234\n## 9. fixed in abc1234\n## 2. maybe\n";
        let faults = faults(check(answers, counts(3, 0, 0), Some(THREE), None));
        assert_eq!(
            faults,
            vec![
                "finding 3 is answered twice",
                "heading `## 2. maybe` has no kind",
                "answer 9 answers no finding: the findings file has no finding 9",
                "finding 2 has no answer",
            ]
        );
    }

    #[test]
    fn counts_that_differ_are_refused() {
        let answers = "## 1. fixed in abc1234\n## 2. later\n## 3. fixed in def5678\n";
        let faults = faults(check(answers, counts(3, 0, 0), Some(THREE), None));
        assert_eq!(
            faults,
            vec![
                "fixed: --fixed says 3, the file has 2",
                "later: --later says 0, the file has 1",
            ]
        );
        assert!(check("## 1. fixed in nope\n", counts(1, 0, 0), None, None).is_err());
        assert!(check("## 1. fixed\n", counts(1, 0, 0), None, None).is_err());
    }

    #[test]
    fn a_fixers_answers_follow_the_owners_decisions() {
        let findings = "## 1. blocking: a\nsettled: blocking\n## 2. not blocking: b\nsettled: not blocking\n## 3. not blocking: c (new)\n## 4. blocking: the job unit-tests failed\n";
        let decisions = "## 2. later: a separate issue\n## 3. disputed: not a bug\n";
        let swapped = "## 1. fixed in abc1234\n## 2. disputed\n## 3. later\n## 4. disputed\n";
        let faults = faults(check(
            swapped,
            counts(1, 2, 1),
            Some(findings),
            Some(decisions),
        ));
        assert!(
            faults.contains(&"answer 2 is disputed, the owner decided later".to_owned()),
            "{faults:?}"
        );
        assert!(faults.contains(&"answer 3 is later, the owner decided disputed".to_owned()));
        let matching = "## 1. fixed in abc1234\n## 2. later\n## 3. disputed\n## 4. disputed\n";
        assert_eq!(
            check(matching, counts(1, 2, 1), Some(findings), Some(decisions)),
            Ok(counts(1, 2, 1))
        );
        let undecided = "## 1. later\n## 2. later\n## 3. disputed\n## 4. fixed in abc1234\n";
        let faults = self::faults(check(
            undecided,
            counts(1, 1, 2),
            Some(findings),
            Some(decisions),
        ));
        assert!(faults.contains(&"answer 1 is later, which the owner did not decide".to_owned()));
        let bad_decisions = "## 1. later: no\n## 2. maybe\n";
        let faults = self::faults(check(
            matching,
            counts(1, 2, 1),
            Some(findings),
            Some(bad_decisions),
        ));
        assert!(
            faults
                .iter()
                .any(|fault| fault.starts_with("decision 1 is `later` on a blocking finding")),
            "{faults:?}"
        );
        assert!(faults.contains(&"decisions: heading `## 2. maybe` has no kind".to_owned()));
    }

    #[test]
    fn an_empty_answers_file_answers_an_empty_findings_file() {
        assert_eq!(
            check("", counts(0, 0, 0), Some(""), None),
            Ok(counts(0, 0, 0))
        );
        assert_eq!(
            check(
                "No answers.\n",
                counts(0, 0, 0),
                Some("settled: 1\nlater: 0\n"),
                Some("")
            ),
            Ok(counts(0, 0, 0))
        );
    }

    #[test]
    fn the_form_for_fetching() {
        assert!(answers_in_form(""));
        assert!(answers_in_form(
            "## 1. fixed in abc1234\ntext\n## 2. later: x\n"
        ));
        assert!(!answers_in_form("## 1. maybe\n"));
        assert!(!answers_in_form("## 1. later\n## 1. later\n"));
    }

    /// #9175: the owner's decisions file, checked before a fixer starts.
    #[test]
    fn a_decisions_file_is_checked_against_its_findings() {
        assert_eq!(check_decisions("", THREE), Ok(()));
        assert_eq!(
            check_decisions("## 2. later: a separate issue\n", THREE),
            Ok(())
        );
        for (decisions, fault) in [
            ("## 9. later: x\n", "decision 9 decides no finding"),
            (
                "## 1. later: x\n",
                "decision 1 is `later` on a blocking finding",
            ),
            ("## 2. later:\n", "gives no why"),
            ("## 2. later:   \n", "gives no why"),
            ("## 2. later\n", "has no kind"),
            (
                "## 2. later: x\n## 2. later: y\n",
                "finding 2 is answered twice",
            ),
        ] {
            let faults = check_decisions(decisions, THREE).expect_err(decisions);
            assert!(
                faults.iter().any(|line| line.contains(fault)),
                "{decisions}: {faults:?}"
            );
        }
    }
}
