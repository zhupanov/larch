//! Overflow parts (protocol 2, #9143): the epic body's size limit by forge.
//!
//! A body over it folds the `state` block's tables, then the `plan` block's
//! finished rows, into comments the body lists by id and hash; every reader
//! puts them back first.
//!
//! A part's comments are posted and read back before the body lists them,
//! and removed only after a body that no longer lists them is confirmed, so
//! the epic always reads as its last confirmed checkpoint left it. The hash
//! in the body is what makes a part trusted, whoever wrote the comment.

use super::{fence_for, read_block, write_block};
use crate::implement_epic::forge::{ForgeKind, RunForge};
use crate::implement_epic::settings::limits;
use crate::text::{balanced_fence_line_indices, hex_lower, split_lines_keep_ends};
use sha2::{Digest, Sha256};

/// The parts, in folding order; each is named after the block it came from.
pub const PART_NAMES: [&str; 2] = ["state", "plan"];

/// The longest comment id a forge can give (20 digits), used to size a
/// folded body before any part is posted.
const PLACEHOLDER_ID: &str = "99999999999999999999";

/// The sentence after a part comment's first line.
pub const PART_SENTENCE: &str = "/implement-epic keeps part of this epic's state here, to keep the description under the forge's limit, and the epic lists this comment, so keep it.";

const LIST_PREFIX: &str = "- part ";
const FINISHED_PREFIX: &str = "Finished steps: ";

/// The `plan` block's line before its part list.
#[must_use]
pub fn finished_line(count: usize) -> String {
    format!("{FINISHED_PREFIX}{count}, in the part listed below.")
}

/// The body's limit on `kind`'s forge, and its unit.
#[must_use]
pub const fn limit(kind: ForgeKind) -> (usize, &'static str) {
    match kind {
        ForgeKind::GitHub => (limits::GITHUB_BODY_LIMIT, "characters"),
        ForgeKind::GitLab => (limits::GITLAB_BODY_LIMIT, "bytes"),
    }
}

/// The size `kind`'s forge counts: characters (Unicode scalar values) on
/// GitHub, UTF-8 bytes on GitLab.
#[must_use]
pub fn size(body: &str, kind: ForgeKind) -> usize {
    match kind {
        ForgeKind::GitHub => body.chars().count(),
        ForgeKind::GitLab => body.len(),
    }
}

/// SHA-256 of a part's payload, as lowercase hex.
#[must_use]
pub fn payload_hash(payload: &str) -> String {
    hex_lower(&Sha256::digest(payload.as_bytes()))
}

/// The decimal number of a comment id: a GitHub id as it is, a GitLab
/// global id (`gid://gitlab/Note/<n>`) by its number.
#[must_use]
pub fn comment_number(id: &str) -> Option<String> {
    let tail = id
        .strip_prefix("gid://gitlab/")
        .map_or(id, |rest| rest.rsplit('/').next().unwrap_or(""));
    (!tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit())).then(|| tail.to_owned())
}

/// One line of a block's part list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    pub name: String,
    pub k: usize,
    pub n: usize,
    /// The comment's decimal id.
    pub id: String,
    pub hash: String,
}

impl Listing {
    /// `- part <name> <k>/<n> <comment id> sha256:<hash>`.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "{LIST_PREFIX}{} {}/{} {} sha256:{}",
            self.name, self.k, self.n, self.id, self.hash
        )
    }

    fn parse(line: &str) -> Option<Self> {
        let rest = line.trim_end().strip_prefix(LIST_PREFIX)?;
        let words: Vec<&str> = rest.split(' ').collect();
        let [name, numbers, id, hash] = words.as_slice() else {
            return None;
        };
        let (k, n) = numbers.split_once('/')?;
        let (k, n) = (above_zero(k)?, above_zero(n)?);
        let hash = hash.strip_prefix("sha256:")?;
        let hex = hash.len() == 64
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        let decimal = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit());
        (PART_NAMES.contains(name) && k <= n && hex && decimal).then(|| Self {
            name: (*name).to_owned(),
            k,
            n,
            id: (*id).to_owned(),
            hash: hash.to_owned(),
        })
    }
}

/// A whole number above 0, in plain digits.
#[must_use]
pub fn above_zero(text: &str) -> Option<usize> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
        .filter(|value| *value > 0)
}

fn broken(block: &str, why: &str) -> String {
    format!("the {block} block's part list is broken: {why}: the state can't be read")
}

/// The indices of a block's part-list lines, outside code fences.
fn list_indices(lines: &[&str]) -> Vec<usize> {
    let fenced = balanced_fence_line_indices(lines);
    (0..lines.len())
        .filter(|index| !fenced.contains(index) && lines[*index].starts_with(LIST_PREFIX))
        .collect()
}

/// Read a block's part list: none, or comments `1/n` to `n/n` of the part
/// named after the block, each once and in order.
///
/// # Errors
/// Refuses a line that is no part line, a part of another block, and
/// numbers that don't run 1 to `n` without a gap or name a comment twice.
pub fn parse_list(block: &str, content: &str) -> Result<Vec<Listing>, String> {
    let lines = split_lines_keep_ends(content);
    let mut listings: Vec<Listing> = Vec::new();
    for index in list_indices(&lines) {
        let line = lines[index].trim_end();
        let listing = Listing::parse(line)
            .ok_or_else(|| broken(block, &format!("`{line}` is no part line")))?;
        if listing.name != block {
            return Err(broken(
                block,
                &format!("it lists part {}, not part {block}", listing.name),
            ));
        }
        if listings
            .iter()
            .any(|seen| seen.k == listing.k && seen.n == listing.n)
        {
            return Err(broken(
                block,
                &format!(
                    "it names part {} {}/{} twice",
                    listing.name, listing.k, listing.n
                ),
            ));
        }
        listings.push(listing);
    }
    let count = listings.len();
    if listings
        .iter()
        .enumerate()
        .any(|(index, listing)| listing.k != index + 1 || listing.n != count)
    {
        return Err(broken(block, "its numbers don't run 1 to n without a gap"));
    }
    Ok(listings)
}

/// Every part the body lists, `state` first.
///
/// # Errors
/// As [`parse_list`].
pub fn listings(body: &str) -> Result<Vec<Listing>, String> {
    let mut all = Vec::new();
    for name in PART_NAMES {
        if let Some(content) = read_block(body, name) {
            all.extend(parse_list(name, &content)?);
        }
    }
    Ok(all)
}

/// Whether a block's content holds a part list.
#[must_use]
pub fn has_list(content: &str) -> bool {
    !list_indices(&split_lines_keep_ends(content)).is_empty()
}

/// A part comment's first line.
#[must_use]
pub fn part_marker(name: &str, k: usize, n: usize) -> String {
    format!("<!-- implement-epic:part:{name}:{k}/{n} -->")
}

/// A part comment's name and numbers, if `line` is a part first line.
#[must_use]
pub fn parse_part_marker(line: &str) -> Option<(String, usize, usize)> {
    let inner = line
        .trim_end()
        .strip_prefix("<!-- implement-epic:part:")?
        .strip_suffix(" -->")?;
    let (name, numbers) = inner.split_once(':')?;
    let (k, n) = numbers.split_once('/')?;
    let (k, n) = (above_zero(k)?, above_zero(n)?);
    (PART_NAMES.contains(&name) && k <= n).then(|| (name.to_owned(), k, n))
}

/// Whether a comment begins with a part first line.
#[must_use]
pub fn is_part(body: &str) -> bool {
    body.lines().next().and_then(parse_part_marker).is_some()
}

/// A part comment read back: its name, numbers, and payload (the exact text
/// between its fence lines), if it is one.
#[must_use]
pub fn read_part(body: &str) -> Option<(String, usize, usize, String)> {
    let mut lines = body.split_inclusive('\n');
    let (name, k, n) = parse_part_marker(lines.next()?)?;
    let fence = lines.by_ref().find_map(|line| {
        let length = line.bytes().take_while(|byte| *byte == b'`').count();
        (length >= 3).then(|| "`".repeat(length))
    })?;
    let mut payload = String::new();
    for line in lines {
        if line.trim_end() == fence {
            return Some((name, k, n, payload));
        }
        payload.push_str(line);
    }
    None
}

/// One comment of a part.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Part {
    pub name: String,
    pub k: usize,
    pub n: usize,
    pub payload: String,
    pub hash: String,
    /// The comment as posted.
    pub text: String,
}

impl Part {
    /// This part's line in a list, with comment `id`.
    #[must_use]
    pub fn listing(&self, id: &str) -> Listing {
        Listing {
            name: self.name.clone(),
            k: self.k,
            n: self.n,
            id: id.to_owned(),
            hash: self.hash.clone(),
        }
    }
}

/// Cut a part's payload into comments at whole lines, each at most
/// [`limits::COMMENT_SPLIT`] bytes (so as many characters) with its first
/// line, sentence and fence.
///
/// # Errors
/// Refuses a single line longer than a comment holds.
pub fn split_part(name: &str, payload: &str) -> Result<Vec<Part>, String> {
    let fence = fence_for(payload);
    let widest = part_marker(name, 999_999, 999_999);
    let frame = widest.len() + PART_SENTENCE.len() + 2 * fence.len() + "text".len() + 4;
    let budget = limits::COMMENT_SPLIT - frame;
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in payload.split_inclusive('\n') {
        if line.len() > budget {
            return Err(format!(
                "a line of the {name} part is longer than a comment holds: the epic is left as it is"
            ));
        }
        if current.len() + line.len() > budget {
            chunks.push(std::mem::take(&mut current));
        }
        current.push_str(line);
    }
    if !current.is_empty() || chunks.is_empty() {
        chunks.push(current);
    }
    let n = chunks.len();
    Ok(chunks
        .into_iter()
        .enumerate()
        .map(|(index, mut chunk)| {
            if !chunk.is_empty() && !chunk.ends_with('\n') {
                chunk.push('\n');
            }
            let k = index + 1;
            Part {
                text: format!(
                    "{}\n{PART_SENTENCE}\n{fence}text\n{chunk}{fence}\n",
                    part_marker(name, k, n)
                ),
                name: name.to_owned(),
                k,
                n,
                hash: payload_hash(&chunk),
                payload: chunk,
            }
        })
        .collect())
}

/// How far a checkpoint folded the body.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fold {
    None,
    State,
    StatePlan,
}

impl Fold {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::State => "state",
            Self::StatePlan => "state+plan",
        }
    }
}

/// One folded block: its content before the part list, and the part.
#[derive(Clone, Debug)]
struct FoldedBlock {
    name: &'static str,
    head: String,
    parts: Vec<Part>,
}

/// A body as a checkpoint will write it: unfolded, or with blocks folded
/// into parts still to be posted.
#[derive(Clone, Debug)]
pub struct FoldPlan {
    pub fold: Fold,
    body: String,
    blocks: Vec<FoldedBlock>,
}

impl FoldPlan {
    /// The parts to post, `state` first, each in order.
    pub fn parts(&self) -> impl Iterator<Item = &Part> {
        self.blocks.iter().flat_map(|block| block.parts.iter())
    }

    /// The body, each part listed with its comment id from `ids` (in
    /// [`Self::parts`] order).
    ///
    /// # Errors
    /// Refuses ids that don't match the parts, or a write that breaks the
    /// shared description contract.
    pub fn render(&self, ids: &[String]) -> Result<String, String> {
        if ids.len() != self.parts().count() {
            return Err("the parts and their comment ids don't match".to_owned());
        }
        let mut ids = ids.iter();
        let mut body = self.body.clone();
        for block in &self.blocks {
            let mut content = block.head.clone();
            for part in &block.parts {
                let id = ids.next().map_or("", String::as_str);
                content.push_str(&part.listing(id).render());
                content.push('\n');
            }
            body = write_block(&body, block.name, Some(&content))?;
        }
        Ok(body)
    }

    fn sized(&self, kind: ForgeKind) -> Result<(String, usize), String> {
        let ids = vec![PLACEHOLDER_ID.to_owned(); self.parts().count()];
        let body = self.render(&ids)?;
        let size = size(&body, kind);
        Ok((body, size))
    }
}

/// The state block's tables, from the first fenced table to the end, kept
/// exactly as the block holds them.
fn fold_state(content: &str) -> Result<Option<FoldedBlock>, String> {
    let lines = split_lines_keep_ends(content);
    let Some(start) = lines.iter().position(|line| {
        let info = line.trim_start_matches('`');
        line.starts_with("```") && info.trim() == "state.tsv"
    }) else {
        return Ok(None);
    };
    Ok(Some(FoldedBlock {
        name: "state",
        head: lines[..start].concat(),
        parts: split_part("state", &lines[start..].concat())?,
    }))
}

/// The plan block's rows whose Status is `Done`, in table order.
fn fold_plan(content: &str) -> Result<Option<FoldedBlock>, String> {
    let lines = split_lines_keep_ends(content);
    let done = |index: usize, line: &str| {
        index >= 2
            && line
                .trim()
                .strip_prefix('|')
                .and_then(|rest| rest.split('|').nth(1))
                .is_some_and(|status| status.trim() == "Done")
    };
    let finished: String = lines
        .iter()
        .enumerate()
        .filter(|(index, line)| done(*index, line))
        .map(|(_, line)| *line)
        .collect();
    if finished.is_empty() {
        return Ok(None);
    }
    let count = finished.lines().count();
    let mut head: String = lines
        .iter()
        .enumerate()
        .filter(|(index, line)| !done(*index, line))
        .map(|(_, line)| *line)
        .collect();
    head.push_str(&finished_line(count));
    head.push('\n');
    Ok(Some(FoldedBlock {
        name: "plan",
        head,
        parts: split_part("plan", &finished)?,
    }))
}

/// Fold an unfolded body to fit `kind`'s forge (rule 3): unfolded if it
/// fits, else the state tables, else also the finished plan rows. The size
/// is measured with each listing's id the longest a forge gives.
///
/// # Errors
/// Refuses a body still over the limit fully folded, and a fold that can't
/// be written.
pub fn plan_fold(body: &str, kind: ForgeKind) -> Result<FoldPlan, String> {
    let (limit, unit) = limit(kind);
    let mut plan = FoldPlan {
        fold: Fold::None,
        body: body.to_owned(),
        blocks: Vec::new(),
    };
    if size(body, kind) <= limit {
        return Ok(plan);
    }
    plan.fold = Fold::State;
    if let Some(block) = read_block(body, "state")
        .map(|content| fold_state(&content))
        .transpose()?
        .flatten()
    {
        plan.blocks.push(block);
    }
    let (_, state_size) = plan.sized(kind)?;
    if state_size <= limit {
        return Ok(plan);
    }
    plan.fold = Fold::StatePlan;
    if let Some(block) = read_block(body, "plan")
        .map(|content| fold_plan(&content))
        .transpose()?
        .flatten()
    {
        plan.blocks.push(block);
    }
    let (_, folded) = plan.sized(kind)?;
    if folded <= limit {
        return Ok(plan);
    }
    Err(format!(
        "the epic body would be {folded} {unit} with the state tables and finished plan rows folded, over {limit}: the epic is left as it is"
    ))
}

/// Put a block's listed payload back where its part list is: in the
/// `plan` block the finished rows go after the unfinished ones, and its
/// `Finished steps` line goes.
fn restore(name: &str, content: &str, payload: &str) -> String {
    let lines = split_lines_keep_ends(content);
    let listed = list_indices(&lines);
    let (Some(first), Some(last)) = (listed.first(), listed.last()) else {
        return content.to_owned();
    };
    let mut text: String = lines[..*first]
        .iter()
        .filter(|line| !(name == "plan" && line.starts_with(FINISHED_PREFIX)))
        .copied()
        .collect();
    text.push_str(payload);
    text.push_str(&lines[last + 1..].concat());
    text
}

/// Why a block's overflow parts can't be put back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnfoldError {
    /// The list, or a part it names, is broken: the epic's record is at fault.
    Broken(String),
    /// The forge failed while a part was read: another read may succeed.
    Forge(String),
}

impl UnfoldError {
    #[must_use]
    pub fn into_why(self) -> String {
        match self {
            Self::Broken(why) | Self::Forge(why) => why,
        }
    }
}

/// One block's `content` with the overflow parts it lists put back; `None`
/// when it lists none.
///
/// # Errors
/// As [`parse_list`]; a part that can't be read, is missing, or doesn't match
/// its first line or hash.
pub async fn unfold_block(
    forge: &dyn RunForge,
    epic: &str,
    name: &str,
    content: &str,
) -> Result<Option<String>, UnfoldError> {
    let listed = parse_list(name, content).map_err(UnfoldError::Broken)?;
    if listed.is_empty() {
        return Ok(None);
    }
    let mut payload = String::new();
    for listing in &listed {
        let fault = |why: &str| {
            format!(
                "the {name} block lists part {} {}/{} in comment {}, which {why}: the state can't be read",
                listing.name, listing.k, listing.n, listing.id
            )
        };
        let comment = forge
            .read_comment(epic, &listing.id)
            .await
            .map_err(|failure| UnfoldError::Forge(fault(&format!("can't be read ({failure})"))))?
            .ok_or_else(|| UnfoldError::Broken(fault("is missing")))?;
        match read_part(&comment.body) {
            Some((part, k, n, read))
                if part == listing.name
                    && k == listing.k
                    && n == listing.n
                    && payload_hash(&read) == listing.hash =>
            {
                payload.push_str(&read);
            }
            _ => return Err(UnfoldError::Broken(fault("doesn't match its hash"))),
        }
    }
    Ok(Some(restore(name, content, &payload)))
}

/// Put the parts a body lists back (rule 6): the one function every reader
/// of the `plan` or `state` block calls under protocol 2. Each listed
/// comment is read by id and its payload checked against its hash.
///
/// # Errors
/// Refuses a broken part list, and a listed comment that is missing, is no
/// part of that name and number, or doesn't match its hash; never reads one
/// as an empty table.
pub async fn unfold(forge: &dyn RunForge, epic: &str, body: &str) -> Result<String, String> {
    let mut text = body.to_owned();
    for name in PART_NAMES {
        let Some(content) = read_block(&text, name) else {
            continue;
        };
        if let Some(restored) = unfold_block(forge, epic, name, &content)
            .await
            .map_err(UnfoldError::into_why)?
        {
            text = write_block(&text, name, Some(&restored))?;
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests;
