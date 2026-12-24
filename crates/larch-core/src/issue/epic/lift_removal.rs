//! Takes the approvals-lift section out of leaves an earlier `/epic` recorded
//! and has not filed (#9709).
//!
//! `/epic` once ended leaf bodies with a section that let a later merge skip a
//! required approval. It no longer files one. A record saved before that
//! change can still hold such a leaf, so a resume composes the body without
//! the section and asks for a new approval of the result.

use super::{
    EpicRefusal, LeafState, ProposalRecord, leaf_identity, text_sha256, validate_dependency_graph,
};
use crate::implement_epic::lift::{carries_lift_section, without_lift_section};

/// An unfiled leaf carries an approvals-lift section, which filing never adds.
pub const LIFT_SECTION_NEEDS_APPROVAL: EpicRefusal = EpicRefusal("lift-section-needs-approval");
/// The section is not the exact text an earlier filing put after the body, or
/// the leaves without their sections are no longer distinct.
pub const LIFT_SECTION_NOT_REMOVABLE: EpicRefusal = EpicRefusal("lift-section-not-removable");

/// A record whose unfiled leaves carry no lift section any more.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiftRemoval {
    pub record: ProposalRecord,
    /// Each changed leaf as `<title> (<old identity> -> <new identity>)`.
    pub changed: Vec<String>,
}

/// Why the sections cannot be taken out, with the leaves it is about.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiftRemovalRefusal {
    pub refusal: EpicRefusal,
    /// Names each leaf by its title and its original identity.
    pub detail: String,
}

/// Whether a leaf still to be filed carries a lift section.
#[must_use]
pub fn unfiled_lift(record: &ProposalRecord) -> bool {
    record
        .leaves
        .iter()
        .any(|leaf| leaf.state != LeafState::Resolved && carries_lift_section(&leaf.body))
}

/// `record` with the section out of each unfiled leaf, or `None` when no
/// unfiled leaf carries one. Filed leaves keep their bodies.
///
/// # Errors
/// [`LIFT_SECTION_NOT_REMOVABLE`] when a section was edited or moved, or when
/// two leaves differ only in their sections, so one identity would name both.
pub fn remove_unfiled_lifts(
    original: &ProposalRecord,
) -> Result<Option<LiftRemoval>, LiftRemovalRefusal> {
    if !unfiled_lift(original) {
        return Ok(None);
    }
    let refuse = |detail: String| LiftRemovalRefusal {
        refusal: LIFT_SECTION_NOT_REMOVABLE,
        detail,
    };
    let mut record = original.clone();
    let mut changed = Vec::new();
    for leaf in &mut record.leaves {
        if leaf.state == LeafState::Resolved || !carries_lift_section(&leaf.body) {
            continue;
        }
        let body = without_lift_section(&leaf.body)
            .ok_or_else(|| {
                refuse(format!(
                    "the approvals-lift section of {} ({}) was edited",
                    leaf.title, leaf.identity
                ))
            })?
            .to_owned();
        let identity = leaf_identity(&leaf.title, &body);
        for edge in &mut record.dependency_edges {
            for end in [&mut edge.blocker, &mut edge.blocked] {
                if *end == leaf.identity {
                    end.clone_from(&identity);
                }
            }
        }
        changed.push(format!("{} ({} -> {identity})", leaf.title, leaf.identity));
        leaf.identity = identity;
        leaf.body = body;
    }
    for (index, leaf) in record.leaves.iter().enumerate() {
        if let Some(first) = record.leaves[..index]
            .iter()
            .position(|other| other.identity == leaf.identity)
        {
            return Err(refuse(format!(
                "two leaves {} ({} and {}) are the same without their approvals-lift sections",
                leaf.title, original.leaves[first].identity, original.leaves[index].identity
            )));
        }
    }
    validate_dependency_graph(
        &record.leaves,
        &record.dependency_edges,
        LIFT_SECTION_NOT_REMOVABLE,
    )
    .map_err(|_| refuse("the dependency edges are not a valid graph".to_owned()))?;
    Ok(Some(LiftRemoval { record, changed }))
}

/// The digest an operator's renewed approval of a pending batch names.
#[must_use]
pub fn pending_batch_digest(batch: &str) -> String {
    text_sha256(batch)
}
