//! What is left when a review's last round has ended.

use super::{
    claims::{Group, Inventory},
    record::Record,
    repairs::{Due, Fix, Shown},
    settled::{Condition, Item, Said, Settled},
    subject::{
        Assignment, Commit, Digest, Evidence, EvidenceKind, ItemId, Obligation, Party, Place,
        Revision, Severity, distinct, filled,
    },
    verdict::Side,
};
use crate::{private_key_line, redact_issue_text_outbound};
use serde::{Deserialize, Serialize};
use std::fmt;

/// What the review hands on. One with nothing in it says that nothing is left.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Left {
    /// The last round.
    pub place: Place,
    /// Where each PR stood when the review ended.
    pub revisions: Vec<Revision>,
    pub repairs: Vec<LastRepair>,
    pub disagreements: Vec<Carried>,
    /// Serious items whose condition is not met. A child's review leaves none, since
    /// such an item blocks its landing. The field stays for the records that are
    /// posted, and [`super::remainder`] tells of what one holds.
    pub open: Vec<Open>,
    pub gaps: Vec<Gap>,
}

/// A repair that nobody checked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LastRepair {
    /// The defect and the condition it was to meet.
    pub due: Due,
    /// What its author did, and how it was tested.
    pub fix: Fix,
    /// The revisions that a reviewer read last.
    pub reviewed: Vec<Revision>,
    /// What its push changed since the push or the review before it.
    pub changes: Vec<Touched>,
}

impl LastRepair {
    /// Of each PR the commit that a reviewer read last, and that of the repair.
    pub fn commits(&self) -> impl Iterator<Item = String> + '_ {
        self.changes.iter().map(|it| {
            let change = &it.change;
            let read = self.reviewed.iter().find(|it| it.of == change.pr);
            let read = read.map_or("no commit", |it| it.head.as_str());
            format!(
                "{}: read last at {read}, repaired at {}",
                change.pr, change.to
            )
        })
    }
}

/// What a push changed in one PR.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Touched {
    pub change: Change,
    /// What the PR itself changed: nothing that came from the target alone.
    pub paths: Vec<String>,
    /// Whether the PR's own change is proven to be the same as before, on a
    /// newer commit of the target.
    pub equivalent: bool,
}

/// The assignments of a round that nobody took.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gaps {
    pub place: Place,
    pub gaps: Vec<Gap>,
}

/// What a change after a review answers.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Cause {
    Item(ItemId),
    /// A failed job of CI, or a check of the validation before the push.
    Job(String),
    /// A conflict with the target's commit.
    Conflict(Commit),
}

impl Cause {
    /// The settled item, where it is one.
    #[must_use]
    pub const fn item(&self) -> Option<&ItemId> {
        match self {
            Self::Item(id) => Some(id),
            Self::Job(_) | Self::Conflict(_) => None,
        }
    }

    /// The job that a forge or a validation calls `name`. An answer, and every
    /// text for people, has to name it, so one with a private key's BEGIN mark
    /// goes by its digest. One that looks like a key has it beside its public form, in
    /// which two names can be alike.
    #[must_use]
    pub fn job(name: &str) -> Self {
        Self::Job(public_name(name, name).unwrap_or_else(|| name.to_owned()))
    }
}

/// `name` as everyone may read it, with the digest of `whole`, which it stands for. `None`
/// where it is public as it is, as what this gives is.
pub(super) fn public_name(name: &str, whole: &str) -> Option<String> {
    if private_key_line(name).is_some() {
        let digest = Digest::of(whole);
        return Some(format!("with a key's mark in its name, {digest}"));
    }
    let public = redact_issue_text_outbound(name).ok()?;
    (public != name).then(|| format!("{public}, {}", Digest::of(whole)))
}

/// The name an answer has it by: `7b-1`, `job CI/test`, `conflict <commit>`.
impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Item(id) => write!(f, "{id}"),
            Self::Job(name) => write!(f, "job {name}"),
            Self::Conflict(commit) => write!(f, "conflict {commit}"),
        }
    }
}

/// What changed between two heads of a PR.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub pr: String,
    pub from: Commit,
    pub to: Commit,
    /// The digest of the change between them.
    pub digest: Digest,
}

impl Change {
    pub(super) fn check(&self) -> Result<(), String> {
        filled("a change", "PR", &self.pr)?;
        if self.from == self.to {
            return Err(format!("{}: a change from {} to itself", self.pr, self.to));
        }
        Ok(())
    }
}

/// An item on which the two voices ended apart, or that they left without a repair, with
/// both their last words.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Carried {
    pub item: ItemId,
    /// The place and title of each claim in it.
    pub about: Vec<String>,
    pub outcome: Settled,
    /// Each voice's last word.
    pub said: Vec<Said>,
    pub decided_by: String,
}

impl Carried {
    /// What goes on of `item`, whose claims `inventory` has; `None` where the voices
    /// agreed, or one alone answered.
    #[must_use]
    pub fn of(item: &Item, inventory: &Inventory) -> Option<Self> {
        let last = item.split()?;
        let about = item.claims.iter().filter_map(|of| {
            let claim = inventory.claim(&of.claim)?;
            Some(format!("{}: {}", claim.at, claim.title))
        });
        Some(Self {
            item: item.id.clone(),
            about: about.collect(),
            outcome: item.outcome.clone(),
            said: last.into_iter().cloned().collect(),
            decided_by: item.apart.clone()?,
        })
    }

    /// Whether the voices ended apart on it, as far as its words are there. One that fell
    /// silent before the end is no side of it.
    #[must_use]
    pub fn is_split(&self) -> bool {
        let end = self.said.last().map(|it| it.exchange);
        let mut last = self.said.iter().filter(|it| Some(it.exchange) == end);
        self.outcome != Settled::Left || last.any(|it| it.verdict.side != Side::Leave)
    }

    /// What goes on of `group`, which the voices left of `inventory` as `item`.
    #[must_use]
    pub fn left(item: ItemId, group: &Group, inventory: &Inventory) -> Self {
        let claims = group.claims.iter().filter_map(|it| inventory.claim(it));
        let said = &group.outcome.said;
        let end = said.last().map(|it| it.exchange);
        let is_alone = said.iter().filter(|it| Some(it.exchange) == end).count() == 1;
        Self {
            item,
            about: (claims.map(|it| format!("{}: {}", it.at, it.title))).collect(),
            outcome: Settled::Left,
            said: group.outcome.last_words().cloned().collect(),
            decided_by: if is_alone {
                "one voice alone answered to the end, and what each said last".to_owned()
            } else {
                "what each voice said last".to_owned()
            },
        }
    }
}

/// A serious defect that is still there.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub item: ItemId,
    pub severity: Severity,
    pub why: String,
    /// The files that its repair changed, where it is kept private.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
}

/// Coverage that a reviewer owed and nobody gave.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub reviewer: Party,
    pub assignment: Assignment,
    /// What stays unexamined; the whole assignment when nothing is named.
    pub what: Option<Obligation>,
    pub why: String,
}

/// What stands for the words of a review that told of something about security.
const KEPT: &str = "kept private, since the review tells of something about security";

impl Left {
    /// The same without the review's words: everything is named, graded and tied to its
    /// commits, and says nothing else. A job goes by its number among those here.
    #[must_use]
    pub fn without_words(&self) -> Self {
        let kept = || KEPT.to_owned();
        let mut jobs: Vec<&str> = Vec::new();
        for repair in &self.repairs {
            if let Cause::Job(name) = &repair.due.cause
                && !jobs.contains(&name.as_str())
            {
                jobs.push(name);
            }
        }
        let unnamed = |cause: &Cause| match cause {
            Cause::Job(name) => {
                let at = jobs.iter().position(|it| it == name);
                Cause::Job(format!("{} kept private", at.map_or(0, |at| at + 1)))
            }
            other => other.clone(),
        };
        let repairs = self.repairs.iter().map(|it| {
            let due = Due {
                cause: unnamed(&it.due.cause),
                failure: kept(),
                required: kept(),
                cases: Vec::new(),
                proof: format!(
                    "{KEPT}. Look at the whole change yourself: when you can't tell, it is `not done`"
                ),
                evidence: Vec::new(),
                ..it.due.clone()
            };
            let none = || Shown::Not { why: kept() };
            let fix = Fix {
                commit: it.fix.commit.clone(),
                change: kept(),
                failed: none(),
                // The failure is its only case now.
                cases: vec![vec![Evidence {
                    kind: EvidenceKind::Code,
                    reference: it.fix.commit.to_string(),
                    shows: kept(),
                }]],
                nearby: none(),
                recovery: none(),
                elsewhere: kept(),
                no_test: Some(kept()),
                left: it.fix.left.as_ref().map(|_| kept()),
            };
            let changes = it.changes.iter().map(|it| Touched {
                paths: Vec::new(),
                ..it.clone()
            });
            LastRepair {
                due,
                fix,
                changes: changes.collect(),
                ..it.clone()
            }
        });
        let disagreements = self.disagreements.iter().map(|it| {
            let outcome = match &it.outcome {
                Settled::Repair { severity, .. } => Settled::Repair {
                    severity: *severity,
                    condition: Condition {
                        failure: kept(),
                        required: kept(),
                        cases: Vec::new(),
                        proof: kept(),
                        ways: Vec::new(),
                    },
                },
                other => other.clone(),
            };
            Carried {
                item: it.item.clone(),
                about: Vec::new(),
                outcome,
                said: Vec::new(),
                decided_by: kept(),
            }
        });
        Self {
            repairs: repairs.collect(),
            disagreements: disagreements.collect(),
            open: (self.open.iter())
                .map(|it| Open {
                    why: kept(),
                    changed: Vec::new(),
                    ..it.clone()
                })
                .collect(),
            ..self.clone()
        }
    }

    /// Whether this may be what [`Self::without_words`] gave, so that another record may
    /// say more.
    #[must_use]
    pub fn lacks_words(&self) -> bool {
        let said = [
            self.repairs.is_empty(),
            self.disagreements.is_empty(),
            self.open.is_empty(),
        ];
        said.contains(&false) && *self == self.without_words()
    }

    /// Whether nothing is left.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.repairs.is_empty()
            && self.disagreements.is_empty()
            && self.open.is_empty()
            && self.gaps.is_empty()
    }
}

impl Record for Left {
    const KIND: &'static str = "review-left";
    const VERSION: u32 = 3;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        distinct("a PR", self.revisions.iter().map(|it| &it.of))?;
        for repair in &self.repairs {
            repair.due.check()?;
            repair.fix.check(&repair.due)?;
            if repair.changes.is_empty() {
                return Err(format!(
                    "{}: its last repair changed nothing",
                    repair.due.cause
                ));
            }
            for touched in &repair.changes {
                touched.change.check()?;
                let pr = &touched.change.pr;
                if !repair.reviewed.iter().any(|it| it.of == *pr) {
                    return Err(format!("{pr} was repaired and never reviewed"));
                }
                if !self.revisions.iter().any(|it| it.of == *pr) {
                    return Err(format!("{pr} was repaired and is no PR of the review"));
                }
            }
        }
        if self.revisions.is_empty() {
            return Err("it names no PR".to_owned());
        }
        distinct(
            "a last repair",
            (self.repairs.iter()).map(|it| (&it.due.cause, &it.fix.commit)),
        )?;
        distinct(
            "a disagreement",
            self.disagreements.iter().map(|it| &it.item),
        )?;
        distinct("an open item", self.open.iter().map(|it| &it.item))?;
        for open in &self.open {
            filled(&format!("item {}", open.item), "reason", &open.why)?;
        }
        check_gaps(&self.gaps)
    }
}

fn check_gaps(gaps: &[Gap]) -> Result<(), String> {
    distinct(
        "a gap",
        (gaps.iter()).map(|it| (&it.reviewer, &it.assignment, &it.what)),
    )?;
    gaps.iter().try_for_each(|gap| {
        if let Some(what) = &gap.what {
            what.check()?;
        }
        filled(&format!("{}'s gap", gap.reviewer), "reason", &gap.why)
    })
}

impl Record for Gaps {
    const KIND: &'static str = "review-gaps";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        check_gaps(&self.gaps)
    }
}
