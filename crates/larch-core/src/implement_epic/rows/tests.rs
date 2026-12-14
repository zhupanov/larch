#[cfg(test)]
mod rows_tests {
    use super::super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    fn m(c: char) -> String {
        std::iter::repeat_n(c, MARKER_SIZE).collect()
    }

    /// A fake `git` that returns one canned three-way merge and answers word
    /// diffs from a table.
    struct Fake {
        merge: (i32, String),
        words: Vec<(String, String, String)>,
        word_merge: (i32, String),
    }

    impl RowsGit for Fake {
        fn merge_file(
            &self,
            _ours: &[u8],
            _base: &[u8],
            _theirs: &[u8],
            diff3: bool,
        ) -> Result<(i32, Vec<u8>, String), String> {
            let (code, text) = if diff3 { &self.merge } else { &self.word_merge };
            Ok((*code, text.clone().into_bytes(), "boom".to_owned()))
        }

        fn diff(&self, old: &[u8], new: &[u8]) -> Result<String, String> {
            let old = String::from_utf8_lossy(old);
            let new = String::from_utf8_lossy(new);
            Ok(self
                .words
                .iter()
                .find(|(a, b, _)| *a == old && *b == new)
                .map_or_default(|(_, _, diff)| diff.clone()))
        }
    }

    fn conflict(ours: &str, base: &str, theirs: &str) -> String {
        format!(
            "{} ours\n{ours}{} base\n{base}{}\n{theirs}{} theirs\n",
            m('<'),
            m('|'),
            m('='),
            m('>')
        )
    }

    fn stages(base: &str, ours: &str, theirs: &str) -> [Option<Vec<u8>>; 3] {
        [base, ours, theirs].map(|text| Some(text.as_bytes().to_vec()))
    }

    const HEAD: &str = "# T\n\n| a | b |\n|---|---|\n| 1 | x |\n";

    #[test]
    fn rows_added_on_both_sides_merge_ours_then_theirs() {
        let base = HEAD.to_owned();
        let ours = format!("{HEAD}| 2 | o |\n");
        let theirs = format!("{HEAD}| 3 | t |\n");
        let fake = Fake {
            merge: (
                1,
                format!("{HEAD}{}", conflict("| 2 | o |\n", "", "| 3 | t |\n")),
            ),
            words: Vec::new(),
            word_merge: (0, String::new()),
        };
        let PathOutcome::Merged(merged) = merge_path(&stages(&base, &ours, &theirs), &fake) else {
            panic!("left");
        };
        assert_eq!(
            String::from_utf8(merged.text.clone()).unwrap(),
            format!("{HEAD}| 2 | o |\n| 3 | t |\n")
        );
        assert_eq!(
            merged.line("t.md"),
            "merged t.md: 1 conflict(s), 1 row(s) ours, 1 theirs"
        );
    }

    #[test]
    fn stage_checks_leave_with_their_reason() {
        let missing = [None, Some(b"a\n".to_vec()), Some(b"a\n".to_vec())];
        assert_eq!(
            check_stages(&missing).unwrap_err(),
            "git staged no merge base of it (added on both sides)"
        );
        assert!(
            check_stages(&stages("a\0\n", "a\n", "a\n"))
                .unwrap_err()
                .contains("stage 1")
        );
        assert_eq!(
            check_stages(&stages("a\n", "a", "a\n")).unwrap_err(),
            "no newline at the end of stage 2"
        );
        let marker = format!("{}\n", m('='));
        assert_eq!(
            check_stages(&stages("a\n", "a\n", &marker)).unwrap_err(),
            "a line like a conflict marker of 32 characters"
        );
    }

    #[test]
    fn merge_file_exit_codes_and_miscounts_leave() {
        let s = stages(HEAD, HEAD, HEAD);
        for (code, text, want) in [
            (0, HEAD.to_owned(), "found no conflict"),
            (129, HEAD.to_owned(), "failed (exit 129): boom"),
            (
                2,
                format!("{HEAD}{}", conflict("| 2 | o |\n", "", "| 3 | t |\n")),
                "counted 2 conflict(s), 1 parsed",
            ),
        ] {
            let fake = Fake {
                merge: (code, text),
                words: Vec::new(),
                word_merge: (0, String::new()),
            };
            let PathOutcome::Left(reason) = merge_path(&s, &fake) else {
                panic!("merged");
            };
            assert!(reason.contains(want), "{reason}");
        }
    }

    #[test]
    fn a_dropped_row_is_caught() {
        let ours = format!("{HEAD}| 2 | o |\n");
        let theirs = format!("{HEAD}| 3 | t |\n");
        let dropped = "# T\n\n| a | b |\n|---|---|\n";
        let fake = Fake {
            merge: (
                1,
                format!("{dropped}{}", conflict("| 2 | o |\n", "", "| 3 | t |\n")),
            ),
            words: Vec::new(),
            word_merge: (0, String::new()),
        };
        assert_eq!(
            merge_path(&stages(HEAD, &ours, &theirs), &fake),
            PathOutcome::Left("a row lost: | 1 | x |".to_owned())
        );
    }

    #[test]
    fn rows_outside_a_table_body_or_doubled_are_left() {
        let fenced = "```\n| a | b |\n|---|---|\n";
        let fake = Fake {
            merge: (
                1,
                format!(
                    "{fenced}{}```\n",
                    conflict("| 2 | o |\n", "", "| 3 | t |\n")
                ),
            ),
            words: Vec::new(),
            word_merge: (0, String::new()),
        };
        let PathOutcome::Left(reason) = merge_path(&stages("x\n", "x\n", "x\n"), &fake) else {
            panic!("merged");
        };
        assert!(
            reason.starts_with("conflict 1: lines added outside a table body"),
            "{reason}"
        );
        let fake = Fake {
            merge: (
                1,
                format!(
                    "{HEAD}{}",
                    conflict("| 2 | o |\n", "", "| 2 | o |\n| 3 | t |\n")
                ),
            ),
            words: Vec::new(),
            word_merge: (0, String::new()),
        };
        // A row both sides add is not shared by the base, so it is not trimmed.
        assert_eq!(
            merge_path(&stages(HEAD, HEAD, HEAD), &fake),
            PathOutcome::Left("conflict 1: a row added twice (duplicated)".to_owned())
        );
        let fake = Fake {
            merge: (
                1,
                format!(
                    "{HEAD}{}",
                    conflict("| 3 | t |\n| 2 | o |\n", "", "| 2 | o |\n")
                ),
            ),
            words: Vec::new(),
            word_merge: (0, String::new()),
        };
        assert_eq!(
            merge_path(&stages(HEAD, HEAD, HEAD), &fake),
            PathOutcome::Left("conflict 1: a row added twice (duplicated)".to_owned())
        );
    }

    #[test]
    fn edited_rows_take_each_side_and_refuse_a_new_first_cell() {
        let base = "| a | b |\n|---|---|\n| 1 | x |\n| 2 | y |\n";
        let fake = Fake {
            merge: (
                1,
                format!(
                    "| a | b |\n|---|---|\n{}",
                    conflict(
                        "| 1 | X |\n| 2 | y |\n",
                        "| 1 | x |\n| 2 | y |\n",
                        "| 1 | x |\n| 2 | Y |\n"
                    )
                ),
            ),
            words: Vec::new(),
            word_merge: (0, String::new()),
        };
        let ours = "| a | b |\n|---|---|\n| 1 | X |\n| 2 | y |\n";
        let theirs = "| a | b |\n|---|---|\n| 1 | x |\n| 2 | Y |\n";
        let PathOutcome::Merged(merged) = merge_path(&stages(base, ours, theirs), &fake) else {
            panic!("left");
        };
        assert_eq!(
            String::from_utf8(merged.text).unwrap(),
            "| a | b |\n|---|---|\n| 1 | X |\n| 2 | Y |\n"
        );
        let fake = Fake {
            merge: (
                1,
                format!(
                    "| a | b |\n|---|---|\n{}",
                    conflict("| 9 | x |\n", "| 1 | x |\n", "| 1 | z |\n")
                ),
            ),
            words: Vec::new(),
            word_merge: (0, String::new()),
        };
        assert_eq!(
            merge_path(&stages(base, base, base), &fake),
            PathOutcome::Left(
                "conflict 1: a row replaced (its first cell changed), not edited".to_owned()
            )
        );
    }

    #[test]
    fn tokens_spans_and_cells() {
        assert_eq!(
            tokens("|a\\|b| c  d|"),
            ["|", "a\\|b", "|", " ", "c", "  ", "d", "|"]
        );
        assert_eq!(
            spans("@@ -3 +3 @@\n-x\n+y\n@@ -5,0 +6,1 @@\n+z\n").unwrap(),
            [(5, 7), (11, 11)]
        );
        assert_eq!(first_cell("| key \\| k | v |"), "key \\| k");
        assert!(is_whole_row("|a|b|  "));
        assert!(is_whole_row("| a | b |\r"));
        assert!(!is_whole_row("| a | b\r"));
        assert!(!is_whole_row("| --- | --- |\r"));
        assert!(!is_whole_row("| a | b"));
        assert!(!is_whole_row("| --- | :-: |"));
        assert!(is_separator("|:--|--:|"));
    }

    #[test]
    fn fences_follow_commonmark() {
        assert!(!outside_fences(&lines("````\n```\n")));
        assert!(outside_fences(&lines("````\n```\n`````\n")));
        assert!(outside_fences(&lines("    ```\n")));
        assert!(outside_fences(&lines("``` a ` b\n")));
        assert!(!outside_fences(&lines("~~~\n```\n")));
        assert!(in_table_body(&lines("```\nx\n```\n| a | b |\n|---|---|\n")));
        assert!(!in_table_body(&lines("| a | b |\n| c | d |\n")));
        assert!(!in_table_body(&lines("| a | b |\n|---|\n")));
    }

    #[test]
    fn notes_encode_paths() {
        assert_eq!(
            note(&[], &["a b.md".to_owned()]),
            "rows: clean; merged a%20b.md"
        );
        assert_eq!(
            note(&["-".to_owned(), "x;%\t".to_owned()], &[]),
            "rows: conflicts %2D x%3B%25%09; merged -"
        );
    }
}
