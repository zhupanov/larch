//! The audit's review panel (#9237): the snapshot of larch's source every
//! reviewer reads, what a call is staged with, and the form of a review.
//!
//! The command that clones, probes and calls the CLIs is larch-cli's; this
//! holds the texts and names it works with. A panel's files are all under
//! `<run>/panel/`, but a finished review, `<run>/review-<reviewer>.md`.

pub mod answer;
pub mod shipped;

use crate::{
    audit_epic_run::settings,
    implement_epic::{
        settings::{Seconds, parse_seconds},
        table::one_line,
        version::commit_or_unknown,
    },
};
use std::path::Path;

/// The brief every reviewer of a review reads first.
pub const REVIEW_BRIEF: &str =
    include_str!("../../../../skills/audit-epic-run/references/review.md");
/// The brief every reviewer reads first in each round of the vote.
pub const VOTE_BRIEF: &str = include_str!("../../../../skills/audit-epic-run/references/vote.md");
/// The directory of a run directory that holds the panel's files.
pub const PANEL_DIR: &str = "panel";
/// The snapshot's record in the panel's directory.
pub const SNAPSHOT_FILE: &str = "snapshot";
/// The proposal every reviewer is given.
pub const PROPOSAL_FILE: &str = "proposal.md";
/// The setting of a review call's time limit, after the settings' prefix.
pub const REVIEW_SECONDS_SETTING: &str = "REVIEW_SECONDS";
/// A review reads two skills whole: four times a step's call.
const DEFAULT_REVIEW_SECONDS: &str = "3600";
/// The setting of a vote call's time limit, after the settings' prefix.
pub const VOTE_SECONDS_SETTING: &str = "VOTE_SECONDS";
/// A vote reads a thread, not two skills: a step's call.
const DEFAULT_VOTE_SECONDS: &str = "900";
/// What a review of the shipped tree says after its head line.
pub const SHIPPED_LINE: &str = "read: the shipped skill text; the Rust was not read";

/// Where the snapshot's commit was read from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Checkout,
    Upstream,
}

impl Origin {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Checkout => "checkout",
            Self::Upstream => "upstream",
        }
    }
}

/// What every reviewer of an audit reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Snapshot {
    /// A verified commit of larch's source. `dirty` says the checkout had
    /// uncommitted edits, which no reviewer reads.
    Commit {
        sha: String,
        origin: Origin,
        dirty: bool,
    },
    /// The installed plugin's text, and why no commit was to be had.
    Shipped { version: String, why: String },
}

impl Snapshot {
    /// The record's one line.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Commit { sha, origin, dirty } => format!(
                "snapshot commit {sha} {}{}\n",
                origin.as_str(),
                if *dirty { " dirty" } else { "" }
            ),
            Self::Shipped { version, why } => {
                format!("snapshot shipped {version} {}\n", one_line(why))
            }
        }
    }

    /// Parse a record; `None` for any other text.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let line = text.strip_suffix('\n')?;
        if line.contains('\n') {
            return None;
        }
        if let Some(rest) = line.strip_prefix("snapshot shipped ") {
            let (version, why) = rest.split_once(' ')?;
            return Some(Self::Shipped {
                version: version.to_owned(),
                why: why.to_owned(),
            });
        }
        let words: Vec<&str> = line.strip_prefix("snapshot commit ")?.split(' ').collect();
        let (sha, origin, dirty) = match words.as_slice() {
            [sha, origin] => (*sha, *origin, false),
            [sha, origin, "dirty"] => (*sha, *origin, true),
            _ => return None,
        };
        let origin = match origin {
            "checkout" => Origin::Checkout,
            "upstream" => Origin::Upstream,
            _ => return None,
        };
        (commit_or_unknown(Some(sha)) == sha).then(|| Self::Commit {
            sha: sha.to_owned(),
            origin,
            dirty,
        })
    }
}

/// The time limit of a review call.
///
/// # Errors
/// Names the setting when it is no number of seconds above 0.
pub fn review_seconds(lookup: impl Fn(&str) -> Option<String>) -> Result<Seconds, String> {
    seconds(lookup, REVIEW_SECONDS_SETTING, DEFAULT_REVIEW_SECONDS)
}

/// The time limit of a vote call.
///
/// # Errors
/// Names the setting when it is no number of seconds above 0.
pub fn vote_seconds(lookup: impl Fn(&str) -> Option<String>) -> Result<Seconds, String> {
    seconds(lookup, VOTE_SECONDS_SETTING, DEFAULT_VOTE_SECONDS)
}

fn seconds(
    lookup: impl Fn(&str) -> Option<String>,
    setting: &str,
    default: &str,
) -> Result<Seconds, String> {
    let default = parse_seconds(default).ok_or("no default time limit")?;
    settings::read(
        lookup,
        setting,
        default,
        "a number of seconds above 0",
        parse_seconds,
    )
}

/// The one-line prompt of a call staged in `stage` of `clone`.
#[must_use]
pub fn prompt(stage: &Path, clone: &Path) -> String {
    let (stage, clone) = (stage.display(), clone.display());
    format!(
        "Read {stage}/brief.md first, and do what it says. What it names is in {stage}/, beside it, and the code is the clone, {clone}: read only those, write no file, run no forge CLI, and give your answer between the markers the brief gives."
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Origin, REVIEW_BRIEF, Snapshot, VOTE_BRIEF, answer, prompt, review_seconds, vote_seconds,
    };
    use std::path::Path;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn a_record_reads_back_as_it_was_written() {
        let commit = |origin, dirty| Snapshot::Commit {
            sha: SHA.to_owned(),
            origin,
            dirty,
        };
        let shipped = Snapshot::Shipped {
            version: "58.2.0".to_owned(),
            why: "no source commit is known".to_owned(),
        };
        for (snapshot, line) in [
            (
                commit(Origin::Checkout, true),
                format!("snapshot commit {SHA} checkout dirty\n"),
            ),
            (
                commit(Origin::Upstream, false),
                format!("snapshot commit {SHA} upstream\n"),
            ),
            (
                shipped,
                "snapshot shipped 58.2.0 no source commit is known\n".to_owned(),
            ),
        ] {
            assert_eq!(snapshot.render(), line);
            assert_eq!(Snapshot::parse(&line), Some(snapshot));
        }
        for bad in [
            "",
            "snapshot commit 0123456 checkout\n",
            &format!("snapshot commit {SHA} elsewhere\n"),
            &format!("snapshot commit {SHA} checkout clean\n"),
            &format!("snapshot commit {SHA} checkout"),
            "snapshot shipped 58.2.0\n",
        ] {
            assert_eq!(Snapshot::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_prompt_is_one_line_and_the_brief_gives_the_markers() {
        let text = prompt(Path::new("/c/.git/scratch/review-1"), Path::new("/c"));
        assert!(text.starts_with("Read /c/.git/scratch/review-1/brief.md first,"));
        assert!(!text.contains('\n'));
        for marker in [answer::OPEN, answer::CLOSE] {
            for brief in [REVIEW_BRIEF, VOTE_BRIEF] {
                assert!(brief.lines().any(|line| line == marker));
            }
        }
    }

    #[test]
    fn a_review_has_an_hour_and_a_vote_a_steps_limit_unless_set_otherwise() {
        assert_eq!(review_seconds(|_| None).expect("default").text, "3600");
        let why = review_seconds(|_| Some("0".to_owned())).expect_err("zero");
        assert_eq!(
            why,
            "LARCH_AUDIT_EPIC_RUN_REVIEW_SECONDS must be a number of seconds above 0"
        );
        assert_eq!(vote_seconds(|_| None).expect("default").text, "900");
    }
}
