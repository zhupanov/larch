//! `settle` (#9185) on a step directory: it reads the round's files in one
//! scan, prints the tally, and refuses with every fault and nothing on
//! stdout.
#[cfg(test)]
mod settle_tests {
    use crate::implement_epic_commands::{SettleArgs, steps};
    use std::{fs, path::Path};

    fn settle(dir: &Path, round: u32) -> Result<Vec<String>, String> {
        steps::settle(&SettleArgs {
            dir: dir.to_path_buf(),
            round,
        })
        .map(|outcome| outcome.lines)
    }

    fn write(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).expect("write");
    }

    fn step_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        write(
            dir.path(),
            "triage-1.md",
            "heads: abc\nreviewers: codex\n## 1. accepted: one\nraised: codex-1\nseverity: not blocking\nfix 1a (codex-1): a\n## 2. contested: two\nraised: codex-2\nseverity: blocking\nfix 2a (codex-2): b\nwhy: line 3 shows it\n",
        );
        write(
            dir.path(),
            "findings-1-codex.md",
            "## 1. not blocking: x\n## 2. blocking: y\n",
        );
        write(dir.path(), "log.md", "not read\n");
        fs::create_dir(dir.path().join("clones")).expect("clones");
        dir
    }

    #[test]
    fn settle_prints_each_item_and_what_is_due() {
        let dir = step_dir();
        assert_eq!(
            settle(dir.path(), 1).expect("settled"),
            [
                "item\t1\tfix\t1a\tnot blocking\taccepted",
                "item\t2\topen\t-\t-\topen",
                "settled accepted 1 agreed 0 majority 0 tie 0 dropped 0 open 1",
                "due discuss 1",
            ]
        );
        write(
            dir.path(),
            "vote-1-1-owner.md",
            "## 2. keep\nseverity: blocking\n",
        );
        write(
            dir.path(),
            "vote-1-1-codex.md",
            "heads: abc\n## 2. amend new: shorter\nseverity: blocking\nfix: one line\n",
        );
        let lines = settle(dir.path(), 1).expect("settled");
        assert_eq!(lines[1], "item\t2\tfix\t2.1.codex\tblocking\tagreed 1");
        assert_eq!(lines.last().map(String::as_str), Some("due compile"));
    }

    #[test]
    fn settle_refuses_with_every_fault() {
        let dir = step_dir();
        write(dir.path(), "vote-1-1-owner.md", "none:\n");
        let refusal = settle(dir.path(), 1).expect_err("refused");
        assert!(
            refusal.contains("the owner makes no call that can fail"),
            "{refusal}"
        );
        assert!(
            refusal.contains("; vote-1-1-owner.md's `none:` gives no reason"),
            "{refusal}"
        );
        assert!(
            settle(dir.path(), 2)
                .expect_err("no triage")
                .contains("no triage-2.md")
        );
        assert!(settle(&dir.path().join("missing"), 1).is_err());
    }
}
