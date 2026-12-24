//! The round record's forms, a round's one reading and a check's start.

#[cfg(test)]
mod inputs_tests {
    use super::super::*;

    fn pr(number: u32, head: &str) -> PrInput {
        PrInput {
            reference: format!("o/app#{number}"),
            head: head.to_owned(),
            base: "b0".to_owned(),
            source_project: "o/app".to_owned(),
            source_branch: format!("f{number}"),
            target: "main".to_owned(),
            target_revision: "t0".to_owned(),
            merge_commit: "-".to_owned(),
            merged: false,
        }
    }

    fn record(round: u32, head: &str) -> Inputs {
        Inputs {
            step: "s1".to_owned(),
            round,
            role: "review".to_owned(),
            panel: vec!["codex".to_owned(), "cursor".to_owned()],
            prs: vec![pr(1, head)],
            ..Inputs::default()
        }
    }

    fn files(items: &[(&str, &str)]) -> Files {
        items
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    #[test]
    fn a_record_reads_back_and_passes_over_a_later_key() {
        let inputs = record(3, "a1");
        let text = inputs.text();
        assert_eq!(Inputs::parse(&text), Some(inputs.clone()));
        assert_eq!(Inputs::parse(&format!("{text}extra: x\n")), Some(inputs));
        assert_eq!(Inputs::parse(&text.replace("\topen\t", "\tshut\t")), None);
        assert!(in_form("inputs-3.md", &text) && !in_form("inputs-4.md", &text));
    }

    #[test]
    fn an_addition_is_named_by_what_it_holds() {
        let text = record(3, "a1").text();
        let (name, part) = assignment(&text, 3, "codex", &[1, 4]);
        assert_eq!(name, "inputs-3-codex.md");
        assert!(in_form(&name, &part) && !in_form("inputs-3-cursor.md", &part));
        let (name, call) = ended_call(&text, (3, "codex"), ("opus", 2), "now", "failed");
        assert!(in_form(&name, &call));
        assert!(!in_form(&name, &call.replace("failed", "ok")));
    }

    #[test]
    fn a_moved_target_tip_agrees_and_a_moved_head_or_base_does_not() {
        let had = record(1, "a1");
        let mut now = had.clone();
        now.prs[0].target_revision = "t1".to_owned();
        assert_eq!(had.differs(&now), None);
        now.prs[0].base = "b1".to_owned();
        assert!(
            had.differs(&now)
                .is_some_and(|why| why.contains("diff base"))
        );
        assert!(
            had.differs(&record(1, "a2"))
                .is_some_and(|why| why.contains("head a1, not a2"))
        );
    }

    #[test]
    fn readings_of_two_heads_make_no_round() {
        let record = record(1, "a1").text();
        let agree = files(&[
            ("inputs-1.md", &record),
            ("findings-1-codex.md", "heads: a1\n"),
        ]);
        assert_eq!(read_in(&agree, 1, 1), Ok(Some(vec!["a1".to_owned()])));
        let bare = files(&[
            ("findings-1-codex.md", "heads: a1\n"),
            ("findings-1-cursor.md", "heads: a2\n"),
        ]);
        assert!(read_in(&bare, 1, 1).is_err());
        // A round no reviewer answered read nothing.
        assert_eq!(read_in(&files(&[("inputs-1.md", &record)]), 1, 1), Ok(None));
    }

    #[test]
    fn a_check_starts_where_the_change_was_last_read() {
        let mut had = files(&[
            ("findings-1-codex.md", "heads: a1\n"),
            (
                "findings-2.md",
                "heads: b1\n\n## 1. blocking: the job t failed\n-\n",
            ),
        ]);
        let start = |files: &Files| starting(files, 3, 2, 1).expect("start");
        // The red round 2 read nothing: its check starts at round 1's head.
        assert_eq!(start(&had), Some(vec!["a1".to_owned()]));
        // After agreement the file holds the agreed head.
        had.insert("after-3.md".to_owned(), "after: 2\n".to_owned());
        assert_eq!(start(&had), Some(vec!["b1".to_owned()]));
    }

    #[test]
    fn a_description_shows_a_pr_of_the_steps_issue_only_by_naming_it_as_its_own() {
        let of = |text: &str, issue: &str| of_issue("o/app#1", text, issue);
        for text in [
            "Closes #5.",
            "part of #5",
            "Fixes: o/app#5",
            "Part of https://f.test/o/app/issues/5",
        ] {
            assert!(of(text, "o/app#5"), "{text}");
        }
        for text in [
            "See #5",
            "Closes #55",
            "part of #6",
            "out of #5",
            "Closes o/lib#5",
        ] {
            assert!(!of(text, "o/app#5"), "{text}");
        }
        // Another project's issue is named in full.
        assert!(!of("Closes #5", "o/lib#5") && of("Closes o/lib#5", "o/lib#5"));
    }
}
