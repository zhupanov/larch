//! Landing (section 9): the pure rules. The CLI runs the landing loop against
//! the forge; this module decides same-change, the merge method, the lock
//! line, and the landing's last line.

use super::settings::MergeMethod;
use std::collections::BTreeMap;

/// One file of a diff against the target: its added and removed lines.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileChange {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// A diff against the target, by path.
pub type Change = BTreeMap<String, FileChange>;

/// Parse one file's patch: its hunks, as a forge's per-file diff gives them.
#[must_use]
pub fn parse_patch(patch: &str) -> FileChange {
    let mut file = FileChange::default();
    let mut in_hunk = false;
    for line in patch.lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if !in_hunk {
        } else if let Some(added) = line.strip_prefix('+') {
            file.added.push(added.to_owned());
        } else if let Some(removed) = line.strip_prefix('-') {
            file.removed.push(removed.to_owned());
        }
    }
    file
}

/// Parse `git diff` output: one `diff --git` section per file, named by its
/// `+++ b/` path (or `--- a/` for a deletion).
#[must_use]
pub fn parse_unified(diff: &str) -> Change {
    let mut change = Change::new();
    for section in diff
        .split("\ndiff --git ")
        .filter(|part| !part.trim().is_empty())
    {
        let hunks = section
            .find("\n@@")
            .map_or("", |start| &section[start + 1..]);
        let header = section
            .find("\n@@")
            .map_or(section, |start| &section[..start]);
        let mut path = None;
        for line in header.lines() {
            if let Some(rest) = line.strip_prefix("+++ b/") {
                path = Some(rest.to_owned());
            } else if let Some(rest) = line.strip_prefix("--- a/") {
                path.get_or_insert_with(|| rest.to_owned());
            }
        }
        if let Some(path) = path {
            change.insert(path, parse_patch(hunks));
        }
    }
    change
}

/// Whether two diffs make the same change: for each file, the multisets of
/// added and removed lines are identical, ignoring positions.
#[must_use]
pub fn same_change(left: &Change, right: &Change) -> bool {
    let normalize = |change: &Change| -> BTreeMap<String, (Vec<String>, Vec<String>)> {
        change
            .iter()
            .filter(|(_, file)| !file.added.is_empty() || !file.removed.is_empty())
            .map(|(path, file)| {
                let mut added = file.added.clone();
                let mut removed = file.removed.clone();
                added.sort();
                removed.sort();
                (path.clone(), (added, removed))
            })
            .collect()
    };
    normalize(left) == normalize(right)
}

/// The merge methods to try, in the setting's order, among those the repo
/// allows. Keeping commits allows only a merge commit.
///
/// # Errors
/// `blocked <why>` when no method fits.
pub fn merge_methods(
    order: &[MergeMethod],
    allowed: &[MergeMethod],
    keep_commits: bool,
) -> Result<Vec<MergeMethod>, String> {
    if keep_commits {
        return if allowed.contains(&MergeMethod::Merge) {
            Ok(vec![MergeMethod::Merge])
        } else {
            Err("blocked the repo allows no merge commit and the step keeps its commits".to_owned())
        };
    }
    let methods: Vec<MergeMethod> = order
        .iter()
        .copied()
        .filter(|method| allowed.contains(method))
        .collect();
    if methods.is_empty() {
        Err("blocked no allowed merge method".to_owned())
    } else {
        Ok(methods)
    }
}

/// The landing's last line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Merged,
    AlreadyMerged,
    ReviewRequired {
        pr: String,
        why: String,
    },
    Conflict {
        pr: String,
        why: String,
    },
    Red {
        pr: String,
        status: String,
        url: String,
    },
    Blocked(String),
}

impl Outcome {
    /// Render the last line for `step`.
    #[must_use]
    pub fn line(&self, step: &str) -> String {
        match self {
            Self::Merged => format!("merged {step}"),
            Self::AlreadyMerged => format!("already-merged {step}"),
            Self::ReviewRequired { pr, why } => format!("review-required {pr} {why}"),
            Self::Conflict { pr, why } => format!("conflict {pr} {why}"),
            Self::Red { pr, status, url } => format!("red {pr} {status} {url}"),
            Self::Blocked(why) => format!("blocked {why}"),
        }
    }

    /// Parse a landing's last line.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let (first, tail) = rest.split_once(' ').unwrap_or((rest, ""));
        Some(match word {
            "merged" => Self::Merged,
            "already-merged" => Self::AlreadyMerged,
            "review-required" => Self::ReviewRequired {
                pr: first.to_owned(),
                why: tail.to_owned(),
            },
            "conflict" => Self::Conflict {
                pr: first.to_owned(),
                why: tail.to_owned(),
            },
            "red" => {
                let (status, url) = tail.split_once(' ').unwrap_or((tail, ""));
                Self::Red {
                    pr: first.to_owned(),
                    status: status.to_owned(),
                    url: url.to_owned(),
                }
            }
            "blocked" => Self::Blocked(rest.to_owned()),
            _ => return None,
        })
    }
}

/// The machine-wide lock's file name: `<host>_<repo>.lock`, with `/` as `_`.
#[must_use]
pub fn lock_name(host: &str, repo: &str) -> String {
    format!("{host}_{}.lock", repo.replace('/', "_"))
}

/// The lock line: the landing's PID and `<step> of <epic>`.
#[must_use]
pub fn lock_line(pid: u32, step: &str, epic: &str) -> String {
    format!("{pid} {step} of {epic}\n")
}

/// The PID a lock line names.
#[must_use]
pub fn lock_pid(line: &str) -> Option<u32> {
    line.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/x b/x\nindex 1..2\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-old\n--- not a header\n+new\n context\n+two\n";

    #[test]
    fn same_change_ignores_positions() {
        let left = parse_unified(DIFF);
        assert_eq!(left["x"].removed, ["old", "-- not a header"]);
        let moved = parse_unified(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -9 +9 @@\n+two\n--- not a header\n-old\n+new\n",
        );
        assert!(same_change(&left, &moved));
        let other =
            parse_unified("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n+new\n-old\n");
        assert!(!same_change(&left, &other));
        let elsewhere = parse_unified(&DIFF.replace("a/x", "a/y").replace("b/x", "b/y"));
        assert!(!same_change(&left, &elsewhere));
        let two = parse_unified(&format!(
            "{DIFF}diff --git a/n b/n\n--- /dev/null\n+++ b/n\n@@ -0,0 +1 @@\n+a\n"
        ));
        assert_eq!(two["n"].added, ["a"]);
        let deleted =
            parse_unified("diff --git a/d b/d\n--- a/d\n+++ /dev/null\n@@ -1 +0,0 @@\n-a\n");
        assert_eq!(deleted["d"].removed, ["a"]);
        let empty = parse_unified("diff --git a/e b/e\n--- a/e\n+++ b/e\n");
        assert!(same_change(&Change::new(), &empty));
        assert_eq!(
            parse_patch("+ignored before a hunk\n@@ -1 +1 @@\n+x\n").added,
            ["x"]
        );
    }

    #[test]
    fn merge_methods_follow_the_setting_and_keep_commits() {
        use MergeMethod::{Merge, Rebase, Squash};
        assert_eq!(
            merge_methods(&[Squash, Merge, Rebase], &[Merge, Rebase], false),
            Ok(vec![Merge, Rebase])
        );
        assert_eq!(
            merge_methods(&[Squash, Merge], &[Squash, Merge], true),
            Ok(vec![Merge])
        );
        assert!(
            merge_methods(&[Squash], &[Squash], true)
                .unwrap_err()
                .starts_with("blocked")
        );
        assert!(merge_methods(&[Squash], &[Rebase], false).is_err());
    }

    #[test]
    fn last_lines_round_trip() {
        let outcomes = [
            Outcome::Merged,
            Outcome::AlreadyMerged,
            Outcome::ReviewRequired {
                pr: "o/r#1".into(),
                why: "code owner".into(),
            },
            Outcome::Conflict {
                pr: "o/r#1".into(),
                why: "update".into(),
            },
            Outcome::Red {
                pr: "o/r#1".into(),
                status: "manual".into(),
                url: "U".into(),
            },
            Outcome::Blocked("tries 5".into()),
        ];
        for outcome in outcomes {
            assert_eq!(Outcome::parse(&outcome.line("7b")), Some(outcome));
        }
        assert_eq!(Outcome::parse("bogus x"), None);
        assert_eq!(lock_name("github.com", "o/r"), "github.com_o_r.lock");
        assert_eq!(lock_pid(&lock_line(42, "7b", "o/r#1")), Some(42));
        assert_eq!(lock_pid("x"), None);
    }
}
