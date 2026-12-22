//! The epic body's blocks: `plan`, `state` and `continuation`, each read on
//! its own, so a broken one leaves the others readable.

use crate::implement_epic::{
    audit::{Fault, bad_lines_fault},
    blocks::{
        self, DurableState, NO_SKILL_STEPS_LINE,
        parts::{self, UnfoldError},
    },
    forge::RunForge,
    limit::{self, LIMIT_NOTE},
    migrate::MIGRATED_PREFIX,
    reformat::fenced_blocks,
};
use std::collections::BTreeMap;

/// What the `state` block gave.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum State {
    /// The body has no `state` block.
    #[default]
    None,
    /// It has one that can't be read: a fault says why.
    Unreadable,
    Read(Box<DurableState>),
}

/// The epic body, read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Body {
    pub state: State,
    /// The readable `state` and `plan` blocks' text, overflow parts put back.
    pub texts: BTreeMap<&'static str, String>,
    /// The comment ids of each readable block's overflow parts.
    pub parts: BTreeMap<&'static str, Vec<String>>,
    pub faults: Vec<Fault>,
}

/// Read the body's blocks, fetching each overflow part they list.
///
/// # Errors
/// Only when the forge fails: a broken block is a fault of its own.
pub async fn read_body(forge: &dyn RunForge, epic: &str, body: &str) -> Result<Body, String> {
    let mut read = Body::default();
    for name in blocks::BODY_BLOCKS {
        let outcome = if let Err(why) = blocks::check_pair(body, name) {
            Err(UnfoldError::Broken(why))
        } else if let Some(content) = blocks::read_block(body, name) {
            read_content(forge, epic, name, content, &mut read).await
        } else {
            Ok(())
        };
        let why = match outcome {
            Ok(()) => continue,
            Err(UnfoldError::Forge(why)) => return Err(why),
            Err(UnfoldError::Broken(why)) => why,
        };
        read.faults.push(Fault::new(
            "-",
            name,
            format!("the {name} block is unreadable: {why}"),
            true,
        ));
        if name == "state" {
            read.state = State::Unreadable;
        }
    }
    Ok(read)
}

async fn read_content(
    forge: &dyn RunForge,
    epic: &str,
    name: &'static str,
    content: String,
    read: &mut Body,
) -> Result<(), UnfoldError> {
    // The continuation folds no part, and no table comes from it.
    if name == "continuation" {
        return Ok(());
    }
    let listed = parts::parse_list(name, &content).map_err(UnfoldError::Broken)?;
    let text = parts::unfold_block(forge, epic, name, &content)
        .await?
        .unwrap_or(content);
    if name == "state" {
        let (state, bad) = parse_state(&text).map_err(UnfoldError::Broken)?;
        read.state = State::Read(Box::new(state));
        read.faults.extend(bad_lines_fault("-", name, &bad));
    }
    read.texts.insert(name, text);
    read.parts
        .insert(name, listed.into_iter().map(|listing| listing.id).collect());
    Ok(())
}

/// Read a `state` block of either protocol by column name, and the lines
/// outside its tables that no writer produces.
fn parse_state(text: &str) -> Result<(DurableState, Vec<String>), String> {
    blocks::state_protocol(text)?;
    if fenced_blocks(text, "state.tsv").is_empty() {
        return Err("it has no `state.tsv` table".to_owned());
    }
    let state = blocks::parse_state_for(text, 2)?;
    let lines: Vec<&str> = text.lines().collect();
    let fenced = crate::text::balanced_fence_line_indices(&lines);
    let bad = lines
        .iter()
        .enumerate()
        .filter(|(index, line)| !fenced.contains(index) && !is_state_line(line.trim()))
        .map(|(_, line)| (*line).to_owned())
        .collect();
    Ok((state, bad))
}

/// Whether a `state` block's writer produces `line` outside its tables.
fn is_state_line(line: &str) -> bool {
    line.is_empty()
        || line.starts_with("```")
        || line.starts_with("Protocol:")
        || line == NO_SKILL_STEPS_LINE
        || line == LIMIT_NOTE
        || line.starts_with(MIGRATED_PREFIX)
        || (line.starts_with(limit::PREFIX) && limit::read_state_line(line).is_some())
        || (line.starts_with("Written by larch ") && line.ends_with('.'))
        || blocks::read_writer(line).is_some()
}
