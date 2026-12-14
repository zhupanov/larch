//! `implement-epic rows` in scratch repositories with real `git` (#9194).

use super::super::{Outcome, RowsArgs, rows::rows};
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

#[test]
fn two_tables_and_a_change_elsewhere() {
    let base = format!("intro\n\n{TABLE}\nmiddle\n\n{TABLE}");
    let ours = format!("INTRO\n\n{TABLE}| c | 3 |\n| e | 5 |\n\nmiddle\n\n{TABLE}| f | 6 |\n");
    let theirs = format!("intro\n\n{TABLE}| d | 4 |\n\nmiddle\n\n{TABLE}| g | 7 |\n| h | 8 |\n");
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
fn a_compact_row_merges_word_by_word_under_a_fusing_config() {
    let base = "|k|v|w|\n|-|-|-|\n|a\\|x|one|two|\n";
    let ours = "|k|v|w|\n|-|-|-|\n|a\\|x|ONE|two|\n";
    let theirs = "|k|v|w|\n|-|-|-|\n|a\\|x|one|TWO|\n";
    let dir = merging(&[("t.md", base)], &[("t.md", ours)], &[("t.md", theirs)]);
    git(dir.path(), &["config", "diff.interHunkContext", "10"]);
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
