//! What a checker of repairs gets (#9830), as the files beside its brief.

use super::{
    checked::{form, only_repairs},
    claims::{Claim, Inventory, Sorting},
    conversation::{Began, Launch, Launched},
    panel::{HostRole, Panel},
    repairs::{Repairs, asked, inset},
    rounds::LAST_SEARCH,
    subject::{Commit, Revision, Unit},
};
use crate::implement_epic::{
    brief::shared_text,
    panel_answer::{CLOSE, OPEN},
};
use std::fmt::Write as _;

const CHECK: &str = include_str!("../../../../skills/shared/review/check.md");

/// The heading of what a checker may raise once more, in [`Material::directions`].
pub const AGAIN: &str = "## What to raise again";

/// [`Material::directions`] of the check in a child's round `round`, which also says what
/// of `raised.md` may come back.
#[must_use]
pub fn of_child(round: u8) -> String {
    let others = if round > LAST_SEARCH {
        "Nobody searches in this round: it is the review's last."
    } else {
        "Another reviewer searches what changed since the last review, at the same time as you check."
    };
    let mut text = format!(
        "\n## New claims in this round\n\n{others} So don't search. Raise only a defect that one of these repairs brings, makes reachable or makes worse. This holds in place of what is said above on new claims.\n"
    );
    if round > LAST_SEARCH {
        let _ = write!(
            text,
            "\n{AGAIN}\n\nA defect of `raised.md` that was repaired and is back.\n"
        );
    }
    text
}

/// Everything a check is about.
pub struct Material<'a> {
    /// What the change is about, in the words of its author and of the plan: evidence.
    pub note: &'a str,
    /// What larch itself tells the checker of this round. It stands in the brief, since
    /// no text beside that can give leave.
    pub directions: &'a str,
    pub repairs: &'a Repairs,
    /// One for each PR, in the order of the repairs' revisions.
    pub changes: &'a [PrChange],
    /// The full material of the review: paths and texts.
    pub review: &'a [(String, String)],
    /// The claims of every round and search before this check, whoever raised
    /// them.
    pub before: &'a [Inventory],
}

/// One PR since the commit reviewed last.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrChange {
    pub reviewed: Revision,
    pub now: Revision,
    /// Whether the reviewed commit is still in the PR's history.
    pub goes_on: bool,
    pub pushes: Vec<Push>,
    pub files: Vec<(Origin, String)>,
    pub own: String,
    pub target: String,
    pub resolutions: String,
}

/// One push, by its head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Push {
    pub head: Commit,
    /// The commits it added, the oldest first, with their subjects.
    pub commits: Vec<(Origin, Commit, String)>,
}

/// Where a change comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Own,
    /// The target branch alone.
    Target,
    Both,
    /// Nobody can tell whether it is the change's own.
    Unknown,
}

impl Origin {
    const fn word(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Target => "target",
            Self::Both => "both",
            Self::Unknown => "unknown",
        }
    }
}

/// The commits that the material binds the check to.
#[must_use]
pub fn revisions(changes: &[PrChange]) -> Vec<Revision> {
    changes.iter().map(|change| change.now.clone()).collect()
}

/// The files of a check launched as `launch`.
///
/// `refused` says why the last attempt's answer could not be read. A session that begins gets the same
/// files, and is told to read all of them and the repository's rules first.
#[must_use]
pub fn files(
    material: &Material<'_>,
    launch: &Launch,
    refused: Option<&str>,
) -> Vec<(String, String)> {
    let mut files = vec![
        ("brief.md".to_owned(), brief(material, launch, refused)),
        ("note.md".to_owned(), material.note.to_owned()),
    ];
    files.extend(of_repairs(
        material.repairs,
        material.changes,
        material.before,
    ));
    let review = material.review.iter();
    files.extend(review.map(|(path, text)| (format!("review/{path}"), text.clone())));
    files
}

/// What a search of what changed since the last round gets beside the requirements: the
/// repairs with what was asked, the commits, the changes, and what was raised before.
#[must_use]
pub fn of_repairs(
    repairs: &Repairs,
    changes: &[PrChange],
    before: &[Inventory],
) -> Vec<(String, String)> {
    let mut files = vec![
        ("settled.md".to_owned(), asked(&repairs.due)),
        ("answers.md".to_owned(), repairs.text()),
        ("revisions.md".to_owned(), since(changes)),
        ("raised.md".to_owned(), raised(before)),
    ];
    files.extend(patches(changes));
    files
}

/// What each of `changes` changed: by the PR itself, by its target, and where a merge
/// resolved a conflict.
#[must_use]
pub fn patches(changes: &[PrChange]) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for (number, change) in (1..).zip(changes) {
        files.push((format!("own-{number}.patch"), change.own.clone()));
        for (name, text) in [
            ("target", &change.target),
            ("resolution", &change.resolutions),
        ] {
            if !text.is_empty() {
                files.push((format!("{name}-{number}.patch"), text.clone()));
            }
        }
    }
    files
}

fn brief(material: &Material<'_>, launch: &Launch, refused: Option<&str>) -> String {
    let mut text = format!("{}\n\n## Your session\n\n", shared_text(CHECK));
    text.push_str(&session(launch, &Read { goes_on: "Read what changed since. The first review's material is in `review/` where you need it again.", afresh: AFRESH }, refused));
    if material.repairs.only_repairs {
        text.push_str(&only_repairs());
    }
    text.push_str(material.directions);
    text.push_str("\n## Your answer\n\nEnd with your answer between the two marker lines, every repair once. Leave out `## new` where you raise nothing, and `older:` where it doesn't apply.\n\n```text\n");
    text.push_str(&form(material.repairs, &revisions(material.changes)));
    text.push_str("```\n");
    text
}

/// What a session is told of what it reads.
pub(super) struct Read<'a> {
    /// One that goes on.
    pub goes_on: &'a str,
    /// One that begins, before it judges.
    pub afresh: &'a str,
}

/// For a session that finds the review's material in `review/`.
pub(super) const AFRESH: &str = "Before you judge, read as a new reviewer does: the repository's rules in full (`AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md` and the rule files they name, where they exist), then everything in `review/`.";

/// The brief of a second call in the conversation that gave the refused answer
/// to it: `why` it was refused and the form, and nothing of the work again.
#[must_use]
pub fn correction(why: &str) -> String {
    format!(
        "# Your last answer\n\nIt could not be taken: {why}.\n\nThe brief, what you read and what you judged are in this conversation. Correct what is named here, judge what it shows to be left open, and nothing else again. The files that the brief named are beside this one again. Open one only where the correction needs it.\n\nThen give the whole answer once more in the form that the brief asked for, between the same two marker lines:\n\n```text\n{OPEN}\n<the whole answer>\n{CLOSE}\n```\n{DECLINING}"
    )
}

/// What every reviewer is told of declining. No digest that a call is held to covers it.
const DECLINING: &str = "\nIf you decline any part of this work, for whatever reason, what you leave out isn't examined. Then say so and give no other result: between the marker lines write only the line `declined: <what>`. Another reviewer then does all of it.\n";

/// What a reviewer is told of its session and of what it reads, and why its
/// last answer was `refused`.
pub(super) fn session(launch: &Launch, read: &Read<'_>, refused: Option<&str>) -> String {
    let Read { goes_on, afresh } = read;
    let mut text = if launch.resume.is_some() {
        format!("You reviewed this change before, in this conversation. {goes_on}\n")
    } else {
        let began = match launch.began {
            Began::First => "This is your first call in this review.",
            Began::Lost => {
                "An earlier session of yours reviewed this change. It can't be continued, and you know nothing of it."
            }
            Began::OtherAccount | Began::OtherSetup => {
                "Another session reviewed this change before. You can't continue it, and you know nothing of it."
            }
            Began::StandIn => {
                "You stand in for a reviewer that can't be called. You know nothing of its session."
            }
        };
        format!("{began} {} {afresh}\n", apart(&launch.runs_on.setup.model))
    };
    text.push_str(&earlier(launch));
    text.push_str(DECLINING);
    if let Some(why) = refused {
        let _ = writeln!(
            text,
            "\nYour last answer could not be read: {why}. Give the whole answer again."
        );
    }
    text
}

/// How a reviewer on `model` stands to the change's owner. That both are assigned
/// one model is told from their rows: another name shows no independence.
fn apart(model: &str) -> String {
    let own = "You judge apart from whoever wrote the change: what they say is evidence, and no reason to agree.";
    let owner =
        Panel::shipped().and_then(|panel| Ok(panel.hosted(HostRole::Owner)?.setup.model.clone()));
    if owner.is_ok_and(|owner| owner == model) {
        format!(
            "{own} They are assigned the same model as you ({model}), so you may share their mistakes: check what looks right to you too."
        )
    } else {
        own.to_owned()
    }
}

/// The file with the answer of an earlier call of the same role.
#[must_use]
pub fn earlier_file(of: &Launched) -> String {
    let call = &of.call;
    let below = match &call.place.unit {
        Unit::Repairs { check, .. } => format!("{check}/"),
        Unit::Child { .. } | Unit::Epic { .. } | Unit::Resolution { .. } | Unit::Closing { .. } => {
            String::new()
        }
    };
    let duty = format!("{:?}", call.duty).to_lowercase();
    format!(
        "earlier/{below}{duty}-{}-{}-{}.md",
        call.place.round, call.part, call.reviewer
    )
}

/// What a session is told of the answers that its role gave without it.
fn earlier(launch: &Launch) -> String {
    if launch.unseen.is_empty() {
        return String::new();
    }
    let mut text =
        "\nYour role gave these answers in this review without this session. They stand. Read them, and go on from them:\n\n"
            .to_owned();
    for of in &launch.unseen {
        let _ = writeln!(text, "- `{}`, by {}", earlier_file(of), of.call.reviewer);
    }
    text
}

/// `raised.md`: what was raised before, and what became of it.
fn raised(before: &[Inventory]) -> String {
    let mut text = String::new();
    for inventory in before {
        let _ = writeln!(text, "# Round {}\n", inventory.place.round);
        for claim in &inventory.claims {
            let _ = writeln!(text, "## {}. {}\n", claim.id, inset(&claim.title));
            let _ = writeln!(text, "at: {}", inset(&claim.at));
            let _ = writeln!(text, "decision: {}", became(inventory, claim));
            for one in &claim.texts {
                let _ = writeln!(text, "text: {}", inset(one));
            }
            text.push('\n');
        }
    }
    if text.is_empty() {
        text.push_str("Nothing was raised before.\n");
    }
    text
}

fn became(inventory: &Inventory, claim: &Claim) -> String {
    let Sorting::Ended { groups, .. } = &inventory.sorting else {
        return "none yet".to_owned();
    };
    let group = groups.iter().find(|group| group.claims.contains(&claim.id));
    group.map_or_else(
        || "none yet".to_owned(),
        |group| {
            let outcome = &group.outcome;
            format!("{}: {}", outcome.side.word(), inset(&outcome.last()))
        },
    )
}

/// `revisions.md`.
fn since(changes: &[PrChange]) -> String {
    let mut text = String::new();
    for (number, change) in (1..).zip(changes) {
        let _ = writeln!(text, "# {number}. {}\n", change.now.of);
        for (when, revision) in [("reviewed", &change.reviewed), ("now", &change.now)] {
            let _ = writeln!(
                text,
                "{when}: {}, its change starts at {}",
                revision.head, revision.base
            );
        }
        if !change.goes_on {
            text.push_str("The history was rewritten: the reviewed commit is no longer in it.\n");
        }
        for (push, one) in (1..).zip(&change.pushes) {
            let _ = writeln!(text, "\n## Push {push}: {}\n", one.head);
            for (origin, commit, subject) in &one.commits {
                let _ = writeln!(text, "- {} {commit} {subject}", origin.word());
            }
        }
        text.push_str("\n## Files changed since the reviewed commit\n\n");
        for (origin, path) in &change.files {
            let _ = writeln!(text, "- {} {path}", origin.word());
        }
        text.push('\n');
    }
    text
}
