//! The shared epic description: how `/epic` and `/implement-epic` keep their
//! blocks in one body without breaking each other's.
//!
//! An epic description holds the plan author's prose plus two kinds of
//! machine-owned blocks:
//!
//! * `/epic` owns one proposal block, bounded by
//!   `<!-- larch:epic-proposal:start -->` and `<!-- larch:epic-proposal:end -->`
//!   lines. On GitLab it holds the durable proposal record as one JSON line.
//! * `/implement-epic` owns its `implement-epic:<name>` blocks, each bounded by
//!   `<!-- implement-epic:<name>:begin -->` and
//!   `<!-- implement-epic:<name>:end -->` lines (#9096).
//!
//! The contract both writers keep: a writer changes only its own blocks, never
//! moves, edits, adds, or removes the other owner's blocks, and never puts one
//! owner's block inside the other's. Markers inside balanced code fences are
//! examples and bound nothing, as for every larch named block.
//! [`check_shared_description_write`] proves a write keeps the contract, and a
//! writer that cannot prove it refuses the write.

use super::body::{
    NamedBlockSpan, classify_named_block, compose_named_block, parse_named_block,
    replace_named_block,
};
use crate::{
    gitlab::escape_quick_actions,
    text::{balanced_fence_line_indices, split_lines_keep_ends},
};
use std::collections::BTreeSet;

/// The named-block marker of the `/epic` proposal block.
pub const EPIC_PROPOSAL_BLOCK_MARKER: &str = "epic-proposal";
/// The marker prefix every `/implement-epic` block boundary carries.
pub const IMPLEMENT_EPIC_MARKER_PREFIX: &str = "implement-epic:";

/// A description is not two well-formed sets of blocks: a marker is unpaired,
/// repeated, or nested inside a block of the same owner.
pub const MALFORMED_EPIC_DESCRIPTION: &str = "malformed-epic-description";
/// A write changed, added, moved, or removed a block another owner writes.
pub const FOREIGN_BLOCK_CHANGED: &str = "foreign-block-changed";
/// A write would leave one owner's block inside the other owner's block.
pub const NESTED_DESCRIPTION_BLOCKS: &str = "nested-description-blocks";

/// Which owner is writing the description.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DescriptionWriter {
    /// `/epic`, which writes only the proposal block.
    Epic,
    /// `/implement-epic`, which writes only its `implement-epic:*` blocks.
    ImplementEpic,
}

/// One block and the inclusive line span it occupies.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Block {
    start: usize,
    end: usize,
    text: String,
}

/// Both owners' blocks in one description.
struct Blocks {
    proposal: Option<Block>,
    implement_epic: Vec<Block>,
}

impl Blocks {
    fn read(description: &str) -> Result<Self, &'static str> {
        let lines = split_lines_keep_ends(description);
        let proposal = classify_named_block(description, EPIC_PROPOSAL_BLOCK_MARKER)
            .map_err(|_| MALFORMED_EPIC_DESCRIPTION)?
            .map(|span: NamedBlockSpan| block(&lines, span.start(), span.end()));
        Ok(Self {
            proposal,
            implement_epic: implement_epic_blocks(&lines)?,
        })
    }
}

/// A block's text runs from its opening marker to its closing one. The closing
/// line's terminator is not part of it, so a block at the end of a body whose
/// trailing newline a writer trimmed is still the same block.
fn block(lines: &[&str], start: usize, end: usize) -> Block {
    Block {
        start,
        end,
        text: lines[start..=end]
            .concat()
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
    }
}

/// Whether a line opens or closes an `/implement-epic` block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Boundary {
    Begin,
    End,
}

/// Read one `<!-- implement-epic:<name>:begin|end -->` boundary line.
///
/// Blanks around the marker text are allowed, as for larch named blocks; a
/// name is lowercase ASCII letters, digits, and hyphens.
fn boundary(line: &str) -> Option<(&str, Boundary)> {
    let text = line
        .trim_end_matches(['\r', '\n'])
        .trim_matches([' ', '\t']);
    let inner = text
        .strip_prefix("<!--")?
        .strip_suffix("-->")?
        .trim_matches([' ', '\t']);
    let rest = inner.strip_prefix(IMPLEMENT_EPIC_MARKER_PREFIX)?;
    let (name, kind) = rest.rsplit_once(':')?;
    let named = name.bytes().next().is_some_and(|byte| byte != b'-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !named {
        return None;
    }
    match kind {
        "begin" => Some((name, Boundary::Begin)),
        "end" => Some((name, Boundary::End)),
        _ => None,
    }
}

/// Read every `/implement-epic` block, refusing an unpaired, repeated, or
/// nested one.
fn implement_epic_blocks(lines: &[&str]) -> Result<Vec<Block>, &'static str> {
    let fenced = balanced_fence_line_indices(lines);
    let mut blocks = Vec::new();
    let mut names = BTreeSet::new();
    let mut open: Option<(&str, usize)> = None;
    for (index, line) in lines.iter().enumerate() {
        if fenced.contains(&index) {
            continue;
        }
        match (boundary(line), open) {
            (None, _) => {}
            (Some((name, Boundary::Begin)), None) if names.insert(name) => {
                open = Some((name, index));
            }
            (Some((name, Boundary::End)), Some((opened, start))) if name == opened => {
                blocks.push(block(lines, start, index));
                open = None;
            }
            _ => return Err(MALFORMED_EPIC_DESCRIPTION),
        }
    }
    if open.is_some() {
        return Err(MALFORMED_EPIC_DESCRIPTION);
    }
    Ok(blocks)
}

/// Prove that `writer` turning `before` into `after` keeps the shared contract.
///
/// Both descriptions must be well formed. The other owner's blocks must come
/// through byte for byte, in the same order, with none added or removed, and
/// no block of one owner may sit inside a block of the other.
///
/// # Errors
/// Returns [`MALFORMED_EPIC_DESCRIPTION`], [`FOREIGN_BLOCK_CHANGED`], or
/// [`NESTED_DESCRIPTION_BLOCKS`].
pub fn check_shared_description_write(
    before: &str,
    after: &str,
    writer: DescriptionWriter,
) -> Result<(), &'static str> {
    let before = Blocks::read(before)?;
    let after = Blocks::read(after)?;
    let foreign_kept = match writer {
        DescriptionWriter::Epic => texts(&before.implement_epic) == texts(&after.implement_epic),
        DescriptionWriter::ImplementEpic => {
            before.proposal.as_ref().map(|block| &block.text)
                == after.proposal.as_ref().map(|block| &block.text)
        }
    };
    if !foreign_kept {
        return Err(FOREIGN_BLOCK_CHANGED);
    }
    if let Some(proposal) = &after.proposal
        && after
            .implement_epic
            .iter()
            .any(|block| block.start <= proposal.end && proposal.start <= block.end)
    {
        return Err(NESTED_DESCRIPTION_BLOCKS);
    }
    Ok(())
}

fn texts(blocks: &[Block]) -> Vec<&str> {
    blocks.iter().map(|block| block.text.as_str()).collect()
}

/// Report whether `text` has a line outside balanced code fences that bounds
/// an `/implement-epic` block.
#[must_use]
pub fn has_implement_epic_marker(text: &str) -> bool {
    let lines = split_lines_keep_ends(text);
    let fenced = balanced_fence_line_indices(&lines);
    lines
        .iter()
        .enumerate()
        .any(|(index, line)| !fenced.contains(&index) && boundary(line).is_some())
}

/// Compose the description a new GitLab group epic is created with.
///
/// The source's context comes first, with quick-action lines escaped, then an
/// empty proposal block that `/epic` fills once the epic has its reference.
///
/// # Errors
/// Returns [`MALFORMED_EPIC_DESCRIPTION`] when the context carries proposal or
/// `/implement-epic` markers that would break the composed blocks.
pub fn compose_gitlab_epic_description(context: &str) -> Result<String, &'static str> {
    let context = escape_quick_actions(context.trim_end());
    let block = compose_named_block(EPIC_PROPOSAL_BLOCK_MARKER, "");
    let description = if context.trim().is_empty() {
        block
    } else {
        format!("{context}\n\n{block}")
    };
    let blocks = Blocks::read(&description)?;
    if blocks.proposal.is_none() || !blocks.implement_epic.is_empty() {
        return Err(MALFORMED_EPIC_DESCRIPTION);
    }
    Ok(description)
}

/// Return `description` with its proposal block holding `record`, keeping the
/// shared contract with every `/implement-epic` block.
///
/// # Errors
/// As [`check_shared_description_write`].
pub fn with_epic_proposal_block(description: &str, record: &str) -> Result<String, &'static str> {
    let updated = replace_named_block(description, EPIC_PROPOSAL_BLOCK_MARKER, record)
        .map_err(|_| MALFORMED_EPIC_DESCRIPTION)?;
    check_shared_description_write(description, &updated, DescriptionWriter::Epic)?;
    Ok(updated)
}

/// Return the inner text of the description's proposal block, if it has one.
///
/// # Errors
/// Returns [`MALFORMED_EPIC_DESCRIPTION`] for a malformed description.
pub fn epic_proposal_block(description: &str) -> Result<Option<String>, &'static str> {
    Blocks::read(description)?;
    parse_named_block(description, EPIC_PROPOSAL_BLOCK_MARKER)
        .map_err(|_| MALFORMED_EPIC_DESCRIPTION)
}

/// One block a larch writer owns in a description: its name and its
/// inclusive line span, in [`split_lines_keep_ends`] lines.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DescriptionBlock {
    /// [`EPIC_PROPOSAL_BLOCK_MARKER`] for `/epic`'s record, else the
    /// `/implement-epic` block's name (`plan`, `state`, ...).
    pub name: String,
    pub start: usize,
    pub end: usize,
}

/// Every block both owners write in `description`, in body order.
///
/// # Errors
/// Returns [`MALFORMED_EPIC_DESCRIPTION`] for a malformed description.
pub fn description_blocks(description: &str) -> Result<Vec<DescriptionBlock>, &'static str> {
    let lines = split_lines_keep_ends(description);
    let blocks = Blocks::read(description)?;
    let mut found: Vec<DescriptionBlock> = blocks
        .implement_epic
        .iter()
        .map(|block| DescriptionBlock {
            name: boundary(lines[block.start])
                .map_or_else(String::new, |(name, _)| name.to_owned()),
            start: block.start,
            end: block.end,
        })
        .collect();
    found.extend(blocks.proposal.map(|block| DescriptionBlock {
        name: EPIC_PROPOSAL_BLOCK_MARKER.to_owned(),
        start: block.start,
        end: block.end,
    }));
    found.sort_by_key(|block| block.start);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str =
        "<!-- implement-epic:plan:begin -->\n| Step | Status |\n<!-- implement-epic:plan:end -->\n";
    const STATE: &str =
        "<!-- implement-epic:state:begin -->\nstate\n<!-- implement-epic:state:end -->\n";

    fn proposal(record: &str) -> String {
        compose_named_block(EPIC_PROPOSAL_BLOCK_MARKER, record)
    }

    #[test]
    fn an_epic_write_keeps_every_implement_epic_block() {
        let before = format!("Goal.\n\n{}\n{PLAN}\n{STATE}", proposal("{\"old\":1}"));
        let after = with_epic_proposal_block(&before, "{\"new\":2}\n").expect("write");
        assert!(after.contains("{\"new\":2}"));
        assert!(after.contains(PLAN) && after.ends_with(STATE.trim_end()));
        assert_eq!(
            check_shared_description_write(&before, &after, DescriptionWriter::Epic),
            Ok(())
        );
        assert_eq!(
            epic_proposal_block(&after),
            Ok(Some("{\"new\":2}\n".to_owned()))
        );
    }

    #[test]
    fn an_epic_write_that_touches_an_implement_epic_block_is_refused() {
        let before = format!("{}\n{PLAN}", proposal("{}"));
        for after in [
            format!("{}\n{}", proposal("{}"), PLAN.replace("Status", "State")),
            proposal("{}"),
            format!("{}\n{PLAN}\n{STATE}", proposal("{}")),
            format!("{PLAN}\n{}", proposal("{}")).replace(PLAN, ""),
        ] {
            assert_eq!(
                check_shared_description_write(&before, &after, DescriptionWriter::Epic),
                Err(FOREIGN_BLOCK_CHANGED),
                "{after}"
            );
        }
        let reordered_before = format!("{PLAN}{STATE}");
        let reordered_after = format!("{STATE}{PLAN}");
        assert_eq!(
            check_shared_description_write(
                &reordered_before,
                &reordered_after,
                DescriptionWriter::Epic
            ),
            Err(FOREIGN_BLOCK_CHANGED)
        );
    }

    #[test]
    fn an_implement_epic_write_keeps_the_proposal_block() {
        let before = format!("{}\n{PLAN}", proposal("{}"));
        let after = format!("{}\n{}", proposal("{}"), PLAN.replace("Status", "State"));
        assert_eq!(
            check_shared_description_write(&before, &after, DescriptionWriter::ImplementEpic),
            Ok(())
        );
        let changed = format!("{}\n{PLAN}", proposal("{\"x\":1}"));
        assert_eq!(
            check_shared_description_write(&before, &changed, DescriptionWriter::ImplementEpic),
            Err(FOREIGN_BLOCK_CHANGED)
        );
    }

    #[test]
    fn nested_and_malformed_blocks_are_refused() {
        let nested = format!(
            "<!-- implement-epic:plan:begin -->\n{}<!-- implement-epic:plan:end -->\n",
            proposal("{}")
        );
        assert_eq!(
            check_shared_description_write(&nested, &nested, DescriptionWriter::Epic),
            Err(NESTED_DESCRIPTION_BLOCKS)
        );
        for malformed in [
            "<!-- implement-epic:plan:begin -->\n",
            "<!-- implement-epic:plan:end -->\n",
            "<!-- implement-epic:a:begin -->\n<!-- implement-epic:b:begin -->\n<!-- implement-epic:b:end -->\n<!-- implement-epic:a:end -->\n",
            "<!-- implement-epic:a:begin -->\n<!-- implement-epic:b:end -->\n",
            &format!("{PLAN}{PLAN}"),
            "<!-- larch:epic-proposal:start -->\n",
        ] {
            assert_eq!(
                check_shared_description_write(malformed, malformed, DescriptionWriter::Epic),
                Err(MALFORMED_EPIC_DESCRIPTION),
                "{malformed}"
            );
            assert_eq!(
                epic_proposal_block(malformed),
                Err(MALFORMED_EPIC_DESCRIPTION)
            );
        }
        assert_eq!(
            with_epic_proposal_block(&nested, "{}"),
            Err(NESTED_DESCRIPTION_BLOCKS)
        );
    }

    #[test]
    fn fenced_markers_and_other_comments_bound_nothing() {
        let fenced = format!("```\n{PLAN}```\n{}", proposal("{}"));
        assert_eq!(
            check_shared_description_write(&fenced, &fenced, DescriptionWriter::Epic),
            Ok(())
        );
        for text in [
            "<!-- implement-epic:plan:5 -->",
            "<!-- implement-epic:Plan:begin -->",
            "<!-- implement-epic:-x:begin -->",
            "<!-- implement-epic::begin -->",
            "<!-- larch:plan:start -->",
            "implement-epic:plan:begin",
        ] {
            assert!(!has_implement_epic_marker(text), "{text}");
        }
        assert!(has_implement_epic_marker(
            "x\n  <!--implement-epic:plan:end-->  \r\n"
        ));
        assert!(!has_implement_epic_marker(
            "```\n<!-- implement-epic:plan:begin -->\n```\n"
        ));
    }

    #[test]
    fn a_new_gitlab_epic_description_escapes_quick_actions_and_ends_with_an_empty_block() {
        let description = compose_gitlab_epic_description("Goal\n/close\n\n").expect("compose");
        assert_eq!(
            description,
            "Goal\n\\/close\n\n<!-- larch:epic-proposal:start -->\n<!-- larch:epic-proposal:end -->\n"
        );
        assert_eq!(epic_proposal_block(&description), Ok(Some(String::new())));
        assert_eq!(compose_gitlab_epic_description(" \n"), Ok(proposal("")));
        for context in [PLAN, "<!-- larch:epic-proposal:start -->\n"] {
            assert_eq!(
                compose_gitlab_epic_description(context),
                Err(MALFORMED_EPIC_DESCRIPTION),
                "{context}"
            );
        }
        let appended = with_epic_proposal_block("Goal", "{}").expect("append");
        assert_eq!(appended, format!("Goal\n\n{}", proposal("{}")));
        assert_eq!(epic_proposal_block("Goal"), Ok(None));
    }
}
