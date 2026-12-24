//! `implement-epic rows` in scratch repositories with real `git` (#9194).

#[cfg(test)]
mod rows_tests {
    use super::super::super::{
        Outcome, RowsArgs,
        rows::{policy, rows},
        same::LocalGit,
    };
    use std::{fs, path::Path, process::Command};

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git") // lint-subprocess-via-runner: ok test fixture builds a throwaway repo
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// A repository whose `main` (ours) and `side` (theirs) each changed the
    /// files from `base`, with `side` merged into `main` and conflicted.
    fn merging(
        base: &[(&str, &str)],
        ours: &[(&str, &str)],
        theirs: &[(&str, &str)],
    ) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "t@example.invalid"]);
        git(root, &["config", "user.name", "Test"]);
        let commit = |files: &[(&str, &str)], message: &str| {
            for (name, text) in files {
                fs::write(root.join(name), text).expect("write");
            }
            git(root, &["add", "-A"]);
            git(root, &["commit", "-q", "-m", message]);
        };
        commit(base, "base");
        git(root, &["checkout", "-q", "-b", "side"]);
        commit(theirs, "theirs");
        git(root, &["checkout", "-q", "main"]);
        commit(ours, "ours");
        git(root, &["merge", "-q", "--no-edit", "side"]);
        dir
    }

    fn run(dir: &Path, paths: &[&str]) -> Outcome {
        rows(&RowsArgs {
            clone: dir.to_path_buf(),
            run: None,
            step: None,
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        })
        .expect("not refused")
    }

    const TABLE: &str = "# T\n\n| key | value |\n| --- | --- |\n| a | 1 |\n| b | 2 |\n";

    #[test]
    fn one_row_on_each_side_merges_ours_then_theirs() {
        let ours = format!("{TABLE}| c | 3 |\n");
        let theirs = format!("{TABLE}| d | 4 |\n");
        let dir = merging(&[("t.md", TABLE)], &[("t.md", &ours)], &[("t.md", &theirs)]);
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(
            outcome,
            Outcome::with_code(
                vec![
                    "merged t.md: 1 conflict(s), 1 row(s) ours, 1 theirs".to_owned(),
                    "clean".to_owned()
                ],
                0
            )
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("t.md")).unwrap(),
            format!("{TABLE}| c | 3 |\n| d | 4 |\n")
        );
        git(dir.path(), &["commit", "-q", "--no-edit"]);
        assert_eq!(
            git(dir.path(), &["rev-list", "--parents", "-n1", "HEAD"])
                .split_whitespace()
                .count(),
            3
        );
    }

    /// A replay takes a conflict the rules leave as no tree, and a path that
    /// could not be tried as an error.
    #[test]
    fn a_replay_tells_a_failed_merge_from_a_conflict_left() {
        let replay = |dir: &Path| {
            let git = LocalGit::open(dir).expect("clone");
            git.rows_replay(dir)
        };
        let conflict = |ours: &str, theirs: &str| {
            let sides = [ours, theirs].map(|row| format!("{TABLE}{row}\n"));
            merging(
                &[("t.md", TABLE)],
                &[("t.md", &sides[0])],
                &[("t.md", &sides[1])],
            )
        };
        let left = conflict("ours", "theirs");
        assert_eq!(replay(left.path()), Ok(None));

        let gone = conflict("| c | 3 |", "| d | 4 |");
        let id = git(gone.path(), &["rev-parse", ":1:t.md"]);
        let (fan, rest) = id.trim().split_at(2);
        fs::remove_file(gone.path().join(".git/objects").join(fan).join(rest)).expect("object");
        let why = replay(gone.path()).expect_err("a missing stage");
        assert!(why.contains("t.md: stage 1 "), "{why}");
        let outcome = run(gone.path(), &["t.md"]);
        assert_eq!(outcome.code, 3, "`rows` still leaves it: {outcome:?}");

        let locked = conflict("| c | 3 |", "| d | 4 |");
        fs::write(locked.path().join(".git/index.lock"), "").expect("lock");
        let why = replay(locked.path()).expect_err("a failed git add");
        assert!(why.contains("t.md: git add failed: "), "{why}");
    }

    #[test]
    fn two_tables_and_a_change_elsewhere() {
        let base = format!("intro\n\n{TABLE}\nmiddle\n\n{TABLE}");
        let ours = format!("INTRO\n\n{TABLE}| c | 3 |\n| e | 5 |\n\nmiddle\n\n{TABLE}| f | 6 |\n");
        let theirs =
            format!("intro\n\n{TABLE}| d | 4 |\n\nmiddle\n\n{TABLE}| g | 7 |\n| h | 8 |\n");
        let dir = merging(
            &[("t.md", &base), ("o.md", "x\n")],
            &[("t.md", &ours)],
            &[("t.md", &theirs)],
        );
        let outcome = run(dir.path(), &["t.md", "o.md"]);
        assert_eq!(
            outcome.lines,
            [
                "merged t.md: 2 conflict(s), 3 row(s) ours, 3 theirs",
                "clean o.md",
                "clean"
            ]
        );
        let text = fs::read_to_string(dir.path().join("t.md")).unwrap();
        assert!(text.starts_with("INTRO\n"));
        assert!(text.contains("| c | 3 |\n| e | 5 |\n| d | 4 |\n"));
    }

    #[test]
    fn adjacent_edits_take_each_side() {
        let ours = TABLE.replace("| a | 1 |", "| a | 10 |");
        let theirs = TABLE.replace("| b | 2 |", "| b | 20 |");
        let dir = merging(&[("t.md", TABLE)], &[("t.md", &ours)], &[("t.md", &theirs)]);
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        assert_eq!(
            fs::read_to_string(dir.path().join("t.md")).unwrap(),
            TABLE
                .replace("| a | 1 |", "| a | 10 |")
                .replace("| b | 2 |", "| b | 20 |")
        );
    }

    #[test]
    fn a_crlf_table_merges_and_keeps_its_line_endings() {
        let base = "```\r\ncode\r\n```\r\n\r\n| k | v | w |\r\n| --- | --- | --- |\r\n| a | 1 | x |\r\n| b | 2 | y |\r\n";
        let ours = format!(
            "{}| c | 3 | z |\r\n",
            base.replace("| a | 1 |", "| a | 10 |")
        );
        let theirs = format!(
            "{}| d | 4 | q |\r\n",
            base.replace("| 1 | x |", "| 1 | X |")
        );
        let dir = merging(&[("t.md", base)], &[("t.md", &ours)], &[("t.md", &theirs)]);
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(
            outcome.lines,
            [
                "merged t.md: 2 conflict(s), 2 row(s) ours, 2 theirs, 1 merged word by word",
                "clean"
            ]
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("t.md")).unwrap(),
            format!(
                "{}| c | 3 | z |\r\n| d | 4 | q |\r\n",
                base.replace("| a | 1 | x |", "| a | 10 | X |")
            )
        );
    }

    #[test]
    fn a_compact_row_merges_word_by_word() {
        let base = "|k|v|w|\n|-|-|-|\n|a\\|x|one|two|\n";
        let ours = "|k|v|w|\n|-|-|-|\n|a\\|x|ONE|two|\n";
        let theirs = "|k|v|w|\n|-|-|-|\n|a\\|x|one|TWO|\n";
        let dir = merging(&[("t.md", base)], &[("t.md", ours)], &[("t.md", theirs)]);
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(
            outcome.lines,
            [
                "merged t.md: 1 conflict(s), 1 row(s) ours, 1 theirs, 1 merged word by word",
                "clean"
            ]
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("t.md")).unwrap(),
            "|k|v|w|\n|-|-|-|\n|a\\|x|ONE|TWO|\n"
        );
    }

    /// Ours' two edits straddle theirs' one, so a word diff that fused hunks
    /// across the unchanged cell between them would make the sides overlap and
    /// this test fail. The adapter's argv and environment tests pin the word
    /// diff's `--inter-hunk-context=0` and the isolated config.
    #[test]
    fn edits_that_straddle_the_other_sides_edit_merge_word_by_word() {
        let base = "| k | v | w | x |\n| --- | --- | --- | --- |\n| a | 1 | 2 | 3 |\n";
        let ours = base.replace("| a | 1 | 2 | 3 |", "| a | X | 2 | Y |");
        let theirs = base.replace("| a | 1 | 2 | 3 |", "| a | 1 | Z | 3 |");
        let dir = merging(&[("t.md", base)], &[("t.md", &ours)], &[("t.md", &theirs)]);
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(
            outcome.lines,
            [
                "merged t.md: 1 conflict(s), 1 row(s) ours, 1 theirs, 1 merged word by word",
                "clean"
            ]
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("t.md")).unwrap(),
            base.replace("| a | 1 | 2 | 3 |", "| a | X | Z | Y |")
        );
    }

    #[test]
    fn the_runner_ignores_system_and_user_config() {
        let dir = tempfile::tempdir().expect("dir");
        let home = tempfile::tempdir().expect("home");
        let policy = policy(dir.path(), home.path()).expect("policy");
        assert_eq!(policy, policy.clone().with_isolated_config(home.path()));
    }

    fn left(base: &str, ours: &str, theirs: &str, want: &str) {
        let dir = merging(&[("t.md", base)], &[("t.md", ours)], &[("t.md", theirs)]);
        let before = fs::read(dir.path().join("t.md")).unwrap();
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(outcome.code, 3, "{:?}", outcome.lines);
        assert!(
            outcome.lines[0].starts_with("left t.md: "),
            "{:?}",
            outcome.lines
        );
        assert!(outcome.lines[0].contains(want), "{:?}", outcome.lines);
        assert_eq!(outcome.lines[1], "conflicts t.md");
        assert_eq!(fs::read(dir.path().join("t.md")).unwrap(), before);
    }

    #[test]
    fn what_needs_judgment_is_left_as_git_left_it() {
        left(
            TABLE,
            &TABLE.replace("| b | 2 |", "| b | 3 |"),
            &TABLE.replace("| b | 2 |", "| b | 4 |"),
            "same or touching words",
        );
        left(
            TABLE,
            &TABLE.replace("| b | 2 |", "| b | 3 |"),
            &TABLE.replace("| b | 2 |", "| b | 3 |\n| c | 5 |"),
            "a side another count",
        );
        let fenced = format!("```\n{TABLE}```\n");
        left(
            &fenced,
            &fenced.replace("| b | 2 |", "| b | 2 |\n| c | 3 |"),
            &fenced.replace("| b | 2 |", "| b | 2 |\n| d | 4 |"),
            "outside a table body",
        );
        left(
            TABLE,
            &TABLE.replace("| b | 2 |", "| z | 2 |"),
            &TABLE.replace("| b | 2 |", "| b | 9 |"),
            "first cell changed",
        );
        left(
            TABLE,
            &format!("{TABLE}| c | 3 |\n| --- | --- |\n"),
            &format!("{TABLE}| d | 4 |\n"),
            "not a whole table row",
        );
    }

    #[test]
    fn another_files_conflict_stays_listed() {
        let dir = merging(
            &[("t.md", TABLE), ("other.txt", "a\n")],
            &[
                ("t.md", &format!("{TABLE}| c | 3 |\n")),
                ("other.txt", "b\n"),
            ],
            &[
                ("t.md", &format!("{TABLE}| d | 4 |\n")),
                ("other.txt", "c\n"),
            ],
        );
        let outcome = run(dir.path(), &["t.md", "other.txt"]);
        assert_eq!(outcome.code, 3);
        assert_eq!(outcome.lines.last().unwrap(), "conflicts other.txt");
        assert!(outcome.lines[0].starts_with("merged t.md"));
    }

    #[test]
    fn no_merge_under_way_is_refused() {
        let dir = merging(&[("t.md", TABLE)], &[("t.md", "x\n")], &[]);
        let error = rows(&RowsArgs {
            clone: dir.path().to_path_buf(),
            run: None,
            step: None,
            paths: vec!["t.md".to_owned()],
        })
        .unwrap_err();
        assert!(error.contains("has no merge under way"), "{error}");
    }

    fn run_dir() -> tempfile::TempDir {
        use larch_core::implement_epic::table::{StateTable, Step, StepKind};
        let dir = tempfile::tempdir().expect("run");
        fs::write(dir.path().join("epic"), "o/r#1\n").expect("epic");
        let table = StateTable {
            steps: vec![Step::new("7", StepKind::Issue, Some("o/r#7"))],
            protocol: 1,
        };
        fs::write(dir.path().join("state.tsv"), table.render()).expect("table");
        dir
    }

    fn logged(clone: &Path, run: &Path, step: &str, paths: &[&str]) -> Result<Outcome, String> {
        rows(&RowsArgs {
            clone: clone.to_path_buf(),
            run: Some(run.to_path_buf()),
            step: Some(step.to_owned()),
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        })
    }

    #[test]
    fn an_unknown_step_is_refused_before_any_merge() {
        let dir = merging(
            &[("t.md", TABLE)],
            &[("t.md", &format!("{TABLE}| c | 3 |\n"))],
            &[("t.md", &format!("{TABLE}| d | 4 |\n"))],
        );
        let before = fs::read(dir.path().join("t.md")).unwrap();
        let run = run_dir();
        let error = logged(dir.path(), run.path(), "8", &["t.md"]).unwrap_err();
        assert!(error.contains("no step `8`"), "{error}");
        assert_eq!(fs::read(dir.path().join("t.md")).unwrap(), before);
    }

    #[test]
    fn the_result_is_logged_with_encoded_paths() {
        let dir = merging(
            &[("a b.md", TABLE), ("-", "a\n")],
            &[("a b.md", &format!("{TABLE}| c | 3 |\n")), ("-", "b\n")],
            &[("a b.md", &format!("{TABLE}| d | 4 |\n")), ("-", "c\n")],
        );
        let run = run_dir();
        let outcome = logged(dir.path(), run.path(), "7", &["a b.md", "-"]).expect("ran");
        assert_eq!(outcome.code, 3);
        let log = fs::read_to_string(run.path().join("steps/7/log.md")).expect("log");
        assert!(
            log.trim_end()
                .ends_with("rows: conflicts %2D; merged a%20b.md"),
            "{log}"
        );
    }

    /// `left` for files that need not exist in the base.
    fn left_files(base: &[(&str, &str)], ours: &str, theirs: &str, want: &str) {
        let dir = merging(base, &[("t.md", ours)], &[("t.md", theirs)]);
        let before = fs::read(dir.path().join("t.md")).unwrap();
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(
            outcome.lines,
            [format!("left t.md: {want}"), "conflicts t.md".to_owned()]
        );
        assert_eq!(outcome.code, 3);
        assert_eq!(fs::read(dir.path().join("t.md")).unwrap(), before);
    }

    #[test]
    fn rows_edited_beside_prose_or_alike_are_left() {
        left(
            TABLE,
            &TABLE.replace("| b | 2 |\n", ""),
            &TABLE.replace("| b | 2 |", "| b | 3 |"),
            "a side another count",
        );
        left(
            "| key | v | w |\n| --- | --- | --- |\n| a | 1 | x |\n",
            "| key | v | w |\n| --- | --- | --- |\n| a | 2 | y |\n",
            "| key | v | w |\n| --- | --- | --- |\n| a | 2 | z |\n",
            "same or touching words",
        );
        left(
            "| key | value |\n| --- | --- |\n| a | one two |\n",
            "| key | value |\n| --- | --- |\n| a | one X two |\n",
            "| key | value |\n| --- | --- |\n| a | one Y two |\n",
            "same or touching words",
        );
        left(
            TABLE,
            &TABLE.replace("| b | 2 |", "| b | 2 | extra |"),
            &TABLE.replace("| b | 2 |", "| b | 3 |"),
            "first cell and cell count",
        );
        left(
            TABLE,
            &TABLE.replace("| b | 2 |", "b is 2"),
            &TABLE.replace("| b | 2 |", "| b | 3 |"),
            "conflict 1: a line edited that is not a whole table row",
        );
        let twins = "| key | value |\n| --- | --- |\n| a | 1 |\n| a | 2 |\n";
        left(
            twins,
            &twins.replace("| a | 1 |", "| a | 9 |"),
            &twins.replace("| a | 2 |", "| a | 9 |"),
            "a row duplicated: | a | 9 |",
        );
        let escaped = "| key | value |\n| --- | --- |\n| a \\| x | 1 |\n";
        left(
            escaped,
            &escaped.replace("a \\| x", "a \\| y"),
            &escaped.replace("| 1 |", "| 2 |"),
            "first cell changed",
        );
        left(
            "x\n1\ny\n",
            "x\n01\ny\n",
            "x\n1.0\ny\n",
            "conflict 1: lines edited outside a table body",
        );
    }

    #[test]
    fn rows_outside_a_table_body_are_left() {
        let headless = "| a | b |\n| c | d |\n";
        left(
            headless,
            &format!("{headless}| e | f |\n"),
            &format!("{headless}| g | h |\n"),
            "outside a table body",
        );
        let narrow = "| key | value |\n| --- |\n| a | 1 |\n";
        left(
            narrow,
            &format!("{narrow}| b | 2 |\n"),
            &format!("{narrow}| c | 3 |\n"),
            "outside a table body",
        );
        let inner = format!("````\n```\n{TABLE}");
        left(
            &format!("{inner}```\n````\n"),
            &format!("{inner}| c | 3 |\n```\n````\n"),
            &format!("{inner}| d | 4 |\n```\n````\n"),
            "outside a table body",
        );
    }

    #[test]
    fn added_lines_that_are_not_new_whole_rows_are_left() {
        left(
            TABLE,
            &format!("{TABLE}| c | first half\nsecond half |\n"),
            &format!("{TABLE}| d | 4 |\n"),
            "not a whole table row",
        );
        left(
            TABLE,
            &format!("{TABLE}| c | 3 |\n| d | 4 |\n"),
            &format!("{TABLE}| c | 3 |\n| e | 5 |\n"),
            "a row added twice (duplicated)",
        );
    }

    #[test]
    fn stages_that_cannot_be_read_as_text_are_left() {
        let bare = TABLE.trim_end();
        left_files(
            &[("t.md", bare)],
            &format!("{bare}\n| c | 3 |"),
            &format!("{bare}\n| d | 4 |"),
            "no newline at the end of stage 1",
        );
        left_files(
            &[("t.md", "x\0\n")],
            "y\0\n",
            "z\0\n",
            "binary input (a NUL byte in stage 1)",
        );
        left_files(
            &[("x.txt", "x\n")],
            &format!("{TABLE}| c | 3 |\n"),
            &format!("{TABLE}| d | 4 |\n"),
            "git staged no merge base of it (added on both sides)",
        );
    }

    #[test]
    fn a_table_after_a_closed_fence_or_indented_code_merges() {
        for above in ["```\n| x | y |\n```\n\n", "    ```\n\n"] {
            let base = format!("{above}{TABLE}");
            let dir = merging(
                &[("t.md", &base)],
                &[("t.md", &format!("{base}| c | 3 |\n"))],
                &[("t.md", &format!("{base}| d | 4 |\n"))],
            );
            let outcome = run(dir.path(), &["t.md"]);
            assert_eq!(
                outcome.lines,
                [
                    "merged t.md: 1 conflict(s), 1 row(s) ours, 1 theirs",
                    "clean"
                ],
                "{above:?}"
            );
        }
    }

    #[test]
    fn three_interleaved_edits_take_each_side() {
        let base = "| k | v |\n| --- | --- |\n| a | 1 |\n| b | 2 |\n| c | 3 |\n";
        let ours = base
            .replace("| a | 1 |", "| a | 10 |")
            .replace("| c | 3 |", "| c | 30 |");
        let theirs = base.replace("| b | 2 |", "| b | 20 |");
        let dir = merging(&[("t.md", base)], &[("t.md", &ours)], &[("t.md", &theirs)]);
        let outcome = run(dir.path(), &["t.md"]);
        assert_eq!(
            outcome.lines,
            [
                "merged t.md: 1 conflict(s), 2 row(s) ours, 1 theirs",
                "clean"
            ]
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("t.md")).unwrap(),
            "| k | v |\n| --- | --- |\n| a | 10 |\n| b | 20 |\n| c | 30 |\n"
        );
    }

    #[test]
    fn a_path_of_one_blank_stays_listed() {
        let dir = merging(
            &[("t.md", TABLE), (" ", "a\n")],
            &[("t.md", &format!("{TABLE}| c | 3 |\n")), (" ", "b\n")],
            &[("t.md", &format!("{TABLE}| d | 4 |\n")), (" ", "c\n")],
        );
        let outcome = run(dir.path(), &["t.md", " "]);
        assert_eq!(outcome.code, 3);
        assert_eq!(outcome.lines.last().unwrap(), "conflicts  ");
        assert!(outcome.lines[0].starts_with("merged t.md"));
    }

    #[test]
    fn an_unreadable_index_is_refused_never_clean() {
        let dir = merging(
            &[("t.md", TABLE)],
            &[("t.md", &format!("{TABLE}| c | 3 |\n"))],
            &[("t.md", &format!("{TABLE}| d | 4 |\n"))],
        );
        let before = fs::read(dir.path().join("t.md")).unwrap();
        fs::write(dir.path().join(".git/index"), b"not an index").expect("index");
        let error = rows(&RowsArgs {
            clone: dir.path().to_path_buf(),
            run: None,
            step: None,
            paths: vec!["t.md".to_owned()],
        })
        .unwrap_err();
        assert!(error.contains("could not be read"), "{error}");
        assert_eq!(fs::read(dir.path().join("t.md")).unwrap(), before);
    }

    #[test]
    fn clean_and_unmerged_results_are_logged() {
        let dir = merging(
            &[("t.md", TABLE)],
            &[("t.md", &format!("{TABLE}| c | 3 |\n"))],
            &[("t.md", &format!("{TABLE}| d | 4 |\n"))],
        );
        let run = run_dir();
        assert_eq!(
            logged(dir.path(), run.path(), "7", &["t.md"])
                .expect("ran")
                .code,
            0
        );
        let log = fs::read_to_string(run.path().join("steps/7/log.md")).expect("log");
        assert!(
            log.trim_end().ends_with("rows: clean; merged t.md"),
            "{log}"
        );

        let dir = merging(
            &[("other.txt", "a\n")],
            &[("other.txt", "b\n")],
            &[("other.txt", "c\n")],
        );
        let run = run_dir();
        assert_eq!(
            logged(dir.path(), run.path(), "7", &["other.txt"])
                .expect("ran")
                .code,
            3
        );
        let log = fs::read_to_string(run.path().join("steps/7/log.md")).expect("log");
        assert!(
            log.trim_end()
                .ends_with("rows: conflicts other.txt; merged -"),
            "{log}"
        );
    }
}
