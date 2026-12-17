//! `checks same` (#9190): whether a conflict's resolution after agreement
//! leaves a PR's change exactly as agreed, so it needs no reader.
//!
//! Each head is diffed against its merge base with the target. Everything
//! here is pure: the `git` work comes in through [`SameGit`], so the CLI binds
//! it to larch's git runner in the clone and the tests can fake it.

/// The `git` work the rules need, all in the owner's clone.
pub trait SameGit {
    /// The merge base of two commits.
    ///
    /// # Errors
    /// Says why there is none.
    fn merge_base(&self, left: &str, right: &str) -> Result<String, String>;

    /// `git diff -U<context> <base> <head>`.
    ///
    /// # Errors
    /// Says why the diff failed.
    fn diff(&self, base: &str, head: &str, context: u16) -> Result<Vec<u8>, String>;

    /// In a throwaway shared clone, `before` checked out detached and `base`
    /// merged in with `--no-ff` (hooks, rerere and signing off): the merged
    /// tree when the merge is clean. A conflict goes to `rows` on its
    /// conflicted `.md` paths (#9195): the tree it commits when nothing is
    /// left unmerged, else `None`.
    ///
    /// # Errors
    /// Says why the replay could not run.
    fn replay(&self, before: &str, base: &str) -> Result<Option<String>, String>;

    /// A commit's tree.
    ///
    /// # Errors
    /// Says why the commit has none.
    fn tree(&self, commit: &str) -> Result<String, String>;
}

/// Whether a new head makes the agreed change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Same,
    Changed,
}

impl Verdict {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Changed => "changed",
        }
    }
}

fn lines(diff: &[u8]) -> impl Iterator<Item = &[u8]> {
    diff.split(|byte| *byte == b'\n')
}

/// A binary file in a diff: its content is not in it.
fn binary(diff: &[u8]) -> bool {
    lines(diff).any(|line| line.starts_with(b"Binary files ") || line == b"GIT binary patch")
}

/// A 3-context diff with its index lines dropped and each hunk header's line
/// numbers dropped, its function name kept.
fn in_context(diff: &[u8]) -> Vec<Vec<u8>> {
    lines(diff)
        .filter(|line| !line.starts_with(b"index "))
        .map(|line| {
            if !line.starts_with(b"@@ ") {
                return line.to_vec();
            }
            let close = line[2..]
                .windows(2)
                .position(|pair| pair == b"@@")
                .map_or(line.len(), |at| at + 4);
            let mut kept = b"@@".to_vec();
            kept.extend_from_slice(&line[close.min(line.len())..]);
            kept
        })
        .collect()
}

/// A no-context diff as the landing gate reads a change: paths, modes, and
/// the added and removed lines, its index, similarity, hunk-header and
/// `\ No newline` lines dropped.
fn change(diff: &[u8]) -> Vec<&[u8]> {
    lines(diff)
        .filter(|line| {
            !(line.starts_with(b"index ")
                || line.starts_with(b"similarity index ")
                || line.starts_with(b"dissimilarity index ")
                || line.starts_with(b"@@")
                || line.starts_with(b"\\"))
        })
        .collect()
}

/// Whether `head` makes the change `before` made, each against its merge
/// base with `target`:
///
/// 1. a binary file in either diff is `Changed`;
/// 2. equal 3-context diffs, index lines and hunk-header line numbers
///    dropped, are `Same`;
/// 3. unequal changes (no context; index, similarity, hunk-header and
///    `\ No newline` lines dropped) are `Changed`: an edit the target also
///    made drops out of the head's change;
/// 4. otherwise `head`'s merge base merged into `before`: `Same` when clean
///    (or merged clean by `rows`) with `head`'s tree, else `Changed`.
///
/// # Errors
/// Any `git` failure.
pub fn judge(
    git: &impl SameGit,
    target: &str,
    before: &str,
    head: &str,
) -> Result<Verdict, String> {
    let before_base = git.merge_base(before, target)?;
    let head_base = git.merge_base(head, target)?;
    let agreed = git.diff(&before_base, before, 3)?;
    let new = git.diff(&head_base, head, 3)?;
    if binary(&agreed) || binary(&new) {
        return Ok(Verdict::Changed);
    }
    if in_context(&agreed) == in_context(&new) {
        return Ok(Verdict::Same);
    }
    if change(&git.diff(&before_base, before, 0)?) != change(&git.diff(&head_base, head, 0)?) {
        return Ok(Verdict::Changed);
    }
    Ok(match git.replay(before, &head_base)? {
        Some(tree) if tree == git.tree(head)? => Verdict::Same,
        _ => Verdict::Changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Diffs by `(base, head, context)`, a replay's tree, and trees.
    #[derive(Default)]
    struct Fake {
        bases: BTreeMap<String, String>,
        diffs: BTreeMap<(String, u16), String>,
        replay: Option<String>,
        trees: BTreeMap<String, String>,
    }

    impl SameGit for Fake {
        fn merge_base(&self, left: &str, _right: &str) -> Result<String, String> {
            self.bases
                .get(left)
                .cloned()
                .ok_or_else(|| format!("no {left}"))
        }
        fn diff(&self, _base: &str, head: &str, context: u16) -> Result<Vec<u8>, String> {
            Ok(self
                .diffs
                .get(&(head.to_owned(), context))
                .cloned()
                .unwrap_or_default()
                .into_bytes())
        }
        fn replay(&self, _before: &str, _base: &str) -> Result<Option<String>, String> {
            Ok(self.replay.clone())
        }
        fn tree(&self, commit: &str) -> Result<String, String> {
            Ok(self.trees.get(commit).cloned().unwrap_or_default())
        }
    }

    fn fake(pairs: &[(&str, u16, &str)]) -> Fake {
        Fake {
            bases: [("b", "o"), ("h", "n")]
                .into_iter()
                .map(|(head, base)| (head.to_owned(), base.to_owned()))
                .collect(),
            diffs: pairs
                .iter()
                .map(|(head, context, text)| (((*head).to_owned(), *context), (*text).to_owned()))
                .collect(),
            ..Fake::default()
        }
    }

    const FILE: &str = "diff --git a/f b/f\nindex 1111111..2222222 100644\n--- a/f\n+++ b/f\n";

    #[test]
    fn moved_hunks_with_the_same_context_are_the_same() {
        let agreed = format!("{FILE}@@ -1,3 +1,4 @@ fn main\n a\n+x\n b\n");
        let new = format!(
            "{}@@ -9,3 +9,4 @@ fn main\n a\n+x\n b\n",
            FILE.replace("2222222", "3333333")
        );
        let git = fake(&[("b", 3, &agreed), ("h", 3, &new)]);
        assert_eq!(judge(&git, "t", "b", "h"), Ok(Verdict::Same));
        assert_eq!(
            in_context(b"@@ -1 +1 @@ fn x"),
            [b"@@ fn x".to_vec()],
            "the function name is kept"
        );
    }

    #[test]
    fn a_binary_file_is_changed() {
        let binary = "diff --git a/i.png b/i.png\nnew file mode 100644\nBinary files /dev/null and b/i.png differ\n";
        let git = fake(&[("b", 3, binary), ("h", 3, binary)]);
        assert_eq!(judge(&git, "t", "b", "h"), Ok(Verdict::Changed));
    }

    #[test]
    fn other_lines_are_changed_and_the_same_lines_go_to_the_replay() {
        let agreed = format!("{FILE}@@ -1,3 +1,4 @@\n a\n+x\n b\n");
        let around = format!("{FILE}@@ -1,3 +1,4 @@\n c\n+x\n b\n");
        let zero = format!("{FILE}@@ -1,0 +2 @@\n+x\n");
        let other = format!("{FILE}@@ -1,0 +2 @@\n+y\n");
        let changed = fake(&[
            ("b", 3, &agreed),
            ("h", 3, &around),
            ("b", 0, &zero),
            ("h", 0, &other),
        ]);
        assert_eq!(judge(&changed, "t", "b", "h"), Ok(Verdict::Changed));
        let mut replayed = fake(&[
            ("b", 3, &agreed),
            ("h", 3, &around),
            ("b", 0, &zero),
            ("h", 0, &zero.replace("@@ -1,0 +2 @@", "@@ -5,0 +6 @@")),
        ]);
        replayed.trees.insert("h".to_owned(), "T".to_owned());
        assert_eq!(
            judge(&replayed, "t", "b", "h"),
            Ok(Verdict::Changed),
            "a conflict"
        );
        replayed.replay = Some("U".to_owned());
        assert_eq!(
            judge(&replayed, "t", "b", "h"),
            Ok(Verdict::Changed),
            "another tree"
        );
        replayed.replay = Some("T".to_owned());
        assert_eq!(judge(&replayed, "t", "b", "h"), Ok(Verdict::Same));
    }

    #[test]
    fn a_missing_merge_base_fails() {
        let git = fake(&[]);
        assert_eq!(judge(&git, "t", "x", "h"), Err("no x".to_owned()));
    }
}
