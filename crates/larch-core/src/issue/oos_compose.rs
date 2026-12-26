//! Which accepted records each composed OOS issue stands for.
//!
//! A batch is composed by an optional vendor combination and then by the
//! per-run cap. Both fold records together, so every composed block carries one
//! [`FilingSlot`] that names its sources. Nobody infers membership from counts,
//! positions or phrases.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use super::oos_batch::{
    CapRecord, IssueCapError, apply_issue_cap, cap_groups, preserved_records,
    validate_issue_cap_input,
};
use super::oos_filing::{AcceptedBlock, render_blocks};
use super::oos_priority::is_high_risk_oos_block;
use super::oos_record::{BlockBoundary, OosItemKind, parse_oos_blocks};
use crate::text::balanced_fence_line_indices;

static SOURCE_TAGS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^- \*\*Source tags\*\*:[ \t]*(.*)$").expect("source tags expression")
});

/// The accepted records one composed block stands for.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FilingSlot {
    /// Every source stable id, primary first.
    pub source_ids: Vec<String>,
    /// Whether the issue needs the high-risk OOS label.
    pub priority: bool,
}

/// One composed batch: its text, and one slot for each block of it, in order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Composition {
    /// The batch markdown.
    pub text: String,
    /// What each block stands for.
    pub slots: Vec<FilingSlot>,
}

impl Composition {
    /// Compose the batch with one block for each record.
    #[must_use]
    pub fn original(blocks: &[AcceptedBlock]) -> Self {
        Self {
            text: render_blocks(blocks),
            slots: blocks.iter().map(|block| slot(&[block], "")).collect(),
        }
    }

    /// Read a vendor's combination of `blocks`, or say why it can't be used.
    ///
    /// The tags of the answer must name every record exactly once. They can't
    /// prove that the combined prose kept what a record says, so a block that
    /// stands for one record is that record, and a block that stands for more
    /// carries each of them verbatim below the vendor's summary.
    ///
    /// # Errors
    ///
    /// Returns the first defect that makes the answer unusable.
    pub fn combined(answer: &str, blocks: &[AcceptedBlock]) -> Result<Self, String> {
        let _items = validate_issue_cap_input(answer).map_err(|error| error.message())?;
        let mut seen = BTreeSet::new();
        let mut composed = Vec::new();
        let mut slots = Vec::new();
        for record in parse_oos_blocks(answer, BlockBoundary::ItemHeading) {
            if record.kind != OosItemKind::Oos {
                return Err("a block is not an OOS record".to_owned());
            }
            let (summary, positions) = take_tags(&record.block, blocks.len())?;
            if positions.iter().any(|position| !seen.insert(*position)) {
                return Err("a source tag is named twice".to_owned());
            }
            let members: Vec<&AcceptedBlock> = positions
                .iter()
                .map(|position| &blocks[*position])
                .collect();
            slots.push(slot(&members, &summary));
            composed.push(match members.as_slice() {
                [only] => (*only).clone(),
                _several => AcceptedBlock {
                    body: combined_block(&record.title, &summary, &members),
                    ..AcceptedBlock::default()
                },
            });
        }
        if seen.len() != blocks.len() {
            return Err("a source tag is missing".to_owned());
        }
        Ok(Self {
            text: render_blocks(&composed),
            slots,
        })
    }

    /// Fold the batch to at most `cap` blocks, folding its slots the same way.
    ///
    /// # Errors
    ///
    /// Returns [`IssueCapError`] when the text is not a valid OOS batch.
    pub fn capped(self, cap: usize) -> Result<Self, IssueCapError> {
        let Some(text) = apply_issue_cap(&self.text, cap)? else {
            return Ok(self);
        };
        let slots = cap_groups(self.slots.len(), cap)
            .into_iter()
            .map(|group| FilingSlot {
                priority: self.slots[group.clone()].iter().any(|slot| slot.priority),
                source_ids: self.slots[group]
                    .iter()
                    .flat_map(|slot| slot.source_ids.clone())
                    .collect(),
            })
            .collect();
        Ok(Self { text, slots })
    }
}

/// Build the slot of one block from its members and the vendor's own text.
fn slot(members: &[&AcceptedBlock], summary: &str) -> FilingSlot {
    FilingSlot {
        source_ids: members
            .iter()
            .flat_map(|block| block.source_stable_ids())
            .collect(),
        priority: is_high_risk_oos_block(summary)
            || members
                .iter()
                .any(|block| block.priority || is_high_risk_oos_block(&block.body)),
    }
}

/// Render the batch the vendor combines, one numbered source tag on each block.
#[must_use]
pub fn render_tagged_blocks(blocks: &[AcceptedBlock]) -> String {
    let tagged: Vec<AcceptedBlock> = blocks
        .iter()
        .zip(1..)
        .map(|(block, number)| {
            let (heading, rest) = block.body.split_once('\n').unwrap_or((&block.body, ""));
            AcceptedBlock {
                body: format!("{heading}\n- **Source tags**: SRC_{number}\n{rest}"),
                ..AcceptedBlock::default()
            }
        })
        .collect();
    render_blocks(&tagged)
}

/// Take the one source-tag line out of `block` and read its positions.
fn take_tags(block: &str, total: usize) -> Result<(String, Vec<usize>), String> {
    let lines: Vec<&str> = block.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    let mut tags = None;
    let mut kept = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        match SOURCE_TAGS_RE.captures(line) {
            Some(captures) if !fenced.contains(&index) => {
                if tags.replace(captures[1].to_owned()).is_some() {
                    return Err("a block has two source-tag lines".to_owned());
                }
            }
            _other => kept.push(*line),
        }
    }
    let tags = tags.ok_or("a block has no source-tag line")?;
    let positions = tags
        .split([',', ' ', '\t'])
        .filter(|tag| !tag.is_empty())
        .map(|tag| {
            tag.strip_prefix("SRC_")
                .and_then(crate::unsigned_integer)
                .and_then(|number| usize::try_from(number).ok())
                .filter(|number| (1..=total).contains(number))
                .map(|number| number - 1)
                .ok_or_else(|| format!("unknown source tag: {tag}"))
        })
        .collect::<Result<Vec<usize>, String>>()?;
    if positions.is_empty() {
        return Err("a block names no source tag".to_owned());
    }
    Ok((kept.join("\n"), positions))
}

/// Render one block that carries every member verbatim below its summary.
fn combined_block(title: &str, summary: &str, members: &[&AcceptedBlock]) -> String {
    let count = members.len();
    let records: Vec<CapRecord> = std::iter::once(CapRecord {
        title: "Summary".to_owned(),
        body: summary.to_owned(),
    })
    .chain(members.iter().map(|block| CapRecord {
        title: block.title.clone(),
        body: block.body.clone(),
    }))
    .collect();
    let mut lines = vec![
        format!("### OOS_1: {title}"),
        format!(
            "- **Description**: This issue combines {count} observations. A summary comes first, then each observation's full record:"
        ),
    ];
    lines.extend(preserved_records(&records));
    lines.push("- **Reviewer**: Combined".to_owned());
    lines.push(format!("- **Vote tally**: N/A — {count} combined entries"));
    lines.push("- **Phase**: implement".to_owned());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{Composition, render_tagged_blocks};
    use crate::AcceptedBlock;

    fn blocks() -> Vec<AcceptedBlock> {
        ["alpha", "beta", "gamma"]
            .iter()
            .zip(1..)
            .map(|(word, number)| AcceptedBlock {
                title: format!("Finding {word}"),
                body: format!("### OOS_{number}: Finding {word}\n- **Description**: {word} detail"),
                stable_id: format!("s:OOS_{number}"),
                priority: number == 3,
                ..AcceptedBlock::default()
            })
            .collect()
    }

    fn ids(composition: &Composition) -> Vec<Vec<String>> {
        composition
            .slots
            .iter()
            .map(|slot| slot.source_ids.clone())
            .collect()
    }

    #[test]
    fn a_regrouped_answer_credits_the_records_it_names() {
        let tagged = render_tagged_blocks(&blocks());
        assert!(tagged.contains("### OOS_3: Finding gamma\n- **Source tags**: SRC_3\n"));
        let answer = "### OOS_1: A and C\n- **Source tags**: SRC_1, SRC_3\n- **Description**: both\n\n\
                      ### OOS_2: B\n- **Source tags**: SRC_2\n- **Description**: reworded\n";
        let combined = Composition::combined(answer, &blocks()).expect("usable answer");
        assert_eq!(
            ids(&combined),
            [vec!["s:OOS_1", "s:OOS_3"], vec!["s:OOS_2"]]
        );
        assert!(combined.slots[0].priority && !combined.slots[1].priority);
        for kept in ["both", "alpha detail", "beta detail", "gamma detail"] {
            assert!(combined.text.contains(kept), "{kept}");
        }
        assert!(!combined.text.contains("reworded") && !combined.text.contains("SRC_"));
        let capped = combined.capped(1).expect("valid batch");
        assert_eq!(ids(&capped), [["s:OOS_1", "s:OOS_3", "s:OOS_2"]]);
        assert!(capped.slots[0].priority && capped.text.contains("gamma detail"));
    }

    #[test]
    fn an_answer_that_does_not_name_every_record_once_is_refused() {
        let line = "- **Description**: d\n";
        for tags in [
            "- **Source tags**: SRC_1, SRC_2\n",
            "- **Source tags**: SRC_1, SRC_2, SRC_3, SRC_3\n",
            "- **Source tags**: SRC_1, SRC_2, SRC_4\n",
            "- **Source tags**: SRC_1\n- **Source tags**: SRC_2, SRC_3\n",
            "- **Source tags**:\n",
            "",
        ] {
            let answer = format!("### OOS_1: All\n{tags}{line}");
            assert!(Composition::combined(&answer, &blocks()).is_err(), "{tags}");
        }
        assert!(Composition::combined("", &blocks()).is_err());
    }

    #[test]
    fn the_cap_folds_the_slots_of_the_records_it_folds() {
        let original = Composition::original(&blocks());
        assert_eq!(original.clone().capped(3).expect("fits"), original);
        let capped = original.capped(2).expect("valid batch");
        assert_eq!(ids(&capped), [vec!["s:OOS_1"], vec!["s:OOS_2", "s:OOS_3"]]);
        assert_eq!(
            capped
                .slots
                .iter()
                .map(|slot| slot.priority)
                .collect::<Vec<_>>(),
            [false, true]
        );
    }
}
