//! Whether another head makes the reviewed change (#9147, #9190, #9761),
//! proved on complete Git trees.
//!
//! Every place protocol 2 asks it uses [`judge`]: the review gate, the
//! landing and `land --check`, `checks same`, recording a landed head, and
//! whether one PR's lift still applies. Everything here is pure: the `git`
//! work comes in through [`SameGit`].

/// The `git` work the rule needs, in a repository holding every commit named.
pub trait SameGit {
    /// The one merge base of two commits, as a full id.
    ///
    /// # Errors
    /// Says why there is none, or that there are several.
    fn merge_base(&self, left: &str, right: &str) -> Result<String, String>;

    /// Whether `ancestor` is `descendant` or in its history.
    ///
    /// # Errors
    /// Says why it can't be told.
    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String>;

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

/// Whether a new head makes the reviewed change.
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

/// Whether `head` makes the change `before` made, each from its merge base
/// with `target`:
///
/// 1. the same commit is `Same`;
/// 2. on one merge base, the complete trees decide;
/// 3. when `head`'s merge base descends from `before`'s, it is merged into
///    `before`: `Same` when that is clean (or merged clean by `rows`) with
///    exactly `head`'s tree;
/// 4. anything else is `Changed`.
///
/// A tree holds every path, mode, blob and Git link, so nothing is left out
/// of the comparison.
///
/// # Errors
/// Any `git` failure, a missing object or an ambiguous merge base: the
/// comparison could not be made, which is neither answer.
pub fn judge(
    git: &impl SameGit,
    target: &str,
    before: &str,
    head: &str,
) -> Result<Verdict, String> {
    if before == head {
        return Ok(Verdict::Same);
    }
    let before_base = git.merge_base(before, target)?;
    let head_base = git.merge_base(head, target)?;
    let made = git.tree(head)?;
    let expected = if before_base == head_base {
        Some(git.tree(before)?)
    } else if git.is_ancestor(&before_base, &head_base)? {
        git.replay(before, &head_base)?
    } else {
        None
    };
    Ok(if expected.as_ref() == Some(&made) {
        Verdict::Same
    } else {
        Verdict::Changed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Merge bases, trees and a replay's tree; base `o` precedes base `n`.
    #[derive(Default)]
    struct Fake {
        bases: BTreeMap<&'static str, &'static str>,
        trees: BTreeMap<&'static str, &'static str>,
        replay: Option<&'static str>,
    }

    impl SameGit for Fake {
        fn merge_base(&self, left: &str, _right: &str) -> Result<String, String> {
            let base = self.bases.get(left).ok_or_else(|| format!("no {left}"))?;
            Ok((*base).to_owned())
        }
        fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
            Ok((ancestor, descendant) == ("o", "n"))
        }
        fn replay(&self, _before: &str, _base: &str) -> Result<Option<String>, String> {
            Ok(self.replay.map(str::to_owned))
        }
        fn tree(&self, commit: &str) -> Result<String, String> {
            let tree = self.trees.get(commit);
            Ok((*tree.ok_or_else(|| format!("no {commit}"))?).to_owned())
        }
    }

    fn fake(before_base: &'static str, head_base: &'static str) -> Fake {
        Fake {
            bases: [("b", before_base), ("h", head_base)].into(),
            trees: [("b", "T"), ("h", "T")].into(),
            replay: None,
        }
    }

    #[test]
    fn one_base_compares_trees_and_an_advanced_one_replays() {
        let mut git = fake("o", "o");
        assert_eq!(judge(&git, "t", "b", "h"), Ok(Verdict::Same));
        git.trees.insert("h", "U");
        assert_eq!(judge(&git, "t", "b", "h"), Ok(Verdict::Changed));
        let mut git = fake("o", "n");
        assert_eq!(judge(&git, "t", "b", "h"), Ok(Verdict::Changed), "conflict");
        git.replay = Some("U");
        assert_eq!(judge(&git, "t", "b", "h"), Ok(Verdict::Changed));
        git.replay = Some("T");
        assert_eq!(judge(&git, "t", "b", "h"), Ok(Verdict::Same));
        let mut back = fake("n", "o");
        back.replay = Some("T");
        let judged = judge(&back, "t", "b", "h");
        assert_eq!(judged, Ok(Verdict::Changed), "the base went back");
    }

    #[test]
    fn an_unreadable_commit_is_no_verdict_and_an_equal_head_needs_no_read() {
        let mut git = fake("o", "o");
        assert_eq!(judge(&git, "t", "x", "h"), Err("no x".to_owned()));
        git.trees.remove("h");
        assert_eq!(judge(&git, "t", "b", "h"), Err("no h".to_owned()));
        assert_eq!(judge(&git, "t", "x", "x"), Ok(Verdict::Same));
    }
}
