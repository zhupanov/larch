#[cfg(test)]
mod migrate_tests {
    use super::super::*;

    const A: &str = "abcdef0123456789abcdef0123456789abcdef01";
    const B: &str = "abcdef0fffffffffffffffffffffffffffffffff";
    const C: &str = "1234567890123456789012345678901234567890";

    fn history() -> Vec<String> {
        vec![A.to_owned(), B.to_owned(), C.to_owned()]
    }

    #[test]
    fn short_heads_are_seven_to_thirty_nine_hex_digits() {
        assert!(is_short_head("abcdef0"));
        assert!(is_short_head(&A[..39]));
        assert!(!is_short_head("abcdef"));
        assert!(!is_short_head(A));
        assert!(!is_short_head("abcdefg"));
    }

    #[test]
    fn one_match_resolves_to_its_full_sha() {
        assert_eq!(
            resolve_head("ABCDEF01", &history()),
            Ok(HeadResolution::Full(A.to_owned()))
        );
        assert_eq!(
            head_question("abcdef01", "#5", &HeadResolution::Full(A.to_owned())),
            None
        );
    }

    #[test]
    fn several_or_no_matches_hold_the_step() {
        let several = resolve_head("abcdef0", &history()).unwrap();
        assert_eq!(
            several,
            HeadResolution::Several(vec![A.to_owned(), B.to_owned()])
        );
        assert_eq!(
            head_question("abcdef0", "#5", &several).as_deref(),
            Some(format!("head abcdef0 of #5 resolves to several: {A} {B}").as_str())
        );
        let none = resolve_head("9999999", &history()).unwrap();
        assert_eq!(none, HeadResolution::None);
        assert_eq!(
            head_question("9999999", "#5", &none).as_deref(),
            Some("head 9999999 of #5 resolves to none")
        );
    }

    #[test]
    fn a_bad_short_head_or_history_entry_is_refused() {
        assert!(resolve_head("abc", &history()).is_err());
        assert!(resolve_head("abcdef0", &["abcdef0".to_owned()]).is_err());
    }

    fn agreed(kind: StepKind) -> Step {
        let mut step = Step::new("s1", kind, Some("o/r#1"));
        step.state = StepState::Agreed;
        step.review = Review::Agreed;
        step.mr = vec!["#5".to_owned()];
        step.head = vec![A.to_owned()];
        step.rounds = 2;
        step
    }

    #[test]
    fn agreed_steps_move_by_kind() {
        assert_eq!(
            agreed_move(&agreed(StepKind::Issue), false),
            Some(AgreedMove::BackToReview)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Issue), true),
            Some(AgreedMove::Keep)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Reformat), false),
            Some(AgreedMove::Keep)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Skill), false),
            Some(AgreedMove::ForgeStates)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Chore), false),
            Some(AgreedMove::Untouched)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Person), false),
            Some(AgreedMove::Untouched)
        );
    }

    #[test]
    fn a_disputed_or_unagreed_step_is_not_moved() {
        let mut disputed = agreed(StepKind::Issue);
        disputed.review = Review::Disputed;
        assert_eq!(agreed_move(&disputed, false), None);
        let mut merged = agreed(StepKind::Issue);
        merged.state = StepState::Merged;
        assert_eq!(agreed_move(&merged, false), None);
    }

    #[test]
    fn back_to_review_keeps_prs_heads_and_rounds() {
        let mut step = agreed(StepKind::Issue);
        send_back_to_review(&mut step);
        assert_eq!(step.state, StepState::Review);
        assert_eq!(step.review, Review::None);
        assert_eq!(step.mr, vec!["#5".to_owned()]);
        assert_eq!(step.head, vec![A.to_owned()]);
        assert_eq!(step.rounds, 2);
    }

    #[test]
    fn recorder_only_findings_files_count_no_round() {
        assert!(!counts_review_round(
            "# Findings\n\n## 1. blocking: CI failed after agreement\n\nred\n"
        ));
        assert!(!counts_review_round(
            "## 1. blocking: #12 conflicts at landing\n"
        ));
        assert!(!counts_review_round(
            "## 1. blocking: CI failed after agreement\n## 2. blocking: CI failed after agreement\n"
        ));
        assert!(counts_review_round(
            "## 1. blocking: CI failed after agreement\n## 2. blocking: off by one\n"
        ));
        assert!(counts_review_round("## 1. other: wording\n"));
        assert!(counts_review_round("no findings\n"));
    }

    #[test]
    fn version_58_rounds_are_findings_files_of_no_protocol_two_round() {
        let files: Vec<(&str, &str)> = vec![
            (
                "findings-1.md",
                "heads: abc\nread: a.rs\n## 1. blocking: off by one\n",
            ),
            ("answers-1.md", "## 1. fixed in abcdef1\n"),
            (
                "findings-2.md",
                "## 1. blocking: CI failed after agreement\nred\n",
            ),
            ("findings-3.md", "heads: abc\nread: a.rs\n"),
            ("findings-4-codex.md", "## 1. blocking: x\n"),
            ("findings-4.md", "heads: abc\n## 1. blocking: x\n"),
            ("findings-5.md", "settled: 1\nlater: none\n"),
            ("findings-6.md", "## 1. blocking: the job lint failed\n-\n"),
            // A version-58 reviewer's finding that only begins like a red job's.
            (
                "findings-11.md",
                "## 1. blocking: the job queue drops work\n",
            ),
            ("triage-7.md", "reviewers: codex\n"),
            ("findings-7.md", "heads: abc\n## 1. blocking: kept\n"),
            ("after-8.md", "after: 6\n"),
            ("findings-8.md", "## 1. blocking: y\n"),
            ("findings-9.md", "after: 6\n## 1. blocking: y\n"),
            (
                "findings-10.md",
                "## 1. blocking: a conflict with main at landing: a.rs\n",
            ),
        ];
        let names: Vec<String> = files.iter().map(|(name, _)| (*name).to_owned()).collect();
        let read = |name: &str| {
            files
                .iter()
                .find(|(file, _)| *file == name)
                .map(|(_, text)| (*text).to_owned())
        };
        assert_eq!(version_58_rounds(&names, read), [1, 3, 11]);
        assert_eq!(
            crate::implement_epic::rounds::cap_rounds(&names, read, false),
            [4, 5]
        );
        assert_eq!(
            crate::implement_epic::rounds::cap_rounds(&names, read, true),
            [1, 3, 4, 5, 11]
        );
    }

    #[test]
    fn found_titles_take_the_first_hundred_characters() {
        let long = "x".repeat(150);
        let title = found_title("s1", &long);
        assert_eq!(title, format!("s1: {}", "x".repeat(100)));
        assert_eq!(found_title("s1", "  a bug  "), "s1: a bug");
    }

    #[test]
    fn the_migrated_line_names_steps_or_a_dash() {
        assert_eq!(
            migrated_line("2026-12-16T00:00:00Z", &["s1".to_owned(), "s2".to_owned()]),
            "Migrated from protocol 1 at 2026-12-16T00:00:00Z: s1 s2"
        );
        assert_eq!(
            migrated_line("2026-12-16T00:00:00Z", &[]),
            "Migrated from protocol 1 at 2026-12-16T00:00:00Z: -"
        );
    }

    #[test]
    fn lines_render_and_summarize() {
        let lines = vec![
            Line::Recorded {
                step: "s1".into(),
                verdict: "ready".into(),
            },
            Line::RecordedAlready { step: "s2".into() },
            Line::Filed {
                step: "s1".into(),
                issue: "o/r#9".into(),
            },
            Line::Carried {
                step: "s1".into(),
                issue: "o/r#8".into(),
            },
            Line::Head {
                step: "s3".into(),
                pr: "#5".into(),
                short: "abcdef01".into(),
                full: A.into(),
            },
            Line::Held {
                step: "s4".into(),
                question: "q1".into(),
                why: "head abcdef0 of #6 resolves to none".into(),
            },
            Line::Review { step: "s3".into() },
            Line::Kept {
                step: "s5".into(),
                why: "disputed review".into(),
            },
            Line::Skill {
                step: "k1".into(),
                states: vec!["merged".into(), "open".into()],
            },
        ];
        let rendered: Vec<String> = lines.iter().map(Line::render).collect();
        assert_eq!(
            rendered,
            vec![
                "recorded s1 ready".to_owned(),
                "recorded-already s2".to_owned(),
                "filed s1 o/r#9".to_owned(),
                "carried s1 o/r#8".to_owned(),
                format!("head s3 #5 abcdef01 {A}"),
                "held s4 q1 head abcdef0 of #6 resolves to none".to_owned(),
                "review s3: agreed under protocol 1, no panel evidence".to_owned(),
                "kept s5 disputed review".to_owned(),
                "kept k1 skill: its PRs are merged,open".to_owned(),
            ]
        );
        assert_eq!(
            summary("/l/migration.md", &lines),
            "migration\t/l/migration.md\t1\t2\t1"
        );
    }

    #[test]
    fn a_found_item_filed_in_the_run_is_carried_not_filed_again() {
        let lines = vec!["first bug".to_owned(), "second bug".to_owned()];
        let run = vec![
            FoundRow::new("o/r#8", "s1", None),
            FoundRow::new("o/r#7", "s2", None),
        ];
        let plan = plan_found("s1", &lines, &run, &[], &[], &[]);
        assert_eq!(plan.carried, vec![FoundRow::new("o/r#8", "s1", None)]);
        assert_eq!(plan.to_file, vec!["second bug".to_owned()]);
        // A second run after a crash: the epic is as it was (the crash came
        // before the one body write), and the first run filed #9.
        let again = plan_found("s1", &lines, &run, &[], &["o/r#9".to_owned()], &[]);
        assert_eq!(again.carried, vec![FoundRow::new("o/r#8", "s1", None)]);
        assert_eq!(again.to_file, Vec::<String>::new());
    }

    /// Rule 6 counts only the rows the run filed: rows its found table was
    /// seeded with (the epic's as the run started) are earlier hand-backs'
    /// and use up no `found` line, and a row the run filed uses one up
    /// though a checkpoint already wrote it to the epic.
    #[test]
    fn only_rows_the_run_filed_use_up_found_lines() {
        let epic = vec![
            FoundRow::new("a/app#101", "s2", None),
            FoundRow::new("a/lib#102", "s2", Some("s1")),
        ];
        // Seeded from the epic, nothing filed: the new line is filed.
        let lines = vec!["a new finding".to_owned()];
        let plan = plan_found("s2", &lines, &epic, &epic, &[], &epic);
        assert_eq!(plan.carried, Vec::<FoundRow>::new());
        assert_eq!(plan.to_file, lines);
        // One row filed and not checkpointed: carried, and it uses one up.
        let mut run = epic.clone();
        run.push(FoundRow::new("a/lib#110", "s2", None));
        let two = vec!["filed in the run".to_owned(), "a new finding".to_owned()];
        let plan = plan_found("s2", &two, &run, &epic, &[], &epic);
        assert_eq!(plan.carried, vec![FoundRow::new("a/lib#110", "s2", None)]);
        assert_eq!(plan.to_file, vec!["a new finding".to_owned()]);
        // The same row filed and checkpointed: nothing carried, nothing filed.
        let plan = plan_found(
            "s2",
            &["filed in the run".to_owned()],
            &run,
            &epic,
            &[],
            &run,
        );
        assert_eq!(plan.carried, Vec::<FoundRow>::new());
        assert_eq!(plan.to_file, Vec::<String>::new());
    }

    #[test]
    fn exactly_one_person_step_results() {
        assert_eq!(person_step(true, true), PersonStep::InEpic);
        assert_eq!(person_step(true, false), PersonStep::InEpic);
        assert_eq!(person_step(false, true), PersonStep::Carry);
        assert_eq!(person_step(false, false), PersonStep::Make);
    }

    fn escalated(text: &str) -> OwnerHandback {
        crate::implement_epic::handback::parse_owner(text, "s2").expect("hand-back")
    }

    const DISPUTED: &str = "step: s2\nverdict: escalate\nmr: a/app#12\nhead: b2b2b2b\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 2\nblocking: 2\nother: 1\ncapped: 1\nescalate: disputed findings-3.md 2\nfound: Base leaks\n";

    /// Rule 4: a hand-back is replayed only where an effect of it is missing.
    #[test]
    fn effects_are_present_only_when_every_move_and_field_shows() {
        let handback = escalated(DISPUTED);
        let mut step = Step::new("s2", StepKind::Issue, Some("a/app#3"));
        step.state = StepState::Doing;
        assert!(!effects_present(&step, &handback, &[]));
        step.state = StepState::Review;
        step.mr = vec!["a/app#12".to_owned()];
        step.head = vec!["b2b2b2b".to_owned()];
        (step.rounds, step.blocking, step.other, step.capped) = (2, 2, 1, 1);
        assert!(!effects_present(&step, &handback, &[]), "not disputed yet");
        step.review = Review::Disputed;
        assert!(effects_present(&step, &handback, &[]));
        step.rounds = 1;
        assert!(!effects_present(&step, &handback, &[]), "a lower count");
    }
}
