//! The first-parent walk of a branch whose forge can't filter by it.
//!
//! GitHub's commit list holds every commit the branch reaches, those of
//! merged branches included. A branch's own history is its head, the head's
//! first parent, and so on.

use super::forge::BranchCommit;
use std::collections::BTreeMap;

/// The commit the walk needs next.
#[derive(Debug)]
enum Next {
    /// The list's first row: the branch's head.
    Head,
    Commit(String),
    /// The walk reached a commit older than its span, or a root.
    Done,
}

/// A walk of first parents through a commit list given a page at a time.
#[derive(Debug)]
pub struct FirstParents {
    since: i64,
    until: i64,
    /// The rows read that the walk has not reached.
    unreached: BTreeMap<String, BranchCommit>,
    next: Next,
    /// The commits in the span, newest first.
    kept: Vec<BranchCommit>,
}

impl FirstParents {
    /// A walk that keeps the commits from `since` to `until`, inclusive.
    #[must_use]
    pub const fn new(since: i64, until: i64) -> Self {
        Self {
            since,
            until,
            unreached: BTreeMap::new(),
            next: Next::Head,
            kept: Vec::new(),
        }
    }

    /// Take the list's next page, newest first, and walk as far as the rows
    /// read allow. Says whether the walk is done; if not, it needs another
    /// page.
    pub fn page(&mut self, rows: Vec<BranchCommit>) -> bool {
        if matches!(self.next, Next::Head) {
            self.next = rows
                .first()
                .map_or(Next::Done, |head| Next::Commit(head.sha.clone()));
        }
        self.unreached
            .extend(rows.into_iter().map(|row| (row.sha.clone(), row)));
        while let Next::Commit(sha) = &self.next {
            let Some(commit) = self.unreached.remove(sha) else {
                return false;
            };
            self.next = match commit.parents.first() {
                Some(parent) if commit.time >= self.since => Next::Commit(parent.clone()),
                _ => Next::Done,
            };
            if (self.since..=self.until).contains(&commit.time) {
                self.kept.push(commit);
            }
        }
        true
    }

    /// The commits kept, oldest first.
    #[must_use]
    pub fn into_commits(mut self) -> Vec<BranchCommit> {
        self.kept.reverse();
        self.kept
    }
}

#[cfg(test)]
mod tests {
    use super::{BranchCommit, FirstParents};

    fn commit(sha: &str, time: i64, parents: &[&str]) -> BranchCommit {
        BranchCommit {
            sha: sha.to_owned(),
            time,
            parents: parents.iter().map(|&parent| parent.to_owned()).collect(),
            message: String::new(),
        }
    }

    fn shas(walk: FirstParents) -> Vec<String> {
        walk.into_commits()
            .into_iter()
            .map(|commit| commit.sha)
            .collect()
    }

    #[test]
    fn a_walk_skips_merged_branches_and_keeps_its_span_across_pages() {
        let mut walk = FirstParents::new(10, 40);
        // `e` merged the branch of `x` and `y`, which fall inside the span.
        assert!(!walk.page(vec![
            commit("f", 50, &["e"]),
            commit("e", 40, &["c", "y"]),
            commit("y", 35, &["x"]),
        ]));
        assert!(!walk.page(vec![commit("x", 30, &["b"]), commit("c", 25, &["b"])]));
        assert!(walk.page(vec![commit("b", 10, &["a"]), commit("a", 5, &["z"])]));
        assert_eq!(shas(walk), ["b", "c", "e"]);
    }

    #[test]
    fn a_walk_ends_at_a_root_and_on_an_empty_list() {
        let mut walk = FirstParents::new(0, 9);
        assert!(walk.page(vec![commit("a", 5, &[])]));
        assert_eq!(shas(walk), ["a"]);
        let mut walk = FirstParents::new(0, 9);
        assert!(walk.page(Vec::new()));
        assert_eq!(shas(walk), Vec::<String>::new());
    }
}
