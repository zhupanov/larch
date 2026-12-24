//! The round record's forms, a round's one reading and a check's start.

#[cfg(test)]
mod inputs_tests {
    use super::super::*;

    fn pr(number: u32, head: &str) -> PrInput {
        PrInput {
            reference: format!("o/app#{number}"),
            head: head.repeat(20),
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

    /// `heads: ` and full ids, each written here as its first two digits.
    fn heads(short: &[&str]) -> String {
        let full: Vec<String> = short.iter().map(|head| head.repeat(20)).collect();
        format!("heads: {}\n", full.join(","))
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
        assert!(
            fault("s1", "inputs-3.md", &text, &Files::new()).is_none()
                && fault("s1", "inputs-4.md", &text, &Files::new()).is_some()
        );
    }

    #[test]
    fn an_addition_is_named_by_what_it_holds() {
        let text = record(3, "a1").text();
        let (name, part) = assignment(&text, 3, "codex", &[1, 4]);
        assert_eq!(name, "inputs-3-codex.md");
        let files = files(&[("inputs-3.md", &text)]);
        let good = |name: &str, text: &str| fault("s1", name, text, &files).is_none();
        assert!(good(&name, &part) && !good("inputs-3-cursor.md", &part));
        let (name, call) = ended_call(&text, (3, "codex"), ("opus", 2), ("now", "now"), "failed");
        assert!(good(&name, &call));
        assert!(!good(&name, &call.replace("failed", "ok")));
        // The name alone tells an addition: a whole record in its text does not
        // spare it the digest.
        let other = record(3, "a2").text();
        let (name, part) = assignment(&other, 3, "codex", &[1]);
        assert!(!good(&name, &format!("{part}{text}")));
        assert!(!good("inputs-03.md", &text) && !good("inputs-+3.md", &text));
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
                .is_some_and(|why| why.contains(&format!(
                    "head {}, not {}",
                    "a1".repeat(20),
                    "a2".repeat(20)
                )))
        );
    }

    #[test]
    fn readings_of_two_heads_make_no_round() {
        let record = record(1, "a1").text();
        let agree = files(&[
            ("inputs-1.md", &record),
            ("findings-1-codex.md", &heads(&["a1"])),
        ]);
        assert_eq!(read_in(&agree, 1, &one()), Ok(Some(vec!["a1".repeat(20)])));
        let error = read_in(&agree, 1, &["o/app#2".to_owned()]).expect_err("another PR");
        assert_eq!(error, "round 1 read o/app#1, not o/app#2");
        let bare = files(&[
            ("findings-1-codex.md", &heads(&["a1"])),
            ("findings-1-cursor.md", &heads(&["a2"])),
        ]);
        let error = read_in(&bare, 1, &one()).expect_err("two heads");
        assert!(
            error.ends_with("the change needs a fresh review"),
            "{error}"
        );
        for text in [
            String::new(),
            heads(&["a1", "a2"]),
            "heads: \n".to_owned(),
            // Two lines, a short id and a branch.
            format!("{}{}", heads(&["a1"]), heads(&["a2"])),
            format!("{0}{0}", heads(&["a1"])),
            "heads: a1a1a1a\n".to_owned(),
            "heads: main\n".to_owned(),
        ] {
            let mut bad = agree.clone();
            bad.insert("findings-1-cursor.md".to_owned(), text);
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
        let red = format!("{}\n## 1. blocking: the job t failed\n-\n", heads(&["b1"]));
        let mut had = files(&[
            ("findings-1-codex.md", &heads(&["a1"])),
            ("findings-2.md", &red),
        ]);
        let start = |files: &Files| starting(files, 3, 2, &one()).expect("start");
        // The red round 2 read nothing: its check starts at round 1's head.
        assert_eq!(start(&had), Some(vec!["a1".repeat(20)]));
        // After agreement the file holds the agreed head.
        had.insert("after-3.md".to_owned(), "after: 2\n".to_owned());
        assert_eq!(start(&had), Some(vec!["b1".repeat(20)]));
        // The mark on any other list makes none of its heads agreed.
        had.insert("findings-2.md".to_owned(), red.replace("the job t", "x"));
        assert_eq!(start(&had), Some(vec!["a1".repeat(20)]));
        // With no reading, a compiled list alone shows nobody read its heads.
        had.remove("after-3.md");
        had.remove("findings-1-codex.md");
        assert_eq!(start(&had), None);
        had.insert("findings-2.md".to_owned(), red);
        assert_eq!(start(&had), None);
    }

    #[test]
    fn a_checks_prs_are_its_sources_in_order_answered_or_not() {
        let prs = ["o/app#1", "o/app#2"].map(str::to_owned);
        let swapped = [prs[1].clone(), prs[0].clone()];
        let mut two = record(1, "a1");
        two.prs.push(pr(2, "b1"));
        for role in ["review", PANEL] {
            two.role = role.to_owned();
            let mut had = files(&[
                ("inputs-1.md", &two.text()),
                (
                    "findings-1.md",
                    &format!("{}\n## 1. blocking: x\n", heads(&["a1", "b1"])),
                ),
            ]);
            let error = starting(&had, 2, 1, &swapped).expect_err("another order");
            assert_eq!(error, "round 1 read o/app#1,o/app#2, not o/app#2,o/app#1");
            assert_eq!(starting(&had, 2, 1, &prs), Ok(None));
            had.insert("findings-1-codex.md".to_owned(), heads(&["a1", "b1"]));
            assert!(starting(&had, 2, 1, &swapped).is_err());
            assert!(starting(&had, 2, 1, &prs).expect("read").is_some());
        }
    }

    #[test]
    fn a_check_is_planned_among_the_first_reviews_reviewers() {
        let had = files(&[
            ("findings-1-cursor.md", &heads(&["a1"])),
            ("findings-1-opus.md", &heads(&["a1"])),
            (
                "triage-1.md",
                "## 1. accepted: x\nraised: opus-1\n## 2. accepted: y\nraised: codex-1\n",
            ),
            (
                "findings-1.md",
                &format!("{}## 1. blocking: x\n## 2. blocking: y\n", heads(&["a1"])),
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
    fn a_check_keeps_the_first_reviews_order() {
        let mut first = record(1, "a1");
        first.panel = ["codex", "cursor", "opus", "fable"]
            .map(str::to_owned)
            .to_vec();
        let mut had = files(&[
            ("inputs-1.md", &first.text()),
            ("findings-1-fable.md", &heads(&["a1"])),
            ("findings-1-opus.md", &heads(&["a1"])),
            (
                "findings-1.md",
                &format!("{}## 1. blocking: x\n", heads(&["a1"])),
            ),
        ]);
        assert_eq!(first_panel("s1", &had, 2), Some(first.panel.clone()));
        assert_eq!(first_panel("s2", &had, 2), None);
        // Opus was of the panel, stood in for Codex, or no panel is known.
        let stood_in = ["codex", "cursor", "fable"].map(str::to_owned);
        for panel in [&first.panel[..], &stood_in, &[]] {
            let plan = plan(&had, (2, 1), panel).expect("plan");
            assert_eq!(plan, [share("opus", &[1])], "{panel:?}");
        }
        first.panel = ["fable", "opus"].map(str::to_owned).to_vec();
        had.insert("inputs-1.md".to_owned(), first.text());
        let panel = first_panel("s1", &had, 2).expect("panel");
        let plan = plan(&had, (2, 1), &panel).expect("plan");
        assert_eq!(plan, [share("fable", &[1])]);
    }

    /// #9765: a failed job's round and its check by codex come before the first
    /// review, whose own check is still its two reviewers'.
    #[test]
    fn a_check_before_the_first_review_is_no_review() {
        let review = heads(&["a1"]) + "result: none\n";
        let raised = heads(&["a1"]) + "## 1. blocking: x\n";
        let settled = heads(&["a1"]) + "settled: 1\nlater: none\n";
        let mut had = files(&[
            ("findings-1.md", "## 1. blocking: the job test failed\nu\n"),
            ("findings-2-codex.md", &settled),
            ("findings-2.md", &settled),
            ("findings-3-codex.md", &review),
            ("findings-3-cursor.md", &raised),
            ("triage-3.md", "## 1. accepted: x\nraised: cursor-1\n"),
            ("findings-3.md", &raised),
        ]);
        let of = |round: u32, role: &str| Inputs {
            role: role.to_owned(),
            panel: ["codex", "cursor"].map(str::to_owned).to_vec(),
            ..record(round, "a1")
        };
        for recorded in [false, true] {
            if recorded {
                for (round, role) in [(2, "check"), (3, REVIEW)] {
                    had.insert(Inputs::file(round), of(round, role).text());
                }
                assert_eq!(first_panel("s1", &had, 4), Some(of(3, REVIEW).panel));
            }
            assert_eq!(parties(&had, 4), ["codex", "cursor"], "{recorded}");
            let plan = plan(&had, (4, 3), &[]).expect("plan");
            assert_eq!(plan, [share("cursor", &[1])], "{recorded}");
        }
        // Its mark or its record alone tells a check.
        had.insert("findings-2-codex.md".to_owned(), review);
        had.remove("inputs-3.md");
        assert_eq!(parties(&had, 4), ["codex", "cursor"], "by its record");
        had.remove("inputs-2.md");
        assert_eq!(parties(&had, 4), ["codex"]);
        had.insert("after-2.md".to_owned(), "after: 1\n".to_owned());
        assert_eq!(parties(&had, 4), ["codex", "cursor"], "by its mark");
    }

    #[test]
    fn only_a_records_own_file_is_a_record() {
        let quoted = record(1, "a1").text().replace("#1", "#9");
        let had = files(&[
            ("findings-1-codex.md", &quoted),
            ("inputs-1-codex.md", &quoted),
            ("inputs-1.md", &record(1, "a1").text()),
            (
                "inputs-2.md",
                &record(2, "a1").text().replace("step: s1", "step: s2"),
            ),
        ]);
        let known: Vec<String> = records("s1", &had)
            .flat_map(|had| had.references())
            .collect();
        assert_eq!(known, one());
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
            let (name, text) = ended_call(record, (1, "codex"), ("codex", 1), ("now", "now"), "ok");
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
