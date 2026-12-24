#[cfg(test)]
mod panel_answer_tests {
    use super::super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn heads() -> Vec<Option<String>> {
        vec![Some(A.to_owned()), Some(B.to_owned())]
    }

    fn answer(lines: &[&str]) -> String {
        format!(
            "noise\n{OPEN}\n\n{}\n\n{CLOSE}  \r\ntrailing\n",
            lines.join("\n")
        )
    }

    fn review(lines: &[&str]) -> Result<String, String> {
        file_text(&answer(lines), &heads(), &Grammar::Review)
    }

    #[test]
    fn a_review_is_written_with_full_heads_and_no_counts_line() {
        let written = review(&[
            "heads: aaaaaaa,bbbbbbbbbb",
            "## 1. blocking: x",
            "src/a.rs:3",
            "## 2. not blocking: y",
            "blocking: 1   not blocking: 1",
        ]);
        assert_eq!(
            written.as_deref(),
            Ok(
                format!("heads: {A},{B}\n## 1. blocking: x\nsrc/a.rs:3\n## 2. not blocking: y\n")
                    .as_str()
            )
        );
        let none = review(&[
            "heads: aaaaaaa,bbbbbbb",
            "result: none",
            "blocking: 0 not blocking: 0",
        ]);
        assert_eq!(none, Ok(format!("heads: {A},{B}\nresult: none\n")));
    }

    /// The gate reads no answer with two `heads:` lines above its findings; one
    /// under a finding is that finding's text.
    #[test]
    fn a_second_heads_line_above_the_findings_is_a_fault() {
        let two = Err("two `heads:` lines before the first finding".to_owned());
        let first = format!("heads: {A},{B}");
        let finding = "## 1. blocking: x (new)";
        let counts = "blocking: 1   not blocking: 0";
        let none = "blocking: 0   not blocking: 0";
        let ground = || {
            Grammar::Check(CheckGround {
                findings: "",
                highest: 0,
                checked_by: Some("codex"),
            })
        };
        for second in [first.as_str(), "heads: abc"] {
            assert_eq!(review(&[&first, second, finding, counts]), two);
            assert_eq!(review(&[&first, "result: none", second, none]), two);
            let check = [&first, "settled: none", second, "later: none", none];
            assert_eq!(file_text(&answer(&check), &heads(), &ground()), two);
            assert!(review(&[&first, finding, second, counts]).is_ok());
        }
    }

    #[test]
    fn the_last_block_between_markers_counts() {
        let text = format!(
            "{OPEN}\nheads: x\n{CLOSE}\n{OPEN}\r\nheads: {A},{B}\r\nresult: none\r\nblocking: 0   not blocking: 0\r\n{CLOSE}\r\n"
        );
        assert!(file_text(&text, &heads(), &Grammar::Review).is_ok());
        let faults = [
            ("no markers here", "no markers: no line"),
            (
                &format!("{CLOSE}\n{OPEN}\n") as &str,
                "no markers: no line `<<<",
            ),
            (
                &format!("{OPEN}\n\n  \n{CLOSE}\n"),
                "an empty answer between the markers",
            ),
            (
                &format!("{OPEN}\nfirst\n{CLOSE}\n"),
                "no heads line: the answer's first line is `first`",
            ),
            (
                &format!("{OPEN}\nheads: {A},{B}\n{CLOSE}\n"),
                "no counts line: the answer ends at its heads line",
            ),
            (
                &format!("{OPEN}\nheads: {A},{B}\nresult: none\n{CLOSE}\n"),
                "no counts line: the answer's last line is `result: none`",
            ),
        ];
        for (text, want) in faults {
            let error = file_text(text, &heads(), &Grammar::Review).expect_err(text);
            assert!(error.starts_with(want), "{error}");
        }
    }

    #[test]
    fn heads_are_the_staged_ones_or_their_prefixes() {
        let merged = vec![None, Some(B.to_owned())];
        let ok = |line: &str, heads: &[Option<String>]| {
            file_text(
                &answer(&[line, "result: none", "blocking: 0   not blocking: 0"]),
                heads,
                &Grammar::Review,
            )
        };
        assert_eq!(
            ok("heads: -,BBBBBBB", &merged),
            Ok(format!("heads: -,{B}\nresult: none\n"))
        );
        for line in [
            "heads: aaaaaa,bbbbbbb",
            "heads: aaaaaaa",
            "heads: aaaaaaa,bbbbbbb,ccccccc",
            "heads: aaaaaab,bbbbbbb",
            "heads: aaaaaaa,-",
        ] {
            let error = ok(line, &heads()).expect_err(line);
            assert_eq!(
                error,
                format!(
                    "heads {} differ from the staged ones, {A},{B}",
                    line.trim_start_matches("heads: ")
                )
            );
        }
    }

    #[test]
    fn every_review_fault_is_named() {
        let cases: [(&[&str], &str); 5] = [
            (
                &[
                    "heads: aaaaaaa,bbbbbbb",
                    "## 2. blocking: x",
                    "blocking: 1   not blocking: 0",
                ],
                "`## 2. blocking: x` is numbered out of turn: finding 1 is due",
            ),
            (
                &[
                    "heads: aaaaaaa,bbbbbbb",
                    "## 1. minor: x",
                    "blocking: 0   not blocking: 0",
                ],
                "`## 1. minor: x` is a heading of neither kind",
            ),
            (
                &[
                    "heads: aaaaaaa,bbbbbbb",
                    "result: none",
                    "## 1. blocking: x",
                    "blocking: 1   not blocking: 0",
                ],
                "`result: none` beside 1 findings",
            ),
            (
                &[
                    "heads: aaaaaaa,bbbbbbb",
                    "looks fine",
                    "blocking: 0   not blocking: 0",
                ],
                "no finding and no `result: none` line",
            ),
            (
                &[
                    "heads: aaaaaaa,bbbbbbb",
                    "## 1. blocking: x",
                    "blocking: 0   not blocking: 1",
                ],
                "counts blocking: 0 not blocking: 1 differ from the headings, blocking: 1 not blocking: 0",
            ),
        ];
        for (lines, want) in cases {
            let error = review(lines).expect_err(want);
            assert!(error.contains(want), "{error}");
        }
    }

    fn vote_ground<'a>(
        thread: &'a str,
        round: u32,
        vote: &'a dyn Fn(u32, &str) -> Option<String>,
    ) -> Grammar<'a> {
        Grammar::Vote(VoteGround {
            round,
            thread,
            vote,
        })
    }

    const THREAD: &str = "## 1. one\nfix 1a (codex-1): a\n## 3. three\nfix 3a (codex-2): x\nfix 3b (cursor-1): y\nfix 3.1.codex (codex): z\nfix 3.1.owner (owner): w\n";

    fn votes(round: u32, party: &str) -> Option<String> {
        match (round, party) {
            (1, "codex") => Some("heads: x\n## 1. keep: k\nseverity: blocking\n## 3. amend new: n\nseverity: blocking\nfix: z\n".to_owned()),
            (1, "owner") => Some("## 3. amend new: w\nseverity: not blocking\nfix: w\n".to_owned()),
            (1, "cursor") => Some("## 3. keep: k\nseverity: blocking\n".to_owned()),
            _ => None,
        }
    }

    fn vote_with(round: u32, ballots: &[&str], counts: &str) -> Result<String, String> {
        let mut lines = vec!["heads: aaaaaaa,bbbbbbb"];
        lines.extend(ballots);
        lines.push(counts);
        file_text(
            &answer(&lines),
            &heads(),
            &vote_ground(THREAD, round, &votes),
        )
    }

    #[test]
    fn a_reasonless_ballot_is_made_whole_and_own_counts_lines_dropped() {
        let written = vote_with(
            1,
            &[
                "## 1. keep",
                "severity: blocking",
                "keep: 1 drop: 0 amend: 0",
                "## 3. amend 3b:",
                "severity: not blocking",
            ],
            "keep: 0   drop: 0   amend: 1",
        );
        assert_eq!(
            written,
            Ok(format!(
                "heads: {A},{B}\n## 1. keep: no reason given\nseverity: blocking\n## 3. amend 3b: no reason given\nseverity: not blocking\n"
            ))
        );
        let total = vote_with(
            1,
            &[
                "## 1. drop: no",
                "severity: blocking",
                "## 3. keep: yes",
                "severity: blocking",
            ],
            "keep: 1   drop: 1   amend: 0",
        );
        assert!(total.is_ok(), "{total:?}");
        let both = vote_with(
            1,
            &[
                "## 1. drop: no",
                "severity: blocking",
                "keep: 0 drop: 1 amend: 0",
                "## 3. keep: yes",
                "severity: blocking",
                "keep: 1 drop: 0 amend: 0",
            ],
            "keep: 1   drop: 1   amend: 0",
        );
        assert!(both.is_ok(), "{both:?}");
    }

    #[test]
    fn a_wrong_or_missing_own_counts_line_is_a_fault() {
        let cases: [(&[&str], &str, &str); 4] = [
            (
                &[
                    "## 1. keep: a",
                    "severity: blocking",
                    "keep: 0 drop: 1 amend: 0",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "keep: 1 drop: 0 amend: 0",
                "item 1's counts line `keep: 0 drop: 1 amend: 0` is not its ballot's",
            ),
            (
                &[
                    "keep: 1 drop: 0 amend: 0",
                    "## 1. keep: a",
                    "severity: blocking",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "keep: 2 drop: 0 amend: 0",
                "a counts line before any ballot",
            ),
            (
                &[
                    "## 1. keep: a",
                    "severity: blocking",
                    "keep: 1 drop: 0 amend: 0",
                    "keep: 1 drop: 0 amend: 0",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "keep: 1 drop: 0 amend: 0",
                "item 1's ballot has two counts lines",
            ),
            (
                &[
                    "## 1. keep: a",
                    "severity: blocking",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "keep: 1 drop: 1 amend: 0",
                "counts keep: 1 drop: 1 amend: 0 differ from the ballots, keep: 2 drop: 0 amend: 0",
            ),
        ];
        for (ballots, counts, want) in cases {
            let error = vote_with(1, ballots, counts).expect_err(want);
            assert!(error.contains(want), "{error}");
        }
    }

    #[test]
    fn amends_name_listed_fixes_and_proposed_ones() {
        let one = |round: u32, id: &str| {
            vote_with(
                round,
                &[
                    "## 1. keep: a",
                    "severity: blocking",
                    &format!("## 3. amend {id}: b"),
                    "severity: blocking",
                ],
                "keep: 1   drop: 0   amend: 1",
            )
        };
        assert!(one(1, "3b").is_ok());
        assert!(one(2, "3.1.codex").is_ok());
        assert!(one(1, "3.1.owner").is_ok());
        let refused = [
            (
                1,
                "3c",
                "item 3's amend names 3c, which the thread lists not under item 3",
            ),
            (
                2,
                "3.1.cursor",
                "cursor's vote of discussion round 1 holds no `amend new` on item 3",
            ),
            (1, "03.1.owner", "whose numbers are not written plainly"),
            (
                1,
                "3.2.owner",
                "which no vote of this item's rounds can propose",
            ),
            (1, "1a", "which the thread lists not under item 3"),
        ];
        for (round, id, want) in refused {
            let error = one(round, id).expect_err(id);
            assert!(error.contains(want), "{id}: {error}");
        }
    }

    #[test]
    fn every_vote_fault_is_named() {
        let cases: [(&[&str], &str); 7] = [
            (
                &["## 1. keep: a", "severity: blocking"],
                "no ballot for item 3 of the thread",
            ),
            (
                &["## 1. keep: a", "## 3. keep: b", "severity: blocking"],
                "item 1's ballot has no `severity: blocking`",
            ),
            (
                &[
                    "## 1. keep: a",
                    "severity: blocking",
                    "## 3. amend new: b",
                    "severity: blocking",
                ],
                "item 3's `amend new` has no `fix:` line",
            ),
            (
                &[
                    "## 1. keep: a",
                    "severity: blocking",
                    "## 1. keep: c",
                    "severity: blocking",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "two ballots for item 1",
            ),
            (
                &[
                    "## 1. keep: a",
                    "severity: blocking",
                    "## 2. keep: c",
                    "severity: blocking",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "a ballot for item 2, which the thread holds not",
            ),
            (
                &[
                    "## 01. keep: a",
                    "severity: blocking",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "`## 01. keep: a` numbers its item with a leading zero",
            ),
            (
                &[
                    "## 1. maybe: a",
                    "severity: blocking",
                    "## 3. keep: b",
                    "severity: blocking",
                ],
                "`## 1. maybe: a` is a ballot of no kind",
            ),
        ];
        for (ballots, want) in cases {
            let error = vote_with(1, ballots, "keep: 2   drop: 0   amend: 0").expect_err(want);
            assert!(error.contains(want), "{error}");
        }
        let empty = file_text(
            &answer(&["heads: aaaaaaa,bbbbbbb", "keep: 0 drop: 0 amend: 0"]),
            &heads(),
            &vote_ground("no items\n", 1, &votes),
        );
        assert!(empty.is_err_and(|error| error.contains("the thread holds no item")));
    }

    const FINDINGS: &str = "## 2. blocking: a\nx\n## 4. not blocking: b\n## 5. not blocking: c\n";

    fn check_with(lines: &[&str], checked_by: Option<&str>) -> Result<String, String> {
        let mut all = vec!["heads: aaaaaaa,bbbbbbb"];
        all.extend(lines);
        file_text(
            &answer(&all),
            &heads(),
            &Grammar::Check(CheckGround {
                findings: FINDINGS,
                highest: 9,
                checked_by,
            }),
        )
    }

    #[test]
    fn a_check_keeps_its_lists_and_names_its_checker() {
        let written = check_with(
            &[
                "checked by: someone",
                "settled: 4",
                "later: 5",
                "## 2. blocking: a (open after round 1)",
                "## 10. not blocking: d (new)",
                "blocking: 1   not blocking: 1",
            ],
            Some("codex"),
        );
        assert_eq!(
            written,
            Ok(format!(
                "heads: {A},{B}\nchecked by: codex\nsettled: 4\nlater: 5\n## 2. blocking: a (open after round 1)\n## 10. not blocking: d (new)\n"
            ))
        );
        let settled = check_with(
            &[
                "settled: 2,4, 5",
                "later: none",
                "blocking: 0   not blocking: 0",
            ],
            None,
        );
        assert_eq!(
            settled,
            Ok(format!("heads: {A},{B}\nsettled: 2,4, 5\nlater: none\n"))
        );
    }

    /// Checks each case's lines; an empty `want` expects the check to pass.
    fn assert_check_faults(cases: &[(&[&str], &str)]) {
        for (lines, want) in cases {
            let result = check_with(lines, None);
            if want.is_empty() {
                assert!(result.is_ok(), "{result:?}");
            } else {
                let error = result.expect_err(want);
                assert!(error.contains(want), "{error}");
            }
        }
    }

    #[test]
    fn every_check_fault_of_dispositions_is_named() {
        assert_check_faults(&[
            (
                &[
                    "settled: 2,4",
                    "later: none",
                    "blocking: 0   not blocking: 0",
                ],
                "finding 5 checked has no disposition",
            ),
            (
                &[
                    "settled: 2,4,5",
                    "later: none",
                    "## 9. blocking: n (new)",
                    "blocking: 1   not blocking: 0",
                ],
                "new finding 9 is at or below the staged highest, 9",
            ),
            (
                &[
                    "settled: 2,4,5",
                    "later: none",
                    "## 10. blocking: n (new)",
                    "blocking: 1   not blocking: 0",
                ],
                "",
            ),
            (
                &[
                    "settled: some",
                    "later: none",
                    "blocking: 0   not blocking: 0",
                ],
                "`settled: some` is neither `none` nor numbers",
            ),
            (
                &["settled: 4,5", "later: 2", "blocking: 0   not blocking: 0"],
                "`later:` holds finding 2, which is blocking",
            ),
            (
                &[
                    "settled: 2,4,5",
                    "later: none",
                    "blocking: 1   not blocking: 0",
                ],
                "counts blocking: 1 not blocking: 0 differ",
            ),
        ]);
    }

    #[test]
    fn every_check_fault_of_headings_is_named() {
        assert_check_faults(&[
            (
                &[
                    "later: none",
                    "## 2. blocking: a (open after round 1)",
                    "## 4. blocking: b (open after round 1)",
                    "## 5. blocking: c",
                    "blocking: 3   not blocking: 0",
                ],
                "no `settled:` line",
            ),
            (
                &[
                    "settled: 2,4,5",
                    "later: 4",
                    "blocking: 0   not blocking: 0",
                ],
                "finding 4 is given two dispositions",
            ),
            (
                &[
                    "settled: 2,4,5,7",
                    "later: none",
                    "blocking: 0   not blocking: 0",
                ],
                "`settled:` names 7, which is no finding checked",
            ),
            (
                &[
                    "settled: 2,5",
                    "later: none",
                    "## 4. blocking: b (open after round 1)",
                    "blocking: 1   not blocking: 0",
                ],
                "open finding 4 is blocking, but was given not blocking: an open finding keeps its severity",
            ),
            (
                &[
                    "settled: 2,4,5",
                    "later: none",
                    "## 3. blocking: z (open after round 1)",
                    "blocking: 1   not blocking: 0",
                ],
                "finding 3 is headed `(open after round …)`, but it is no finding checked",
            ),
        ]);
        let ends = check_with(
            &[
                "settled: 4,5",
                "later: none",
                "## 2. blocking: a",
                "blocking: 1   not blocking: 0",
            ],
            None,
        )
        .expect_err("ending");
        assert!(
            ends.contains("ends with neither `(open after round <r>)` nor `(new)`"),
            "{ends}"
        );
    }

    /// #9188: a written check file is checked by the same grammar, its
    /// counts given apart.
    #[test]
    fn a_written_check_is_checked_with_its_counts() {
        let ground = CheckGround {
            findings: FINDINGS,
            highest: 9,
            checked_by: None,
        };
        let file = format!(
            "heads: {A},{B}\nchecked by: codex\nsettled: 4\nlater: 5\n## 2. blocking: a (open after round 1)\n## 10. not blocking: d (new)\n"
        );
        assert_eq!(check_written(&file, &ground, 1, 1), Ok(()));
        let faults = check_written(&file, &ground, 2, 1).expect_err("counts");
        assert_eq!(
            faults,
            [
                "counts blocking: 2 not blocking: 1 differ from the headings, blocking: 1 not blocking: 1"
            ]
        );
        let faults =
            check_written("settled: 2,4,5\nlater: none\n", &ground, 0, 0).expect_err("no heads");
        assert_eq!(
            faults,
            ["no heads line: the file's first line is `settled: 2,4,5`"]
        );
        let faults = check_written(
            &format!("heads: {A}\nsettled: 2\nlater: 4\n## 5. blocking: c (open after round 1)\n"),
            &ground,
            1,
            0,
        )
        .expect_err("severity");
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("keeps its severity"), "{faults:?}");
    }

    #[test]
    fn vote_files_have_a_form() {
        assert!(vote_in_form("heads: x\nnone: codex timed out\n"));
        assert!(vote_in_form("heads: x\n## 1. keep\nseverity: blocking\n"));
        assert!(vote_in_form(
            "## 1. amend new: x\nseverity: not blocking\nfix: y\n## 2. drop: z\nseverity: blocking\n"
        ));
        assert!(!vote_in_form("1 yes\n"));
        assert!(!vote_in_form("## 1. keep: a\n"));
        assert!(!vote_in_form("## 1. amend new: a\nseverity: blocking\n"));
        assert!(!vote_in_form(
            "## 1. keep: a\nseverity: blocking\n## 1. drop: b\nseverity: blocking\n"
        ));
        assert_eq!(file_name(Role::Review, "3", "codex"), "findings-3-codex.md");
        assert_eq!(
            file_name(Role::Discuss, "3-2", "cursor"),
            "vote-3-2-cursor.md"
        );
    }
}
