//! `lift-carry` (#9202): whether the operator's lift of a PR at one head
//! carries to the head a conflict round after agreement left.
//!
//! The operator saw only the earlier head, so the lift carries only when the
//! round changed none of the PR's own commits and only merged the target in:
//!
//! 1. `git range-diff` of the PR's own commits, each head down to its merge
//!    base with the target, shows every pair `=`;
//! 2. every commit on the first-parent path from the earlier head to the new
//!    one that is not one of the PR's own commits is a merge whose second
//!    parent is in the target's history;
//! 3. each such merge's tree equals `git merge-tree --write-tree` of its two
//!    parents in every path but the ones that merge reported conflicted;
//! 4. the round's check ended with no blocking finding.
//!
//! Everything here is pure: the `git` work comes in through [`CarryGit`].

use super::checks::Files;
use std::collections::BTreeSet;

/// The `git` work the rules need, in a clone holding every commit named.
pub trait CarryGit {
    /// The best common ancestor of `left` and `right`, where a head's own
    /// commits start.
    ///
    /// # Errors
    /// Names the two commits that have none.
    fn merge_base(&self, left: &str, right: &str) -> Result<String, String>;

    /// A commit's parents, in order.
    ///
    /// # Errors
    /// Says why the commit can't be read.
    fn parents(&self, commit: &str) -> Result<Vec<String>, String>;

    /// A commit's tree.
    ///
    /// # Errors
    /// Says why the commit can't be read.
    fn tree(&self, commit: &str) -> Result<String, String>;

    /// Whether `ancestor` is in `descendant`'s history.
    ///
    /// # Errors
    /// Says why it can't be told.
    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String>;

    /// The non-merge commits of `base..head`.
    ///
    /// # Errors
    /// Says why they can't be read.
    fn own_commits(&self, base: &str, head: &str) -> Result<Vec<String>, String>;

    /// `git range-diff <old base>..<old head> <new base>..<new head>`'s
    /// output.
    ///
    /// # Errors
    /// Says why it failed.
    fn range_diff(
        &self,
        old_base: &str,
        old_head: &str,
        new_base: &str,
        new_head: &str,
    ) -> Result<String, String>;

    /// `git merge-tree --write-tree` of two commits: the merged tree and
    /// the conflicted paths.
    ///
    /// # Errors
    /// Says why it failed.
    fn merge_tree(&self, first: &str, second: &str) -> Result<(String, Vec<String>), String>;

    /// The paths that differ between two trees (each side of a rename).
    ///
    /// # Errors
    /// Says why they can't be compared.
    fn changed_paths(&self, old_tree: &str, new_tree: &str) -> Result<Vec<String>, String>;
}

/// What the rules decided.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    /// The range-diff the record carries; empty when it could not run.
    pub range_diff: String,
    /// Why the lift does not carry; `None` when it carries.
    pub not_carried: Option<String>,
}

/// The pairs of a range-diff output that are not `=`, each as its pair
/// line: a changed (`!`), dropped (`<`) or added (`>`) commit.
///
/// A pair line is told by its shape, `<n|->:  <hex|dashes> <marker> <n|->:`,
/// not by its first column: `git range-diff` right-aligns the pair numbers,
/// so with 9 or more commits on a side every pair line starts with a space.
/// Only a leading run shorter than the 4-space indent of the diff body is
/// trimmed.
#[must_use]
pub fn unequal_pairs(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|line| pair_marker(line).is_some_and(|marker| marker != "="))
        .map(str::to_owned)
        .collect()
}

/// A range-diff pair line's marker (`=`, `!`, `<` or `>`); `None` for any
/// other line.
fn pair_marker(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() >= 4 {
        return None;
    }
    let numbered = |token: &str| {
        token.strip_suffix(':').is_some_and(|number| {
            number == "-" || (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        })
    };
    let mut tokens = rest.split_whitespace();
    let (left, commit, marker, right) = (
        tokens.next()?,
        tokens.next()?,
        tokens.next()?,
        tokens.next()?,
    );
    let commit_shaped = !commit.is_empty()
        && (commit.bytes().all(|b| b.is_ascii_hexdigit()) || commit.bytes().all(|b| b == b'-'));
    (numbered(left) && commit_shaped && numbered(right) && matches!(marker, "=" | "!" | "<" | ">"))
        .then_some(marker)
}

/// Rule 4 over the step's round files; `None` when it holds, else why not.
///
/// The one check after agreement completed at `to`: its `after-<m>.md` with
/// a merged `findings-<m>.md` whose `heads:` names `to`, with no blocking
/// finding open and no `exhausted-<m>.md`.
#[must_use]
pub fn after_check(files: &Files, to: &str) -> Option<String> {
    let completed = files
        .keys()
        .filter_map(|name| {
            name.strip_prefix("after-")?
                .strip_suffix(".md")?
                .parse::<u32>()
                .ok()
        })
        .filter(|m| {
            files.get(&format!("findings-{m}.md")).is_some_and(|text| {
                super::rounds::is_check(text)
                    && text.lines().next().is_some_and(|line| {
                        line.strip_prefix("heads: ")
                            .is_some_and(|heads| heads.split(',').any(|head| head == to))
                    })
            })
        })
        .max();
    let Some(m) = completed else {
        return Some(format!("no check after agreement completed at {to}"));
    };
    if files.contains_key(&format!("exhausted-{m}.md")) {
        return Some(format!(
            "exhausted-{m}.md: the check after agreement was not made"
        ));
    }
    let findings = &files[&format!("findings-{m}.md")];
    let blocking = findings.lines().any(|line| {
        line.strip_prefix("## ")
            .and_then(|rest| rest.split_once(". "))
            .is_some_and(|(number, rest)| {
                number.bytes().all(|byte| byte.is_ascii_digit()) && rest.starts_with("blocking:")
            })
    });
    blocking.then(|| format!("findings-{m}.md left a blocking finding open"))
}

/// Decide whether a lift at `from` carries to `to`.
///
/// `target` is the target branch's commit. `checked` is rule 4: `None` when
/// the round's check ended with no blocking finding, else why not; it is
/// asked only once rules 1 to 3 hold.
///
/// # Errors
/// A `git` failure before the range-diff ran.
pub fn decide(
    git: &impl CarryGit,
    target: &str,
    from: &str,
    to: &str,
    checked: impl FnOnce() -> Option<String>,
) -> Result<Decision, String> {
    let from_base = git.merge_base(from, target)?;
    let to_base = git.merge_base(to, target)?;
    let range_diff = git.range_diff(&from_base, from, &to_base, to)?;
    let not = |why: String| Decision {
        range_diff: range_diff.clone(),
        not_carried: Some(why),
    };
    let unequal = unequal_pairs(&range_diff);
    if let Some(first) = unequal.first() {
        return Ok(not(format!(
            "the PR's own commits changed ({} pair(s) not `=`, first `{}`)",
            unequal.len(),
            first.trim()
        )));
    }
    let own: BTreeSet<String> = git.own_commits(&to_base, to)?.into_iter().collect();
    let mut merges = Vec::new();
    let mut at = to.to_owned();
    while at != from {
        let parents = git.parents(&at)?;
        if own.contains(&at) {
            match parents.first() {
                Some(first) => at.clone_from(first),
                None => return Ok(not(format!("{from} is not on {to}'s first-parent path"))),
            }
            continue;
        }
        if git.is_ancestor(&at, target)? {
            return Ok(not(format!("{from} is not on {to}'s first-parent path")));
        }
        let [first, second] = parents.as_slice() else {
            return Ok(not(format!(
                "{at} is neither one of the PR's own commits nor a merge"
            )));
        };
        if !git.is_ancestor(second, target)? {
            return Ok(not(format!(
                "the merge {at} merges {second}, which is not in the target's history"
            )));
        }
        merges.push(at.clone());
        at.clone_from(first);
    }
    for merge in &merges {
        let parents = git.parents(merge)?;
        let (tree, conflicted) = git.merge_tree(&parents[0], &parents[1])?;
        let conflicted: BTreeSet<String> = conflicted.into_iter().collect();
        let changed = git.changed_paths(&tree, &git.tree(merge)?)?;
        if let Some(path) = changed.iter().find(|path| !conflicted.contains(*path)) {
            return Ok(not(format!(
                "the merge {merge} changes {path}, which its merge left unconflicted"
            )));
        }
    }
    let not_carried = checked();
    Ok(Decision {
        range_diff,
        not_carried,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn only_equal_pairs_are_kept() {
        let output = "1:  aaaaaaa = 1:  bbbbbbb one\n2:  ccccccc ! 2:  ddddddd two\n    @@ Metadata\n-:  ------- > 3:  eeeeeee three\n";
        assert_eq!(
            unequal_pairs(output),
            [
                "2:  ccccccc ! 2:  ddddddd two",
                "-:  ------- > 3:  eeeeeee three"
            ]
        );
        assert_eq!(
            unequal_pairs("1:  aaaaaaa = 1:  aaaaaaa one\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn padded_pair_lines_are_read_by_their_shape() {
        let output = concat!(
            " 1:  562024d =  1:  562024d c1\n",
            " 2:  1234abc !  2:  4321cba c2\n",
            "    @@ Metadata\n",
            "     1:  aaaaaaa >  2:  bbbbbbb a body line shaped like a pair\n",
            " 9:  9999999 =  9:  9999999 c9\n",
            " -:  ------- > 10:  210676d extra\n",
        );
        assert_eq!(
            unequal_pairs(output),
            [
                " 2:  1234abc !  2:  4321cba c2",
                " -:  ------- > 10:  210676d extra"
            ]
        );
    }

    fn files(entries: &[(&str, &str)]) -> Files {
        entries
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect::<BTreeMap<_, _>>()
    }

    #[test]
    fn the_after_check_must_complete_at_the_new_head_clean() {
        let to = "b".repeat(40);
        let clean = format!("heads: {to}\nafter: 2\nsettled: 1\nlater: -\n");
        assert_eq!(
            after_check(
                &files(&[("after-3.md", "after: 2\n"), ("findings-3.md", &clean)]),
                &to
            ),
            None
        );
        let open = format!("{clean}## 1. blocking: a conflict with main\nraised by: codex\n");
        assert!(
            after_check(
                &files(&[("after-3.md", "after: 2\n"), ("findings-3.md", &open)]),
                &to
            )
            .is_some()
        );
        assert!(after_check(&files(&[("after-3.md", "after: 2\n")]), &to).is_some());
        assert!(
            after_check(
                &files(&[
                    ("after-3.md", "after: 2\n"),
                    ("findings-3.md", &clean),
                    ("exhausted-3.md", "exhausted: 2\n"),
                ]),
                &to
            )
            .is_some()
        );
        let elsewhere = clean.replace(&to, &"c".repeat(40));
        assert!(
            after_check(
                &files(&[("after-3.md", "after: 2\n"), ("findings-3.md", &elsewhere)]),
                &to
            )
            .is_some()
        );
    }
}
