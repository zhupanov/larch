//! A PR merged by someone else at another head than the step agreed on
//! (#9788): what merged, kept in the step's note beside its agreed head.
//!
//! The note is the state table's, so it stays through a change of session.
//! Until the comparison shows the reviewed change, or the operator says what
//! becomes of another one, the step frees nothing ([`open`]) and keeps its
//! clones. Neither end counts as a review of the change that merged.

use super::{
    forge::RunForge,
    identity::{StackResult, StepPr, stack_change},
    lift::with_note,
};

const ENTRY: &str = "merged elsewhere ";
const UNCOMPARED: &str = ", and can't be compared: ";
/// Leads a line `<PR> <head> <merge commit or ->` of a landing's output for a
/// merge read past a PR of the step that could not be judged: the `head` lines
/// are the step's PRs in order, up to that one.
pub const APART: &str = "elsewhere ";

/// How a merge at another head stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Standing {
    /// The two heads could not be compared: `land` compares them again.
    Uncompared,
    /// It is another change: the operator is asked once.
    Differs,
    /// The operator's answer to this question settled it.
    Settled(String),
}

/// One PR's merge at another head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Elsewhere {
    pub pr: String,
    /// The head that merged.
    pub head: String,
    /// The merge commit, or `-` while the forge names none.
    pub commit: String,
    /// The head the step agreed on.
    pub agreed: String,
    pub standing: Standing,
}

/// `<PR> merged at <head>, not at <agreed>`.
#[must_use]
pub fn merged_at(pr: &str, head: &str, agreed: &str) -> String {
    format!("{pr} merged at {head}, not at {agreed}")
}

/// [`merged_at`] for a comparison that `why` kept from being made.
#[must_use]
pub fn uncompared(pr: &str, head: &str, agreed: &str, why: &str) -> String {
    format!("{}{UNCOMPARED}{why}", merged_at(pr, head, agreed))
}

/// Why the merge of `pr` at `head` is not known to be of the change agreed on.
///
/// That was agreed on at `agreed`: [`merged_at`] or [`uncompared`]. `None` when the head is that
/// one, makes the same change, or was settled in `note`. `step` are the step's
/// PRs at their agreed heads.
pub async fn unresolved<F: RunForge + ?Sized>(
    forge: &F,
    step: &[StepPr],
    note: &str,
    (pr, agreed, head): (&str, &str, &str),
) -> Option<String> {
    if head.eq_ignore_ascii_case(agreed) || settled(note, pr, head) {
        return None;
    }
    match stack_change(forge, step, pr, agreed, head).await {
        Ok(StackResult::Differs) => Some(merged_at(pr, head, agreed)),
        Ok(_) => None,
        Err(error) => Some(uncompared(pr, head, agreed, &error.to_string())),
    }
}

impl Elsewhere {
    /// Read a landing's [`merged_at`] or [`uncompared`] why; `None` for any
    /// other. `output` is the landing's, whose `head` line has the commit.
    #[must_use]
    pub fn blocked(why: &str, output: &str) -> Option<Self> {
        let (merged, standing) = match why.split_once(UNCOMPARED) {
            Some((merged, _)) => (merged, Standing::Uncompared),
            None => (why, Standing::Differs),
        };
        let (pr, rest) = merged.split_once(" merged at ")?;
        let (head, agreed) = rest.split_once(", not at ")?;
        if [pr, head, agreed].iter().any(|word| word.contains(' ')) {
            return None;
        }
        let commit = output
            .lines()
            .find_map(|line| {
                let rest = line.strip_prefix("head ");
                rest.or_else(|| line.strip_prefix(APART))?
                    .strip_prefix(&format!("{pr} {head} "))
            })
            .unwrap_or("-");
        Some(Self {
            pr: pr.to_owned(),
            head: head.to_owned(),
            commit: commit.to_owned(),
            agreed: agreed.to_owned(),
            standing,
        })
    }

    fn entry(&self) -> String {
        let standing = match &self.standing {
            Standing::Uncompared => "uncompared".to_owned(),
            Standing::Differs => "differs".to_owned(),
            Standing::Settled(by) => format!("settled {by}"),
        };
        let Self {
            pr,
            head,
            commit,
            agreed,
            ..
        } = self;
        format!("{ENTRY}{pr} {head} {commit} not {agreed} {standing}")
    }

    fn parse(entry: &str) -> Option<Self> {
        let words: Vec<&str> = entry.strip_prefix(ENTRY)?.split(' ').collect();
        let (pr, head, commit, agreed, standing) = match words[..] {
            [pr, head, commit, "not", agreed, "uncompared"] => {
                (pr, head, commit, agreed, Standing::Uncompared)
            }
            [pr, head, commit, "not", agreed, "differs"] => {
                (pr, head, commit, agreed, Standing::Differs)
            }
            [pr, head, commit, "not", agreed, "settled", by] => {
                (pr, head, commit, agreed, Standing::Settled(by.to_owned()))
            }
            _ => return None,
        };
        Some(Self {
            pr: pr.to_owned(),
            head: head.to_owned(),
            commit: commit.to_owned(),
            agreed: agreed.to_owned(),
            standing,
        })
    }

    /// `note` with this in place of what it said of the PR. A merge already
    /// settled stays settled, and one shown to be another change stays that,
    /// its question asked, when a later comparison of the same heads fails.
    #[must_use]
    pub fn noted(&self, note: &str) -> String {
        if settled(note, &self.pr, &self.head) {
            return note.to_owned();
        }
        let mut entry = self.clone();
        if self.standing == Standing::Uncompared
            && let Some(known) = all(note).find(|known| {
                known.standing == Standing::Differs
                    && (&known.pr, &known.head, &known.agreed)
                        == (&self.pr, &self.head, &self.agreed)
            })
        {
            entry.standing = Standing::Differs;
            if known.commit != "-" {
                entry.commit = known.commit;
            }
        }
        let kept: Vec<&str> = note
            .split("; ")
            .filter(|part| Self::parse(part).is_none_or(|entry| entry.pr != self.pr))
            .collect();
        with_note(&kept.join("; "), &entry.entry())
    }

    /// The question that asks the operator, once, what becomes of the merge.
    /// It leaves out the merge commit, which the forge may name only later: in
    /// other words it would be another question.
    #[must_use]
    pub fn question(&self) -> String {
        format!(
            "{}: another change than the reviewed one was merged outside the landing. What becomes of it, and what corrective work does it need? The steps that wait for this one start once this is answered; add corrective work as a step they wait for first.",
            merged_at(&self.pr, &self.head, &self.agreed)
        )
    }

    /// Whether `question` is [`Self::question`]'s of this merge, however the
    /// rest of it is shown.
    #[must_use]
    pub fn asked_by(&self, question: &str) -> bool {
        question.starts_with(&format!(
            "{}: ",
            merged_at(&self.pr, &self.head, &self.agreed)
        ))
    }
}

/// The merges at another head `note` keeps.
pub fn all(note: &str) -> impl Iterator<Item = Elsewhere> {
    note.split("; ").filter_map(Elsewhere::parse)
}

/// The first one neither shown to be the reviewed change nor settled: while
/// there is one the step frees nothing.
#[must_use]
pub fn open(note: &str) -> Option<Elsewhere> {
    all(note).find(|entry| !matches!(entry.standing, Standing::Settled(_)))
}

/// Whether the operator settled `pr`'s merge at `head`.
#[must_use]
pub fn settled(note: &str, pr: &str, head: &str) -> bool {
    all(note).any(|entry| {
        matches!(entry.standing, Standing::Settled(_)) && entry.pr == pr && entry.head == head
    })
}

/// `text` in place of `note`, whose merges at another head stay as they were:
/// only a landing or the operator's answer changes them.
#[must_use]
pub fn rewritten(note: &str, text: &str) -> String {
    let own: Vec<&str> = text
        .split("; ")
        .filter(|part| Elsewhere::parse(part).is_none())
        .collect();
    all(note).fold(own.join("; "), |text, merge| merge.noted(&text))
}

/// `note` once the step landed: without the merges a later comparison showed
/// to be the reviewed change. A settled one stays, as the step's history.
#[must_use]
pub fn landed(note: &str) -> String {
    let kept = |part: &&str| {
        Elsewhere::parse(part).is_none_or(|entry| matches!(entry.standing, Standing::Settled(_)))
    };
    note.split("; ").filter(kept).collect::<Vec<_>>().join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PR: &str = "acme/app#3";

    #[test]
    fn a_blocked_line_is_noted_settled_and_kept() {
        let output = "head acme/app#3 jjj ccc\nblocked acme/app#3 merged at jjj, not at hhh";
        let why = uncompared(PR, "jjj", "hhh", "a 502; try again");
        let unread = Elsewhere::blocked(&why, output).expect("uncompared");
        assert_eq!(
            (unread.commit.as_str(), &unread.standing),
            ("ccc", &Standing::Uncompared)
        );
        let note = unread.noted("left: x");
        assert_eq!(
            note,
            "left: x; merged elsewhere acme/app#3 jjj ccc not hhh uncompared"
        );
        assert_eq!(open(&note), Some(unread));
        assert_eq!(landed(&note), "left: x");
        let differs = Elsewhere::blocked(&merged_at(PR, "jjj", "hhh"), output).expect("differs");
        let note = differs.noted(&note);
        assert_eq!(open(&note), Some(differs.clone()));
        assert!(differs.asked_by(&differs.question()));
        let done = Elsewhere {
            standing: Standing::Settled("q3".to_owned()),
            ..differs.clone()
        };
        let note = done.noted(&note);
        assert!(open(&note).is_none() && settled(&note, PR, "jjj"));
        assert!(!settled(&note, PR, "kkk"));
        // A comparison that fails later takes back nothing, and tells only a
        // commit not known yet.
        let late = Elsewhere {
            commit: "-".to_owned(),
            ..differs.clone()
        };
        let apart = Elsewhere::blocked(&why, "elsewhere acme/app#3 jjj ccc").expect("uncompared");
        for known in [&late, &differs] {
            assert_eq!(open(&apart.noted(&known.noted(""))), Some(differs.clone()));
        }
        let moved = Elsewhere {
            head: "kkk".to_owned(),
            ..apart
        };
        assert_eq!(open(&moved.noted(&differs.noted(""))), Some(moved));
        assert_eq!((differs.noted(&note), landed(&note)), (note.clone(), note));
    }

    #[test]
    fn another_blocked_line_is_none() {
        for why in ["merge outcome unknown acme/app#3", "acme/app#3 is closed"] {
            assert_eq!(Elsewhere::blocked(why, ""), None);
        }
    }
}
