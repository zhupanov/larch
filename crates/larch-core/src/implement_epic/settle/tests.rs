#[cfg(test)]
mod settle_tests {
    use super::super::*;

    type Files = BTreeMap<String, String>;

    /// A round-1 triage over `reviewers`, each raising one blocking finding, all
    /// in contested item 1 with fixes 1a (raised by all) and 1b (by the first).
    fn world(reviewers: &[&str]) -> Files {
        let raised: Vec<String> = reviewers.iter().map(|name| format!("{name}-1")).collect();
        let raised = raised.join(", ");
        let triage = format!(
            "heads: abc123\nreviewers: {}\n## 1. contested: the parser drops a line\nraised: {raised}\nseverity: blocking\nfix 1a ({raised}): keep the line\nfix 1b ({}-1): rewrite the parser\nfix 1c (): leave a comment\nwhy: line 12 keeps it\n",
            reviewers.join(" "),
            reviewers[0]
        );
        let mut files = Files::new();
        files.insert("triage-1.md".to_owned(), triage);
        for reviewer in reviewers {
            files.insert(
                format!("findings-1-{reviewer}.md"),
                "## 1. blocking: the parser drops a line\nmore text\n".to_owned(),
            );
        }
        files
    }

    /// One ballot: `keep`, `drop`, `amend <id>` or `amend new` (given a fix),
    /// blocking unless the choice ends in `/nb`.
    fn ballot(m: u32, party: &str, choice: &str) -> String {
        let (choice, severity) = choice
            .strip_suffix("/nb")
            .map_or((choice, "blocking"), |choice| (choice, "not blocking"));
        if choice == "amend new" {
            format!("## {m}. amend new: a better way\nseverity: {severity}\nfix: {party}'s way\n")
        } else {
            format!("## {m}. {choice}\nseverity: {severity}\n")
        }
    }

    /// Every party's ballot on item 1 in discussion `k`.
    fn cast(files: &mut Files, k: u32, votes: &[(&str, &str)]) {
        for (party, choice) in votes {
            put(files, k, party, &ballot(1, party, choice));
        }
    }

    fn put(files: &mut Files, k: u32, party: &str, text: &str) {
        files.insert(format!("vote-1-{k}-{party}.md"), text.to_owned());
    }

    fn lines(files: &Files) -> Vec<String> {
        settle(1, files, false).unwrap_or_else(|faults| panic!("refused: {faults:?}"))
    }

    fn item(files: &Files, m: u32) -> String {
        lines(files)
            .into_iter()
            .find(|line| line.starts_with(&format!("item\t{m}\t")))
            .unwrap_or_else(|| panic!("no item {m}"))
    }

    fn due(files: &Files) -> String {
        lines(files).last().cloned().unwrap_or_default()
    }

    fn refused(files: &Files, round: u32, want: &str) {
        match settle(round, files, false) {
            Ok(lines) => panic!("not refused, printed {lines:?}"),
            Err(faults) => assert!(
                faults.iter().any(|fault| fault.contains(want)),
                "want `{want}` among {faults:?}"
            ),
        }
    }

    const TWO: [&str; 1] = ["codex"];
    const THREE: [&str; 2] = ["codex", "cursor"];
    const FOUR: [&str; 3] = ["codex", "cursor", "fable"];
    const FIVE: [&str; 4] = ["codex", "cursor", "fable", "gemini"];

    // Acceptance 1 and 2.

    /// #9766: a raiser's blocker is lowered by a vote, never by the owner,
    /// however many raised it; a triage completed before stays as it is.
    #[test]
    fn only_a_vote_lowers_a_raisers_blocker() {
        let lowered = |kind: &str, raised: &str| {
            Files::from([
                (
                    "triage-1.md".to_owned(),
                    format!(
                        "reviewers: codex cursor\n## 1. {kind}: one\nraised: {raised}\nseverity: not blocking\nfix 1a (codex-1): a\n"
                    ),
                ),
                (
                    "findings-1-codex.md".to_owned(),
                    "## 1. blocking: x\n".to_owned(),
                ),
                (
                    "findings-1-cursor.md".to_owned(),
                    if raised.contains("cursor") {
                        "## 1. not blocking: x\n"
                    } else {
                        "result: none\n"
                    }
                    .to_owned(),
                ),
            ])
        };
        let want = "item 1 is accepted as not blocking, and `codex-1` is blocking";
        for raised in ["codex-1", "cursor-1, codex-1"] {
            refused(&lowered("accepted", raised), 1, want);
            let mut files = lowered("contested", raised);
            for party in ["owner", "codex", "cursor"] {
                files.insert(
                    format!("vote-1-1-{party}.md"),
                    "## 1. keep: real\nseverity: not blocking\n".to_owned(),
                );
            }
            assert_eq!(lines(&files)[0], "item\t1\tfix\t1a\tnot blocking\tagreed 1");
        }
        let mut files = lowered("accepted", "codex-1");
        files.insert(
            "findings-1.md".to_owned(),
            "## 1. not blocking: x\n".to_owned(),
        );
        // A list compiled under an earlier larch stays, answered or not.
        assert!(settle(1, &files, false).is_ok());
        files.insert("inputs-1.md".to_owned(), "round: 1\n".to_owned());
        assert!(settle(1, &files, false).is_ok());
        // From this larch's first record on, no answer and no round frees one.
        let held = inputs::Inputs::default().text();
        files.insert("inputs-1.md".to_owned(), held);
        refused(&files, 1, want);
        files.insert("answers-1.md".to_owned(), String::new());
        files.insert(
            "findings-2.md".to_owned(),
            "## 1. blocking: the job test failed\n".to_owned(),
        );
        refused(&files, 1, want);
    }

    #[test]
    fn accepted_items_alone_are_fixed_with_their_first_fix() {
        let mut files = Files::new();
        files.insert(
            "triage-1.md".to_owned(),
            "reviewers: codex cursor\n## 1. accepted: one\nraised: codex-1, cursor-1\nseverity: not blocking\nfix 1a (codex-1): a\nfix 1b (cursor-1, codex-1): b\n## 2. accepted: two\nraised: codex-2\nseverity: blocking\nfix 2a (codex-2): c\n".to_owned(),
        );
        files.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. not blocking: x\n## 2. blocking: y\n".to_owned(),
        );
        files.insert(
            "findings-1-cursor.md".to_owned(),
            "## 1. not blocking: x\n".to_owned(),
        );
        assert_eq!(
            lines(&files),
            [
                "item\t1\tfix\t1a\tnot blocking\taccepted",
                "item\t2\tfix\t2a\tblocking\taccepted",
                "settled accepted 2 agreed 0 majority 0 tie 0 dropped 0 open 0",
                "due compile",
            ]
        );
    }

    #[test]
    fn a_contested_item_with_no_vote_is_open() {
        let files = world(&THREE);
        assert_eq!(
            lines(&files),
            [
                "item\t1\topen\t-\t-\topen",
                "settled accepted 0 agreed 0 majority 0 tie 0 dropped 0 open 1",
                "due discuss 1",
            ]
        );
    }

    // Acceptance 3: the threshold.

    #[test]
    fn two_parties_must_both_agree() {
        let mut files = world(&TWO);
        cast(&mut files, 1, &[("owner", "keep"), ("codex", "keep")]);
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
        let mut files = world(&TWO);
        cast(&mut files, 1, &[("owner", "keep"), ("codex", "drop")]);
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        assert_eq!(due(&files), "due discuss 2");
    }

    #[test]
    fn three_parties_settle_with_all_but_one() {
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[("owner", "keep"), ("codex", "keep"), ("cursor", "drop")],
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[("owner", "drop"), ("codex", "drop"), ("cursor", "keep")],
        );
        assert_eq!(item(&files, 1), "item\t1\tdrop\t-\t-\tagreed 1");
        assert_eq!(
            lines(&files)[1],
            "settled accepted 0 agreed 1 majority 0 tie 0 dropped 1 open 0"
        );
        assert_eq!(due(&files), "due compile");
    }

    #[test]
    fn four_parties_settle_with_three_and_a_two_one_one_split_stays_open() {
        let mut files = world(&FOUR);
        cast(
            &mut files,
            1,
            &[
                ("owner", "keep"),
                ("codex", "keep"),
                ("cursor", "keep/nb"),
                ("fable", "drop/nb"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        let mut files = world(&FOUR);
        cast(
            &mut files,
            1,
            &[
                ("owner", "keep"),
                ("codex", "keep"),
                ("cursor", "keep"),
                ("fable", "drop"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
        let mut files = world(&FOUR);
        cast(
            &mut files,
            1,
            &[
                ("owner", "drop"),
                ("codex", "drop"),
                ("cursor", "keep"),
                ("fable", "amend 1b"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        assert_eq!(due(&files), "due discuss 2");
    }

    #[test]
    fn five_parties_three_of_five_settle_only_after_the_second_round_as_majority() {
        let votes = [
            ("owner", "keep"),
            ("codex", "keep"),
            ("cursor", "keep"),
            ("fable", "drop"),
            ("gemini", "drop"),
        ];
        let mut files = world(&FIVE);
        cast(&mut files, 1, &votes);
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        assert_eq!(due(&files), "due discuss 2");
        cast(&mut files, 2, &votes);
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tmajority");
        assert_eq!(
            lines(&files)[1],
            "settled accepted 0 agreed 0 majority 1 tie 0 dropped 0 open 0"
        );
        let mut files = world(&FIVE);
        let drops = [
            ("owner", "drop"),
            ("codex", "drop"),
            ("cursor", "drop/nb"),
            ("fable", "keep"),
            ("gemini", "keep"),
        ];
        cast(&mut files, 1, &drops);
        cast(&mut files, 2, &drops);
        assert_eq!(item(&files, 1), "item\t1\tdrop\t-\t-\tmajority");
    }

    // Acceptance 4: ties after the second round.

    #[test]
    fn a_fix_and_drop_tie_after_the_second_round_is_fix() {
        let votes = [
            ("owner", "keep"),
            ("codex", "keep"),
            ("cursor", "drop"),
            ("fable", "drop"),
        ];
        let mut files = world(&FOUR);
        cast(&mut files, 1, &votes);
        cast(&mut files, 2, &votes);
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\ttie");
        assert_eq!(
            lines(&files)[1],
            "settled accepted 0 agreed 0 majority 0 tie 1 dropped 0 open 0"
        );
    }

    #[test]
    fn a_severity_tie_after_the_second_round_is_blocking() {
        let votes = [
            ("owner", "keep"),
            ("codex", "keep/nb"),
            ("cursor", "keep"),
            ("fable", "keep/nb"),
        ];
        let mut files = world(&FOUR);
        cast(&mut files, 1, &votes);
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        cast(&mut files, 2, &votes);
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\ttie");
    }

    // Acceptance 5: which fix.

    #[test]
    fn the_one_amendment_beside_keeps_wins() {
        let mut files = world(&FOUR);
        cast(
            &mut files,
            1,
            &[
                ("owner", "keep"),
                ("codex", "keep"),
                ("cursor", "keep"),
                ("fable", "amend 1b"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1b\tblocking\tagreed 1");
    }

    #[test]
    fn a_three_way_split_of_amendments_goes_to_the_base_fix() {
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "amend 1c"),
                ("codex", "amend 1b"),
                ("cursor", "amend 1a"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
    }

    #[test]
    fn three_new_fixes_and_no_ballot_naming_the_base_go_to_the_owners() {
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "amend new"),
                ("codex", "amend new"),
                ("cursor", "amend new"),
            ],
        );
        assert_eq!(
            item(&files, 1),
            "item\t1\tfix\t1.1.owner\tblocking\tagreed 1"
        );
    }

    #[test]
    fn with_the_owner_voting_drop_the_first_reviewer_in_the_line_wins() {
        let mut files = world(&["fable", "cursor", "codex"]);
        cast(
            &mut files,
            1,
            &[
                ("owner", "drop"),
                ("codex", "amend new"),
                ("cursor", "amend new"),
                ("fable", "amend new"),
            ],
        );
        assert_eq!(
            item(&files, 1),
            "item\t1\tfix\t1.1.fable\tblocking\tagreed 1"
        );
    }

    #[test]
    fn a_keep_beside_tied_amendments_goes_to_the_base_fix() {
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "keep"),
                ("codex", "amend 1b"),
                ("cursor", "amend new"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
    }

    #[test]
    fn an_amend_of_the_base_beside_tied_amendments_goes_to_the_base_fix() {
        let mut files = world(&FIVE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "amend 1a"),
                ("codex", "amend 1b"),
                ("cursor", "amend 1b"),
                ("fable", "amend 1c"),
                ("gemini", "amend 1c"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
    }

    // Acceptance 6: competing base fixes.

    fn base_world(fix_lines: &str) -> Files {
        let mut files = Files::new();
        files.insert(
            "triage-1.md".to_owned(),
            format!(
                "reviewers: codex cursor\n## 1. contested: x\nraised: codex-1, cursor-1\nseverity: blocking\n{fix_lines}"
            ),
        );
        files.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. blocking: x\n".to_owned(),
        );
        files.insert(
            "findings-1-cursor.md".to_owned(),
            "## 1. blocking: x\n".to_owned(),
        );
        cast(
            &mut files,
            1,
            &[("owner", "keep"), ("codex", "keep"), ("cursor", "keep")],
        );
        files
    }

    #[test]
    fn the_base_fix_has_the_most_raisers_then_comes_first() {
        let files = base_world("fix 1a (codex-1): a\nfix 1b (codex-1, cursor-1): b\n");
        assert_eq!(item(&files, 1), "item\t1\tfix\t1b\tblocking\tagreed 1");
        let files = base_world("fix 1a (codex-1): a\nfix 1b (cursor-1): b\n");
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
    }

    // Acceptance 7: what an amend may name.

    #[test]
    fn a_first_round_new_fix_is_voted_on_by_its_id_in_the_second() {
        let mut files = world(&FOUR);
        cast(
            &mut files,
            1,
            &[
                ("owner", "keep"),
                ("codex", "amend new"),
                ("cursor", "drop"),
                ("fable", "drop"),
            ],
        );
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        cast(
            &mut files,
            2,
            &[
                ("owner", "amend 1.1.codex"),
                ("codex", "amend 1.1.codex"),
                ("cursor", "amend 1.1.codex"),
                ("fable", "drop"),
            ],
        );
        assert_eq!(
            item(&files, 1),
            "item\t1\tfix\t1.1.codex\tblocking\tagreed 2"
        );
    }

    #[test]
    fn an_amend_of_the_owners_same_round_new_fix_counts() {
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "amend new"),
                ("codex", "amend 1.1.owner"),
                ("cursor", "keep"),
            ],
        );
        assert_eq!(
            item(&files, 1),
            "item\t1\tfix\t1.1.owner\tblocking\tagreed 1"
        );
    }

    #[test]
    fn an_amend_of_a_fix_its_party_never_proposed_is_refused() {
        let mut files = world(&FOUR);
        cast(
            &mut files,
            1,
            &[
                ("owner", "keep"),
                ("codex", "keep"),
                ("cursor", "drop"),
                ("fable", "drop"),
            ],
        );
        cast(
            &mut files,
            2,
            &[
                ("owner", "keep"),
                ("codex", "amend 1.1.cursor"),
                ("cursor", "drop"),
                ("fable", "drop"),
            ],
        );
        refused(
            &files,
            1,
            "vote-1-2-codex.md: item 1's `amend 1.1.cursor` names an unknown fix",
        );
    }

    #[test]
    fn an_amend_of_a_later_round_or_another_partys_same_round_fix_is_refused() {
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "amend new"),
                ("codex", "amend 1.2.owner"),
                ("cursor", "keep"),
            ],
        );
        refused(&files, 1, "`amend 1.2.owner` names an unknown fix");
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "amend 1.1.codex"),
                ("codex", "amend new"),
                ("cursor", "keep"),
            ],
        );
        refused(&files, 1, "`amend 1.1.codex` names an unknown fix");
    }

    #[test]
    fn a_zero_padded_amend_is_refused() {
        let mut files = world(&THREE);
        cast(
            &mut files,
            1,
            &[
                ("owner", "amend new"),
                ("codex", "amend 01.1.owner"),
                ("cursor", "amend 01a"),
            ],
        );
        refused(&files, 1, "`amend 01.1.owner` names an unknown fix");
        refused(&files, 1, "`amend 01a` names an unknown fix");
    }

    // Acceptance 8: a frozen item.

    #[test]
    fn a_frozen_items_later_ballots_are_ignored_even_ill_formed() {
        let mut files = Files::new();
        files.insert(
            "triage-1.md".to_owned(),
            "reviewers: codex\n## 1. contested: first\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): a\n## 2. contested: second\nraised: codex-2\nseverity: blocking\nfix 2a (codex-2): b\n".to_owned(),
        );
        files.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. blocking: x\n## 2. blocking: y\n".to_owned(),
        );
        for (party, second) in [("owner", "keep"), ("codex", "drop")] {
            let text = format!("{}{}", ballot(1, party, "keep"), ballot(2, party, second));
            put(&mut files, 1, party, &text);
        }
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
        assert_eq!(item(&files, 2), "item\t2\topen\t-\t-\topen");
        for party in ["owner", "codex"] {
            let text = format!("## 1. whatever\n## 1. again\n{}", ballot(2, party, "keep"));
            put(&mut files, 2, party, &text);
        }
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
        assert_eq!(item(&files, 2), "item\t2\tfix\t2a\tblocking\tagreed 2");
        assert_eq!(due(&files), "due compile");
    }

    // Acceptance 9: a failed party.

    #[test]
    fn a_none_file_is_no_party_in_each_round() {
        let mut files = world(&FOUR);
        cast(
            &mut files,
            1,
            &[("owner", "keep"), ("codex", "keep"), ("cursor", "drop")],
        );
        put(
            &mut files,
            1,
            "fable",
            "heads: abc\nnone: the call timed out twice\n",
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
    }

    #[test]
    fn a_party_none_in_the_first_round_counts_in_the_second() {
        let mut files = world(&THREE);
        cast(&mut files, 1, &[("owner", "keep"), ("codex", "drop")]);
        put(&mut files, 1, "cursor", "none: no answer\n");
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        cast(
            &mut files,
            2,
            &[("owner", "keep"), ("codex", "drop"), ("cursor", "keep")],
        );
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 2");
    }

    // Acceptance 10: an outage.

    fn outage(k: u32) -> Files {
        let mut files = world(&THREE);
        if k == 2 {
            cast(&mut files, 1, &[("owner", "keep"), ("codex", "drop")]);
            put(&mut files, 1, "cursor", "none: cursor is slow\n");
        }
        put(&mut files, k, "codex", "none: codex is down\n");
        put(&mut files, k, "cursor", "none: cursor is down\n");
        files
    }

    #[test]
    fn an_outage_waits_for_the_stand_in_in_each_round() {
        for k in [1, 2] {
            let mut files = outage(k);
            cast(&mut files, k, &[("owner", "keep")]);
            let printed = lines(&files);
            assert!(
                printed.contains(&format!("outage {k} opus due")),
                "{printed:?}"
            );
            assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
            assert_eq!(due(&files), format!("due discuss {k}"));
        }
    }

    #[test]
    fn the_stand_ins_keep_splits_and_its_drop_agrees() {
        for k in [1, 2] {
            let mut files = outage(k);
            cast(&mut files, k, &[("owner", "drop"), ("opus", "keep")]);
            assert!(lines(&files).contains(&format!("outage {k} opus voted")));
            let want = if k == 1 {
                "item\t1\topen\t-\t-\topen"
            } else {
                "item\t1\tfix\t1a\tblocking\ttie"
            };
            assert_eq!(item(&files, 1), want);
            let mut files = outage(k);
            cast(&mut files, k, &[("owner", "drop"), ("opus", "drop")]);
            assert_eq!(item(&files, 1), format!("item\t1\tdrop\t-\t-\tagreed {k}"));
        }
    }

    #[test]
    fn with_the_stand_in_failed_too_every_open_item_settles_fix() {
        for k in [1, 2] {
            let mut files = outage(k);
            let triage =
                files["triage-1.md"].replace("severity: blocking", "severity: not blocking");
            files.insert("triage-1.md".to_owned(), triage);
            cast(&mut files, k, &[("owner", "drop")]);
            put(&mut files, k, "opus", "none: opus is down too\n");
            let printed = lines(&files);
            assert!(printed.contains(&format!("outage {k} fix")), "{printed:?}");
            assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tnot blocking\ttie");
            assert_eq!(due(&files), "due compile");
        }
    }

    #[test]
    fn with_opus_in_the_triage_an_outage_settles_fix() {
        let mut files = world(&["codex", "opus"]);
        cast(&mut files, 1, &[("owner", "drop")]);
        put(&mut files, 1, "codex", "none: down\n");
        put(&mut files, 1, "opus", "none: down\n");
        let printed = lines(&files);
        assert!(printed.contains(&"outage 1 fix".to_owned()), "{printed:?}");
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\ttie");
    }

    #[test]
    fn the_stand_ins_ballots_beside_a_reviewers_count_for_no_one() {
        let mut files = world(&TWO);
        cast(
            &mut files,
            1,
            &[("owner", "keep"), ("codex", "drop"), ("opus", "keep")],
        );
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        assert!(!lines(&files).iter().any(|line| line.starts_with("outage")));
    }

    #[test]
    fn the_stand_ins_new_fix_is_adoptable_later_only_with_a_fix_line() {
        let mut files = world(&TWO);
        cast(
            &mut files,
            1,
            &[("owner", "keep"), ("codex", "drop"), ("opus", "amend new")],
        );
        cast(
            &mut files,
            2,
            &[("owner", "amend 1.1.opus"), ("codex", "amend 1.1.opus")],
        );
        assert_eq!(
            item(&files, 1),
            "item\t1\tfix\t1.1.opus\tblocking\tagreed 2"
        );
        let mut files = world(&TWO);
        cast(&mut files, 1, &[("owner", "keep"), ("codex", "drop")]);
        put(
            &mut files,
            1,
            "opus",
            "## 1. amend new: no fix given\nseverity: blocking\n",
        );
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        cast(
            &mut files,
            2,
            &[("owner", "amend 1.1.opus"), ("codex", "amend 1.1.opus")],
        );
        refused(&files, 1, "`amend 1.1.opus` names an unknown fix");
    }

    // Acceptance 11: an incomplete round.

    #[test]
    fn a_round_missing_a_partys_file_decides_nothing_in_each_round() {
        let mut files = world(&THREE);
        cast(&mut files, 1, &[("owner", "drop"), ("codex", "drop")]);
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        assert_eq!(due(&files), "due discuss 1");
        cast(&mut files, 1, &[("owner", "keep")]);
        put(&mut files, 1, "cursor", "none: cursor is slow\n");
        assert_eq!(due(&files), "due discuss 2");
        cast(&mut files, 2, &[("owner", "drop"), ("cursor", "drop")]);
        assert_eq!(item(&files, 1), "item\t1\topen\t-\t-\topen");
        assert_eq!(due(&files), "due discuss 2");
    }

    // Acceptance 12: a panel round.

    const CHECK: &str = "settled: 1\nlater: none\n## 1. blocking: still broken\n## 2. blocking: new fault\n## 3. not blocking: style\n";

    fn panel(review_rounds: u32, items: &str) -> Files {
        let mut files = Files::new();
        files.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. blocking: x\n".to_owned(),
        );
        for m in 2..=review_rounds {
            files.insert(format!("findings-{m}.md"), CHECK.to_owned());
        }
        let round = review_rounds + 1;
        files.insert(
            format!("triage-{round}.md"),
            format!("reviewers: codex cursor\n{items}"),
        );
        files
    }

    const PANEL_ONE: &str = "## 1. contested: still broken\nraised: check-1\nseverity: blocking\nfix 1a (check-1): fix it\n";
    const PANEL_TWO: &str = "## 2. contested: new fault\nraised: check-2\nseverity: blocking\nfix 2a (check-2): fix that\n";

    #[test]
    fn a_panel_rounds_check_items_need_no_findings_files() {
        let files = panel(3, &format!("{PANEL_ONE}{PANEL_TWO}"));
        assert_eq!(
            settle(4, &files, false),
            Ok(vec![
                "item\t1\topen\t-\t-\topen".to_owned(),
                "item\t2\topen\t-\t-\topen".to_owned(),
                "settled accepted 0 agreed 0 majority 0 tie 0 dropped 0 open 2".to_owned(),
                "due discuss 1".to_owned(),
            ])
        );
    }

    // #9189: who may go to the panel.

    #[test]
    fn a_finding_with_check_rounds_left_is_no_panel_item() {
        refused(
            &panel(2, PANEL_ONE),
            3,
            "item 1 raises `check-1`, open in 1 check rounds of 2 while the step has a review round left",
        );
    }

    #[test]
    fn a_non_blocking_finding_past_its_cap_is_never_a_panel_item() {
        let three = "## 3. contested: style\nraised: check-3\nseverity: not blocking\nfix 3a (check-3): tidy it\n";
        refused(
            &panel(3, &format!("{PANEL_ONE}{PANEL_TWO}{three}")),
            4,
            "item 3 raises `check-3`, a finding that does not block",
        );
    }

    #[test]
    fn a_finding_goes_to_the_panel_once() {
        let mut files = panel(3, &format!("{PANEL_ONE}{PANEL_TWO}"));
        let triage = files.get("triage-4.md").cloned().unwrap_or_default();
        files.insert(
            "findings-4.md".to_owned(),
            "## 1. blocking: still broken\n".to_owned(),
        );
        files.insert("findings-5.md".to_owned(), CHECK.to_owned());
        files.insert("triage-6.md".to_owned(), triage);
        refused(
            &files,
            6,
            "item 1 raises `check-1`, which went to the panel in round 4: the panel's word is final",
        );
    }

    #[test]
    fn past_three_review_rounds_every_blocking_finding_of_the_last_check_is_an_item() {
        let files = panel(3, &format!("{PANEL_ONE}{PANEL_TWO}"));
        assert!(settle(4, &files, false).is_ok());
        let files = panel(3, PANEL_ONE);
        refused(
            &files,
            4,
            "the panel past the step's 3 review rounds has no contested item 2 raised by `check-2` alone",
        );
        let files = panel(
            3,
            &format!("{PANEL_ONE}{}", PANEL_TWO.replace("contested", "accepted")),
        );
        refused(&files, 4, "no contested item 2");
    }

    // #9141, rule 10: a migrated step's version-58 round counts toward the cap.

    #[test]
    fn a_migrated_steps_version_58_round_counts_toward_the_cap() {
        let mut files = Files::new();
        files.insert(
            "findings-1.md".to_owned(),
            "heads: abcdef1\nread: src/lib.rs\n## 1. blocking: off by one\n".to_owned(),
        );
        files.insert(
            "findings-2-codex.md".to_owned(),
            "## 1. blocking: x\n".to_owned(),
        );
        files.insert("findings-3.md".to_owned(), CHECK.to_owned());
        files.insert(
            "triage-4.md".to_owned(),
            format!("reviewers: codex cursor\n{PANEL_ONE}{PANEL_TWO}"),
        );
        assert!(settle(4, &files, true).is_ok());
        refused(
            &files,
            4,
            "item 1 raises `check-1`, open in 1 check rounds of 2 while the step has a review round left",
        );
    }

    /// Three review rounds, then round 4's check after agreement in check
    /// form, marked by `mark`'s files, and round 5's panel over `items`.
    fn after_agreement(mark: &[(&str, &str)], items: &str) -> Files {
        let mut files = panel(3, items);
        let triage = files.remove("triage-4.md").unwrap_or_default();
        files.insert("triage-5.md".to_owned(), triage);
        for (name, text) in mark {
            files.insert((*name).to_owned(), (*text).to_owned());
        }
        files
    }

    const AFTER_CHECK: &str = "settled: 1\nlater: none\n## 1. not blocking: style\n";

    #[test]
    fn a_panel_skips_the_check_after_agreement_in_either_form() {
        let items = format!("{PANEL_ONE}{PANEL_TWO}");
        let by_line = format!("after: 3\n{AFTER_CHECK}");
        let forms: [&[(&str, &str)]; 2] = [
            &[("findings-4.md", by_line.as_str())],
            &[("findings-4.md", AFTER_CHECK), ("after-4.md", "after: 3\n")],
        ];
        for mark in forms {
            let files = after_agreement(mark, &items);
            assert!(settle(5, &files, false).is_ok(), "{mark:?}");
            refused(
                &after_agreement(mark, PANEL_ONE),
                5,
                "has no contested item 2 raised by `check-2` alone",
            );
        }
    }

    // Acceptance 13: every refusal of rule 15.

    #[test]
    fn refuses_no_triage() {
        refused(&Files::new(), 1, "no triage-1.md");
    }

    #[test]
    fn refuses_no_reviewer() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].replace("reviewers: codex cursor", "reviewers:");
        files.insert("triage-1.md".to_owned(), triage);
        refused(
            &files,
            1,
            "triage-1.md names no reviewer in its `reviewers:` line",
        );
    }

    #[test]
    fn refuses_a_reviewer_named_twice_or_named_owner() {
        for reviewers in ["codex cursor codex", "codex cursor owner"] {
            let mut files = world(&THREE);
            let triage = files["triage-1.md"].replace(
                "reviewers: codex cursor",
                &format!("reviewers: {reviewers}"),
            );
            files.insert("triage-1.md".to_owned(), triage);
            let name = reviewers.rsplit(' ').next().unwrap_or_default();
            refused(
                &files,
                1,
                &format!(
                    "triage-1.md's `reviewers:` line names `{name}`, which is no reviewer's name or is named twice"
                ),
            );
        }
    }

    #[test]
    fn refuses_a_raised_id_that_is_no_finding_of_the_round() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].replace("raised: codex-1", "raised: codex-2, codex-1");
        files.insert("triage-1.md".to_owned(), triage);
        refused(
            &files,
            1,
            "item 1 raises `codex-2`, which is no finding of round 1",
        );
    }

    #[test]
    fn refuses_a_fix_id_given_twice() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].replace("fix 1b", "fix 1a");
        files.insert("triage-1.md".to_owned(), triage);
        refused(&files, 1, "item 1 has fix 1a twice");
    }

    #[test]
    fn refuses_a_heading_that_is_no_item_heading() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].clone();
        files.insert("triage-1.md".to_owned(), format!("{triage}## Notes\n"));
        refused(
            &files,
            1,
            "`## Notes` is no item heading: want `## <m>. accepted|contested: <one line>`",
        );
    }

    #[test]
    fn refuses_a_findings_file_of_an_unnamed_reviewer() {
        let mut files = world(&THREE);
        files.insert(
            "findings-1-gemini.md".to_owned(),
            "## 1. blocking: x\n".to_owned(),
        );
        refused(
            &files,
            1,
            "findings-1-gemini.md is of a reviewer the `reviewers:` line does not name",
        );
    }

    #[test]
    fn refuses_a_named_reviewer_with_no_findings_file() {
        let mut files = world(&THREE);
        files.remove("findings-1-cursor.md");
        refused(&files, 1, "reviewer cursor has no findings-1-cursor.md");
    }

    #[test]
    fn refuses_an_end_path_panel_missing_a_blocking_finding() {
        refused(
            &panel(3, PANEL_TWO),
            4,
            "has no contested item 1 raised by `check-1` alone",
        );
    }

    #[test]
    fn refuses_an_item_numbered_twice() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].clone();
        files.insert(
            "triage-1.md".to_owned(),
            format!("{triage}## 1. accepted: again\n"),
        );
        refused(&files, 1, "item 1 is numbered twice");
    }

    #[test]
    fn refuses_an_item_of_neither_kind() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].replace("contested:", "maybe:");
        files.insert("triage-1.md".to_owned(), triage);
        refused(&files, 1, "item 1 is of neither kind");
    }

    fn without(line: &str) -> Files {
        let mut files = world(&THREE);
        let mut triage = String::new();
        for kept in files["triage-1.md"].lines() {
            if !kept.starts_with(line) {
                triage.push_str(kept);
                triage.push('\n');
            }
        }
        files.insert("triage-1.md".to_owned(), triage);
        files
    }

    #[test]
    fn refuses_an_item_with_no_raised_line() {
        refused(&without("raised:"), 1, "item 1 has no `raised:` line");
    }

    #[test]
    fn refuses_an_item_with_no_severity_line() {
        refused(&without("severity:"), 1, "item 1 has no `severity:` line");
    }

    #[test]
    fn refuses_an_item_with_no_fix_line() {
        refused(&without("fix "), 1, "item 1 has no fix line");
    }

    #[test]
    fn refuses_a_fix_line_numbered_for_another_item() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].replace("fix 1b", "fix 2b");
        files.insert("triage-1.md".to_owned(), triage);
        refused(
            &files,
            1,
            "item 1 has fix line `fix 2b`, numbered for item 2",
        );
    }

    #[test]
    fn refuses_a_severity_of_neither_value() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].replace("severity: blocking", "severity: urgent");
        files.insert("triage-1.md".to_owned(), triage);
        refused(
            &files,
            1,
            "item 1's severity `urgent` is neither `blocking` nor `not blocking`",
        );
    }

    #[test]
    fn refuses_a_finding_in_no_item() {
        let mut files = world(&THREE);
        files.insert(
            "findings-1-codex.md".to_owned(),
            "## 1. blocking: x\n## 2. not blocking: y\n".to_owned(),
        );
        refused(&files, 1, "finding codex-2 is in no item");
    }

    #[test]
    fn refuses_a_finding_in_two_items() {
        let mut files = world(&THREE);
        let triage = files["triage-1.md"].clone();
        files.insert(
            "triage-1.md".to_owned(),
            format!("{triage}## 2. accepted: again\nraised: codex-1\nseverity: blocking\nfix 2a (codex-1): a\n"),
        );
        refused(&files, 1, "finding codex-1 is in two items: 1, 2");
    }

    #[test]
    fn refuses_a_vote_of_no_expected_party() {
        let mut files = world(&THREE);
        cast(&mut files, 1, &[("gemini", "keep")]);
        refused(
            &files,
            1,
            "vote-1-1-gemini.md is a vote of `gemini`, no expected party",
        );
    }

    #[test]
    fn refuses_a_none_with_no_reason() {
        let mut files = world(&THREE);
        put(&mut files, 1, "codex", "none:\n");
        refused(&files, 1, "vote-1-1-codex.md's `none:` gives no reason");
    }

    #[test]
    fn refuses_a_none_beside_ballots() {
        let mut files = world(&THREE);
        put(
            &mut files,
            1,
            "codex",
            &format!("none: down\n{}", ballot(1, "codex", "keep")),
        );
        refused(&files, 1, "vote-1-1-codex.md holds `none:` beside ballots");
    }

    #[test]
    fn a_none_counts_only_first_after_heads_and_alone() {
        let mut files = world(&THREE);
        put(
            &mut files,
            1,
            "codex",
            "none: down\nkeep\nseverity: blocking\n",
        );
        refused(
            &files,
            1,
            "vote-1-1-codex.md holds `none:` beside other lines",
        );
        let mut files = world(&THREE);
        put(&mut files, 1, "codex", "heads: a\nkeep\nnone: down\n");
        refused(&files, 1, "vote-1-1-codex.md has no ballot for open item 1");
        let mut files = world(&THREE);
        put(&mut files, 1, "codex", "heads: a\n\nnone: down\n");
        cast(&mut files, 1, &[("owner", "keep"), ("cursor", "keep")]);
        assert_eq!(item(&files, 1), "item\t1\tfix\t1a\tblocking\tagreed 1");
    }

    #[test]
    fn refuses_a_none_for_the_owner() {
        let mut files = world(&THREE);
        put(&mut files, 1, "owner", "none: tired\n");
        refused(
            &files,
            1,
            "vote-1-1-owner.md is `none:`, but the owner makes no call that can fail",
        );
    }

    #[test]
    fn refuses_a_complete_round_with_no_party() {
        let mut files = world(&["codex", "opus"]);
        for party in ["owner", "codex", "opus"] {
            put(&mut files, 1, party, "none: down\n");
        }
        refused(
            &files,
            1,
            "discussion 1 of round 1 is complete with no party",
        );
    }

    #[test]
    fn refuses_a_missing_ballot_for_an_open_item() {
        let mut files = world(&THREE);
        put(&mut files, 1, "codex", "heads: abc\n");
        refused(&files, 1, "vote-1-1-codex.md has no ballot for open item 1");
    }

    #[test]
    fn refuses_a_ballot_of_no_kind() {
        let mut files = world(&THREE);
        put(
            &mut files,
            1,
            "codex",
            "## 1. perhaps\nseverity: blocking\n",
        );
        refused(
            &files,
            1,
            "vote-1-1-codex.md: `## 1. perhaps` is a ballot of no kind",
        );
    }

    #[test]
    fn refuses_a_missing_severity() {
        let mut files = world(&THREE);
        put(&mut files, 1, "codex", "## 1. keep\n");
        refused(
            &files,
            1,
            "vote-1-1-codex.md: item 1's ballot has no `severity:` line",
        );
    }

    #[test]
    fn refuses_an_amend_naming_no_alternative() {
        let mut files = world(&THREE);
        put(&mut files, 1, "codex", "## 1. amend\nseverity: blocking\n");
        refused(
            &files,
            1,
            "vote-1-1-codex.md: item 1's amend names no alternative",
        );
    }

    #[test]
    fn refuses_an_amend_whose_id_is_two_words() {
        let mut files = world(&THREE);
        put(
            &mut files,
            1,
            "codex",
            "## 1. amend 3a x: why\nseverity: blocking\n",
        );
        refused(
            &files,
            1,
            "vote-1-1-codex.md: `## 1. amend 3a x: why` is a ballot of no kind",
        );
    }

    #[test]
    fn refuses_an_amend_naming_an_unknown_alternative() {
        let mut files = world(&THREE);
        cast(&mut files, 1, &[("codex", "amend 1d")]);
        refused(
            &files,
            1,
            "vote-1-1-codex.md: item 1's `amend 1d` names an unknown fix",
        );
    }

    #[test]
    fn refuses_an_amend_new_with_no_fix_line() {
        let mut files = world(&THREE);
        put(
            &mut files,
            1,
            "codex",
            "## 1. amend new: better\nseverity: blocking\n",
        );
        refused(
            &files,
            1,
            "vote-1-1-codex.md: item 1's `amend new` has no `fix:` line",
        );
    }

    #[test]
    fn refuses_two_ballots_for_one_item() {
        let mut files = world(&THREE);
        let text = format!(
            "{}{}",
            ballot(1, "codex", "keep"),
            ballot(1, "codex", "drop")
        );
        put(&mut files, 1, "codex", &text);
        refused(&files, 1, "vote-1-1-codex.md has two ballots for item 1");
    }

    #[test]
    fn refuses_a_ballot_for_no_contested_item() {
        let mut files = world(&THREE);
        let text = format!(
            "{}{}",
            ballot(1, "codex", "keep"),
            ballot(7, "codex", "keep")
        );
        put(&mut files, 1, "codex", &text);
        refused(
            &files,
            1,
            "vote-1-1-codex.md votes on item 7, which is no contested item",
        );
    }

    #[test]
    fn every_fault_found_is_listed() {
        let mut files = world(&THREE);
        put(&mut files, 1, "owner", "none:\n");
        let Err(faults) = settle(1, &files, false) else {
            panic!("not refused");
        };
        assert_eq!(faults.len(), 2, "{faults:?}");
    }

    #[test]
    fn reads_only_round_files_it_needs() {
        assert!(reads("triage-1.md"));
        assert!(reads("vote-1-2-owner.md"));
        assert!(reads("findings-2.md"));
        assert!(reads("after-3.md"));
        assert!(!reads("log.md"));
        assert!(!reads("triage-1.txt"));
    }
}
