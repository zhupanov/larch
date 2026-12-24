//! After agreement (#9190): `after`, the `after:` mark in `merge`,
//! `exhausted` and `red`.
#[cfg(test)]
mod checks_after_tests {
    use super::super::*;
    use crate::implement_epic::answers::{self, Counts};

    const H: &str = "heads: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn files(pairs: &[(&str, &str)]) -> Files {
        pairs
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    fn with(mut step: Files, pairs: &[(&str, &str)]) -> Files {
        step.extend(files(pairs));
        step
    }

    fn file_names(step: &Files) -> Vec<String> {
        step.keys().cloned().collect()
    }

    fn review_rounds(step: &Files) -> Vec<u32> {
        rounds::review_rounds(&file_names(step), |name| step.get(name).cloned())
    }

    /// A step capped at 3 review rounds (a review and two checks), agreed,
    /// whose landing met a conflict: round 4 holds the conflict's finding.
    fn capped() -> Files {
        files(&[
            ("findings-1-codex.md", "heads: a\n## 1. blocking: x\n"),
            ("findings-1-cursor.md", "heads: a\nresult: none\n"),
            (
                "findings-2.md",
                "heads: a\nsettled: none\nlater: none\n## 1. blocking: x (open after round 1)\nraised by: codex\n",
            ),
            ("findings-3.md", "heads: a\nsettled: 1\nlater: none\n"),
            (
                "findings-4.md",
                "## 5. blocking: a conflict with main at landing: src/lib.rs\nFix: merge main in, never rewriting history.\n",
            ),
            ("answers-4.md", "## 5. fixed in abcdef1\n"),
        ])
    }

    fn reviewers() -> Vec<String> {
        names(&["codex", "cursor"])
    }

    /// Acceptance 1: on a capped step, the conflict's one finding goes to
    /// the first reviewer, the mark is the same when run again, the check
    /// is merged with `after: 4`, and no review round is counted for it.
    #[test]
    fn a_capped_steps_conflict_gets_one_check_counted_as_none() {
        let step = capped();
        assert_eq!(review_rounds(&step), [1, 2, 3]);
        let first = after(4, 5, &reviewers(), &step).expect("after");
        assert_eq!(
            first,
            After {
                text: "after: 4\n".to_owned(),
                line: "codex 5".to_owned(),
                kept: false,
            }
        );
        let step = with(step, &[("after-5.md", "after: 4\n")]);
        let again = after(4, 5, &reviewers(), &step).expect("again");
        assert_eq!((again.line.as_str(), again.kept), ("codex 5", true));
        assert_eq!(review_rounds(&step), [1, 2, 3]);
        let step = with(
            step,
            &[(
                "findings-5-codex.md",
                &format!("{H}\nsettled: 5\nlater: none\n"),
            )],
        );
        // A stop between the checker's file and the merge (acceptance 5).
        assert_eq!(review_rounds(&step), [1, 2, 3]);
        let merged = merge(4, 5, &names(&["codex"]), &step).expect("merge");
        assert_eq!(
            merged.text,
            format!("{H}\nafter: 4\nsettled: 5\nlater: none\n")
        );
        let step = with(step, &[("findings-5.md", &merged.text)]);
        assert_eq!(review_rounds(&step), [1, 2, 3]);
        // A finding the check after agreement holds open gets no second round.
        let held = with(
            step.clone(),
            &[(
                "findings-5.md",
                &format!(
                    "{H}\nafter: 4\nsettled: none\nlater: none\n## 5. blocking: a conflict with main at landing: src/lib.rs (open after round 4)\nraised by: codex\n"
                ),
            )],
        );
        assert_eq!(
            plan(5, &reviewers(), &held).expect_err("refused"),
            "findings-5.md is the check after agreement's: it gets no second round"
        );
        let mut unmarked = step;
        unmarked.remove("after-5.md");
        assert_eq!(
            review_rounds(&unmarked),
            [1, 2, 3],
            "the merged file's own mark counts it as none"
        );
    }

    /// Acceptance 2: within the cap, a red after agreement is taken all the
    /// same and counted as none.
    #[test]
    fn within_the_cap_it_is_taken_and_counted_as_none() {
        let step = files(&[
            ("findings-1-codex.md", "heads: a\nresult: none\n"),
            ("findings-1-cursor.md", "heads: a\nresult: none\n"),
            (
                "findings-2.md",
                "## 1. blocking: the job ci/test failed\nhttps://ci.example/1\n## 2. blocking: the job ci/lint failed\nhttps://ci.example/2\n",
            ),
        ]);
        let taken = after(2, 3, &reviewers(), &step).expect("after");
        assert_eq!(taken.line, "codex 1,2");
        let step = with(
            step,
            &[
                ("after-3.md", &taken.text),
                (
                    "findings-3-codex.md",
                    &format!("{H}\nsettled: 1,2\nlater: none\n"),
                ),
            ],
        );
        assert_eq!(review_rounds(&step), [1]);
    }

    /// Acceptance 3: a review's round, a check's round, a finding of another
    /// form, a round with none, `m` not past `n`, and another round's mark.
    #[test]
    fn every_refusal_of_after() {
        let step = capped();
        let refused = |step: &Files, round: u32, into: u32| {
            after(round, into, &reviewers(), step).expect_err("refused")
        };
        assert_eq!(
            refused(&with(step.clone(), &[("triage-4.md", "")]), 4, 5),
            "round 4 is a review's: the step has triage-4.md"
        );
        assert_eq!(
            refused(&with(step.clone(), &[("findings-4-cursor.md", "")]), 4, 5),
            "round 4 is a review's: the step has findings-4-cursor.md"
        );
        assert_eq!(
            refused(&step, 3, 5),
            "findings-3.md is a check's: a check's findings get no second round"
        );
        assert_eq!(refused(&step, 1, 5), "the step has no findings-1.md");
        let other = with(
            step.clone(),
            &[("findings-4.md", "## 5. blocking: a null deref\n")],
        );
        assert_eq!(
            refused(&other, 4, 5),
            "findings-4.md's `## 5. blocking: a null deref` is neither a conflict's nor a failed job's finding"
        );
        let soft = with(
            step.clone(),
            &[(
                "findings-4.md",
                "## 5. not blocking: the job ci/test failed\n",
            )],
        );
        assert!(refused(&soft, 4, 5).contains("is neither"));
        let none = with(step.clone(), &[("findings-4.md", "")]);
        assert_eq!(refused(&none, 4, 5), "findings-4.md holds no finding");
        assert_eq!(refused(&step, 4, 4), "round 4 is not past round 4");
        assert_eq!(refused(&step, 4, 3), "round 3 is not past round 4");
        let marked = with(step.clone(), &[("after-5.md", "after: 2\n")]);
        assert_eq!(
            refused(&marked, 4, 5),
            "after-5.md is there with other text"
        );
        assert_eq!(
            after(4, 5, &names(&["codex", "codex"]), &step).expect_err("refused"),
            "reviewer codex is named twice"
        );
        // A merge whose mark names another round is refused too.
        let marked = with(
            marked,
            &[(
                "findings-5-codex.md",
                &format!("{H}\nsettled: 5\nlater: none\n"),
            )],
        );
        assert_eq!(
            merge(4, 5, &names(&["codex"]), &marked).expect_err("refused"),
            "after-5.md marks no check after agreement of round 4"
        );
    }

    /// Acceptance 4: a substitute's check of it is merged, its new finding
    /// raised by the substitute.
    #[test]
    fn a_substitutes_check_is_merged() {
        let step = with(
            capped(),
            &[
                ("after-5.md", "after: 4\n"),
                (
                    "findings-5-codex.md",
                    &format!(
                        "{H}\nchecked by: cursor\nsettled: 5\nlater: none\n## 6. blocking: the merge dropped a guard (new)\nsrc/lib.rs:9\n"
                    ),
                ),
            ],
        );
        let merged = merge(4, 5, &names(&["codex"]), &step).expect("merge");
        assert_eq!(
            merged.text,
            format!(
                "{H}\nafter: 4\nsettled: 5\nlater: none\n## 6. blocking: the merge dropped a guard (new)\nraised by: cursor\nsrc/lib.rs:9\n"
            )
        );
        assert_eq!((merged.blocking, merged.not_blocking), (1, 0));
    }

    /// Acceptance 6: `exhausted` written and idempotent; refused with no
    /// mark, another round's record, a merged check or a checker's file.
    #[test]
    fn exhausted_is_recorded_once_and_only_for_an_unrun_check() {
        let step = with(capped(), &[("after-5.md", "after: 4\n")]);
        assert_eq!(
            exhausted(4, 5, &step),
            Ok(("exhausted: 4\n".to_owned(), false))
        );
        let recorded = with(step.clone(), &[("exhausted-5.md", "exhausted: 4\n")]);
        assert_eq!(
            exhausted(4, 5, &recorded),
            Ok(("exhausted: 4\n".to_owned(), true))
        );
        assert_eq!(
            exhausted(4, 5, &capped()).expect_err("no mark"),
            "no after-5.md marks round 4's check after agreement"
        );
        assert_eq!(
            exhausted(3, 5, &step).expect_err("another round"),
            "after-5.md marks round 4's check, not round 3's"
        );
        assert_eq!(
            exhausted(
                4,
                5,
                &with(step.clone(), &[("exhausted-5.md", "exhausted: 3\n")])
            )
            .expect_err("another record"),
            "exhausted-5.md is there with other text"
        );
        assert_eq!(
            exhausted(4, 5, &with(step.clone(), &[("findings-5.md", "x")])).expect_err("merged"),
            "the check ran: findings-5.md is there, so merge it"
        );
        assert_eq!(
            exhausted(4, 5, &with(step, &[("findings-5-cursor.md", "x")]))
                .expect_err("checker's file"),
            "the check ran: findings-5-cursor.md is there, so merge it"
        );
    }

    const MIXED: &str = "red failed https://ci.example/run/7 412\nfailed 101 ci/test failure https://ci.example/job/101\nfailed 102 ci/deploy-preview runner_system_failure https://ci.example/job/102\n";

    /// Acceptance 8: a red round of the `failed` lines; the mixed red's
    /// infrastructure job answered `disputed` with its log line is accepted
    /// and settled by its checker, and a code job's `disputed`, held open,
    /// is refused when disputed again.
    #[test]
    fn a_red_round_of_its_failed_jobs() {
        let Ok(Red::Findings { text, jobs }) = red(MIXED) else {
            panic!("findings");
        };
        assert_eq!(jobs, 2);
        assert_eq!(
            text,
            "## 1. blocking: the job ci/test failed\nhttps://ci.example/job/101\n## 2. blocking: the job ci/deploy-preview failed\nhttps://ci.example/job/102\n"
        );
        assert!(rounds::findings_in_form(&text));
        let answered = "## 1. disputed\nERROR: Job failed: the runner lost its connection\n## 2. disputed\nERROR: Preparation failed: no space left on device\n";
        assert_eq!(
            answers::check(
                answered,
                Counts {
                    fixed: 0,
                    disputed: 2,
                    later: 0
                },
                Some(&text),
                Some("")
            ),
            Ok(Counts {
                fixed: 0,
                disputed: 2,
                later: 0
            })
        );
        // Its checker settles the infrastructure job and holds the code
        // job open.
        let step = files(&[
            ("findings-2.md", &text),
            ("answers-2.md", answered),
            (
                "findings-3-codex.md",
                &format!(
                    "{H}\nsettled: 2\nlater: none\n## 1. blocking: the job ci/test failed (open after round 2)\nthe log shows an assertion of the code's\n"
                ),
            ),
        ]);
        let merged = merge(2, 3, &names(&["codex"]), &step).expect("merge");
        assert!(merged.text.contains("settled: 2\n"), "{}", merged.text);
        assert_eq!((merged.blocking, merged.not_blocking), (1, 0));
        assert_eq!(
            answers::check(
                "## 1. disputed\n",
                Counts { fixed: 0, disputed: 1, later: 0 },
                Some(&merged.text),
                None
            ),
            Err(vec![
                "answer 1 is `disputed` on a finding that is neither a checker's new finding nor a failed job".to_owned()
            ])
        );
    }

    /// Acceptance 9 and the refusals: an all-infrastructure red is its
    /// pipeline's URL; output that is no red, a malformed `failed` line, and
    /// a red with no failed job are refused. A status with no URL reads `-`.
    #[test]
    fn an_all_infrastructure_red_escalates() {
        let infra = "red failed https://ci.example/run/8 30\nfailed 103 ci/test runner_system_failure https://ci.example/job/103\nretried 103 ci/test runner_system_failure https://ci.example/job/103\ninfra https://ci.example/run/8\n";
        assert_eq!(
            red(infra),
            Ok(Red::Infra("https://ci.example/run/8".to_owned()))
        );
        assert_eq!(
            red("green success https://ci.example/run/9 20\n"),
            Err(
                "the CI wait's output is no red: `green success https://ci.example/run/9 20`"
                    .to_owned()
            )
        );
        assert_eq!(red(""), Err("the CI wait's output is empty".to_owned()));
        assert_eq!(
            red("red failed u 1\nfailed 1 ci/test\n"),
            Err("`failed 1 ci/test` is no `failed <job> <name> <reason> <url>` line".to_owned())
        );
        assert_eq!(
            red("red failed u 1\n"),
            Err("the red names no failed job".to_owned())
        );
        assert_eq!(
            red("red failed u 1\nfailed 7 status/deploy failure\n"),
            Ok(Red::Findings {
                text: "## 1. blocking: the job status/deploy failed\n-\n".to_owned(),
                jobs: 1
            })
        );
    }
}
