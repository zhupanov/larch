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

    fn share(reviewer: &str, numbers: &[u32]) -> Share {
        Share {
            reviewer: reviewer.to_owned(),
            numbers: numbers.to_vec(),
        }
    }

    fn one() -> Vec<String> {
        vec!["o/app#1".to_owned()]
    }

    fn record(round: u32, head: &str) -> Inputs {
        Inputs {
            step: "s1".to_owned(),
            round,
            role: "review".to_owned(),
            panel: vec!["codex".to_owned(), "cursor".to_owned()],
            plan: vec![share("codex", &[1, 3]), share("cursor", &[2])],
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
        assert_eq!(read_in(&agree, 1, &one()), Ok(Some(vec!["a1".to_owned()])));
        let error = read_in(&agree, 1, &["o/app#2".to_owned()]).expect_err("another PR");
        assert_eq!(error, "round 1 read o/app#1, not o/app#2");
        let bare = files(&[
            ("findings-1-codex.md", "heads: a1\n"),
            ("findings-1-cursor.md", "heads: a2\n"),
        ]);
        assert!(read_in(&bare, 1, &one()).is_err());
        for heads in ["", "heads: a1,a2\n", "heads: \n"] {
            let mut bad = agree.clone();
            bad.insert("findings-1-cursor.md".to_owned(), heads.to_owned());
            let error = read_in(&bad, 1, &one()).expect_err("no heads");
            assert!(error.starts_with("findings-1-cursor.md has no"), "{error}");
        }
        // A round no reviewer answered read nothing, and is no baseline.
        let mut two = agree;
        two.insert(
            "inputs-2.md".to_owned(),
            record.replace("round: 1", "round: 2"),
        );
        assert_eq!(read_in(&two, 2, &one()), Ok(None));
        let newest = newest(&two, 2, &one()).expect("records").expect("one");
        assert_eq!(newest.round, 1);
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
        let start = |files: &Files| starting(files, 3, 2, &one()).expect("start");
        // The red round 2 read nothing: its check starts at round 1's head.
        assert_eq!(start(&had), Some(vec!["a1".to_owned()]));
        // After agreement the file holds the agreed head.
        had.insert("after-3.md".to_owned(), "after: 2\n".to_owned());
        assert_eq!(start(&had), Some(vec!["b1".to_owned()]));
        // With no reading, the findings checked say what they were read at.
        had.remove("after-3.md");
        had.remove("findings-1-codex.md");
        assert_eq!(start(&had), Some(vec!["b1".to_owned()]));
        had.remove("findings-2.md");
        assert_eq!(start(&had), None);
    }

    #[test]
    fn a_check_is_planned_among_the_first_reviews_reviewers() {
        let had = files(&[
            ("findings-1-cursor.md", "heads: a1\n"),
            ("findings-1-opus.md", "heads: a1\n"),
            (
                "triage-1.md",
                "## 1. accepted: x\nraised: opus-1\n## 2. accepted: y\nraised: codex-1\n",
            ),
            (
                "findings-1.md",
                "heads: a1\n## 1. blocking: x\n## 2. blocking: y\n",
            ),
        ]);
        // Codex failed the first review, so what none of the others raised is
        // the next one's.
        let panel = ["codex", "cursor"].map(str::to_owned);
        let plan = plan(&had, (2, 1), &panel).expect("plan");
        assert_eq!(plan, [share("cursor", &[2]), share("opus", &[1])]);
        let inputs = Inputs {
            plan,
            ..record(2, "a1")
        };
        assert_eq!(inputs.planned("opus", &[1]), Ok(()));
        for (reviewer, findings) in [("opus", &[1, 2][..]), ("codex", &[2])] {
            assert!(inputs.planned(reviewer, findings).is_err(), "{reviewer}");
        }
    }

    #[test]
    fn recovered_additions_are_of_the_record_chosen() {
        let (ours, theirs) = (record(1, "a1").text(), record(1, "a2").text());
        let mut comments = Vec::new();
        let mut post = |name: &str, text: &str| {
            let body =
                crate::implement_epic::rounds::compose_protocol_two_comment("s1", name, "x", text);
            comments.push(crate::implement_epic::rounds::IdComment {
                id: (comments.len() + 1).to_string(),
                author: "me".to_owned(),
                body: body.expect("body"),
            });
        };
        post("inputs-1.md", &ours.replace("step: s1", "step: s2"));
        post("inputs-1.md", &ours);
        post("inputs-1.md", &theirs);
        for record in [&theirs, &ours] {
            for reviewer in ["codex", "cursor"] {
                let (name, text) = assignment(record, 1, reviewer, &[1]);
                post(&name, &text);
            }
            let (name, text) = ended_call(record, (1, "codex"), ("codex", 1), "now", "ok");
            post(&name, &text);
        }
        let selection = crate::implement_epic::rounds::select("s1", &comments, "me");
        assert_eq!(selection.files["inputs-1.md"], ours);
        assert_eq!(selection.files.len(), 4, "{:?}", selection.files);
        for (name, text) in &selection.files {
            assert_eq!(fault("s1", name, text, &selection.files), None, "{name}");
        }
        let skipped = |why: &str| {
            let of = |line: &&String| line.ends_with(why);
            selection.skipped.iter().filter(of).count()
        };
        assert_eq!(skipped("another step's record"), 1);
        assert_eq!(skipped("of another record than its round's"), 3);
    }

    #[test]
    fn a_steps_branch_is_named_for_its_issue() {
        assert!(branch_of("5-inputs", "o/app#5") && branch_of("me/5-inputs", "o/app#5"));
        for branch in ["up", "55-inputs", "5", "inputs-5"] {
            assert!(!branch_of(branch, "o/app#5"), "{branch}");
        }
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
