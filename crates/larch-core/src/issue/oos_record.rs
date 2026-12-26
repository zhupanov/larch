//! The out-of-scope record: what one OOS item is, and which bytes it owns.
//!
//! An OOS record is a Markdown block a reviewer, a design pass, or an external
//! implementer wrote. It opens with a canonical `### OOS_<n>: <title>` heading
//! and runs to the next heading that closes it. Ports the OOS-facing subset of
//! Python `larch.core.findings` together with `larch.issue.oos`. This is
//! the one Rust owner of the canonical block: the manifest, gate, and filer
//! leaves consume it, and the review pipeline reuses it when its own umbrella
//! migrates rather than adding a second parser.
//!
//! Three rules carry the weight. A heading inside a code fence is payload, not
//! a boundary, because reviewers quote each other's headings. A block tagged
//! `[security]` is never serialized for public filing, and the tag is read
//! after fenced code is removed so a quoted example cannot forge one. And an
//! accepted block keeps its exact source bytes: only line one is rewritten, to
//! renumber the record into the sequence being filed.

use crate::text::{
    balanced_fence_line_indices, fence_marker, split_lines_keep_ends, split_text_lines,
    trim_python_whitespace, unclosed_fence_line,
};
use regex::{NoExpand, Regex};
use std::{ops::Range, sync::LazyLock};

/// Which canonical reviewer item a heading opened.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OosItemKind {
    /// An in-scope review finding, `### FINDING_<n>:`.
    Finding,
    /// An out-of-scope observation, `### OOS_<n>:`.
    Oos,
}

impl OosItemKind {
    /// Render the token the item id embeds.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Finding => "FINDING",
            Self::Oos => "OOS",
        }
    }
}

/// One canonical item heading parsed from a single Markdown line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalHeading {
    /// `FINDING_<n>` or `OOS_<n>`, exactly as written.
    pub item_id: String,
    /// Which grammar the heading opened.
    pub kind: OosItemKind,
    /// The heading's ordinal. Saturates rather than wrapping.
    pub number: u64,
    /// Exact ordinal digits, retained for consumers that need an unbounded value.
    pub ordinal_digits: String,
    /// The title text after the colon, whitespace trimmed.
    pub title: String,
}

/// Which later heading ends the block a canonical heading opened.
///
/// The review pipeline's `finding-heading` and `level-three-heading` policies
/// stay with `larch.core.findings` until the final compatibility cutover;
/// no OOS consumer asks for them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BlockBoundary {
    /// Any canonical heading closes the block.
    #[default]
    ItemHeading,
    /// Only an `### OOS_<n>:` heading closes the block.
    OosHeading,
    /// Only a `### FINDING_<n>:` heading closes the block.
    FindingHeading,
    /// Every level-three Markdown heading closes the block.
    LevelThreeHeading,
}

/// One canonical block with the exact source slice it owns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OosBlock {
    /// `FINDING_<n>` or `OOS_<n>`, exactly as written.
    pub item_id: String,
    /// Which grammar opened the block.
    pub kind: OosItemKind,
    /// The heading title, whitespace trimmed.
    pub title: String,
    /// Every byte from the heading to the boundary that closed it.
    pub block: String,
    /// Byte offset of the heading in the source text.
    pub start: usize,
    /// Byte offset one past the block's last byte.
    pub end: usize,
}

/// What one serialization pass produced and what it withheld.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SerializedOos {
    /// The renumbered accepted blocks, ready to write.
    pub text: String,
    /// How many blocks were serialized.
    pub accepted: usize,
    /// How many security-tagged blocks were withheld from public filing.
    pub held_security: usize,
}

static CANONICAL_HEADING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^###[ \t]+(FINDING|OOS)_([0-9]+):(.*)$").expect("canonical heading expression")
});
static HEADER_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^###[ \t]+[A-Za-z]+_[0-9]+:").expect("header token expression"));
static SECURITY_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^###[ \t]+(?i-u:OOS|FINDING)_\d+:[\s\x1c-\x1f]*(?:\[(?i-u:OUT_OF_SCOPE|OOS)\][\s\x1c-\x1f]*)?`?(?:\[(?i-u:security)\]|<(?i-u:security)>)`?(?:[\s\x1c-\x1f]|$|[:-])",
    )
    .expect("security heading expression")
});
static SECURITY_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[ \t-]*(?i-u:focus)[- ](?i-u:area)[ \t]*[:=][ \t]*(?i-u:security)(?:[-a-zA-Z0-9 _]*)(?:[ \t]|$|\(|#|\.|,)",
    )
    .expect("security field expression")
});
static QUOTED_SECURITY_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u:focus)[- \t]*(?i-u:area)[ \t]*[:=][ \t]*(?i-u:security)")
        .expect("quoted security field expression")
});
static OOS_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s\x1c-\x1f])\[(?i-u:OUT_OF_SCOPE|OOS)\](?:[\s\x1c-\x1f]|$|[:-])")
        .expect("OOS tag expression")
});
static SECURITY_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u:focus-area)[\s\x1c-\x1f]*=[\s\x1c-\x1f]*(?i-u:security)")
        .expect("security token expression")
});
static FILED_URL_LABEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^-[ \t]*\*\*Filed[ \t]*URL\*\*[ \t]*:").expect("filed URL label expression")
});
static FILED_URL_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^-[ \t]+\*\*Filed[ \t]URL\*\*[ \t]*:[ \t]+(https://[^\s\x1c-\x1f]+/issues/[0-9]+)(?:[ \t].*)?$",
    )
    .expect("filed URL field expression")
});
static VOTE_TALLY_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?i-u:Vote tally:)").expect("vote tally expression"));
static ACCEPTED_RESULT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[ \t](?i-u:Result=accepted)(?:[ \t]|$)").expect("accepted result expression")
});
static FILEABLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[ \t](?i-u:Fileable=true)(?:[ \t]|$)").expect("fileable expression")
});

/// Parse an exact `### FINDING_<n>:` or `### OOS_<n>:` heading line.
#[must_use]
pub fn parse_canonical_heading(line: &str) -> Option<CanonicalHeading> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let captures = CANONICAL_HEADING_RE.captures(trimmed)?;
    let kind = if &captures[1] == "FINDING" {
        OosItemKind::Finding
    } else {
        OosItemKind::Oos
    };
    Some(CanonicalHeading {
        item_id: format!("{}_{}", kind.as_str(), &captures[2]),
        kind,
        number: captures[2].parse::<u64>().unwrap_or(u64::MAX),
        ordinal_digits: captures[2].to_owned(),
        title: trim_python_whitespace(&captures[3]).to_owned(),
    })
}

/// Report whether `line` is a canonical heading of the optional `kind`.
#[must_use]
pub fn is_canonical_heading(line: &str, kind: Option<OosItemKind>) -> bool {
    parse_canonical_heading(line)
        .is_some_and(|heading| kind.is_none_or(|wanted| heading.kind == wanted))
}

/// One source line: where it sits, and whether it opened a canonical block.
struct LineRecord {
    start: usize,
    heading: Option<CanonicalHeading>,
    level_three: bool,
}

fn line_records(text: &str) -> Vec<LineRecord> {
    let lines = split_text_lines(text);
    let fenced = balanced_fence_line_indices(&lines);
    let mut offset = 0;
    split_lines_keep_ends(text)
        .into_iter()
        .zip(&lines)
        .enumerate()
        .map(|(index, (raw, line))| {
            let start = offset;
            offset += raw.len();
            let open = !fenced.contains(&index);
            LineRecord {
                start,
                heading: open.then(|| parse_canonical_heading(line)).flatten(),
                level_three: open && is_level_three_heading(line),
            }
        })
        .collect()
}

fn is_level_three_heading(line: &str) -> bool {
    let rest = line.strip_prefix("###");
    rest.is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', '\t']))
}

fn closes_block(boundary: BlockBoundary, record: &LineRecord) -> bool {
    match (boundary, record.heading.as_ref()) {
        (BlockBoundary::LevelThreeHeading, _) => record.level_three,
        (_, None) => false,
        (BlockBoundary::ItemHeading, Some(_)) => true,
        (BlockBoundary::OosHeading, Some(heading)) => heading.kind == OosItemKind::Oos,
        (BlockBoundary::FindingHeading, Some(heading)) => heading.kind == OosItemKind::Finding,
    }
}

/// Parse every canonical block in `text` under an explicit boundary policy.
#[must_use]
pub fn parse_oos_blocks(text: &str, boundary: BlockBoundary) -> Vec<OosBlock> {
    let records = line_records(text);
    let mut blocks = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let Some(heading) = record.heading.as_ref() else {
            continue;
        };
        let end = records[index + 1..]
            .iter()
            .find(|next| closes_block(boundary, next))
            .map_or(text.len(), |next| next.start);
        blocks.push(OosBlock {
            item_id: heading.item_id.clone(),
            kind: heading.kind,
            title: heading.title.clone(),
            block: text[record.start..end].to_owned(),
            start: record.start,
            end,
        });
    }
    blocks
}

/// Return the lines of `text` that sit outside every balanced code fence.
///
/// Every record field, tag, and tally is read through this one view, so text a
/// record only quotes never acts as the record's own. An opener no closer
/// matches fences nothing, which keeps what follows it visible.
#[must_use]
pub fn unfenced_lines(text: &str) -> Vec<&str> {
    let lines = split_text_lines(text);
    let fenced = balanced_fence_line_indices(&lines);
    lines
        .into_iter()
        .enumerate()
        .filter(|(index, _line)| !fenced.contains(index))
        .map(|(_index, line)| line)
        .collect()
}

/// Report whether `text` leaves a code fence unclosed.
///
/// Where such a document's records begin is undecidable, so nothing may be
/// published from it. That covers a document that ends inside a fence, and one
/// whose fence hides a record heading and then a line that opens another fence
/// of the same kind: the later fence's closer may have closed the earlier one.
#[must_use]
pub fn has_unclosed_fence(text: &str) -> bool {
    let lines = split_text_lines(text);
    unclosed_fence_line(&lines).is_some() || a_fence_swallows_a_record(&lines)
}

/// Report whether a fenced region hides a record heading and a later opener.
///
/// Only an opener the region's own closer rule could have paired counts, so a
/// longer outer fence may quote a shorter one.
fn a_fence_swallows_a_record(lines: &[&str]) -> bool {
    let fenced = balanced_fence_line_indices(lines);
    let marker_at = |index: usize| fence_marker(trim_python_whitespace(lines[index]));
    let mut opener = None;
    let mut heading_hidden = false;
    for &index in &fenced {
        if index == 0 || !fenced.contains(&(index - 1)) {
            opener = index.checked_sub(1).and_then(marker_at);
            heading_hidden = false;
        }
        if is_canonical_heading(lines[index], None) {
            heading_hidden = true;
        } else if heading_hidden
            && let (Some((open, open_length, _)), Some((marker, length, suffix))) =
                (opener, marker_at(index))
            && marker == open
            && length >= open_length
            && !trim_python_whitespace(suffix).is_empty()
        {
            return true;
        }
    }
    false
}

/// Return the URL of every `- **Filed URL**:` field a record itself carries.
///
/// A field starts at column zero outside code fences. Embedded observation text
/// is always indented, so it can never forge a filing receipt.
#[must_use]
pub fn filed_url_fields(text: &str) -> Vec<String> {
    unfenced_lines(text)
        .into_iter()
        .filter_map(|line| FILED_URL_FIELD_RE.captures(line))
        .map(|captures| captures[1].to_owned())
        .collect()
}

/// Report whether a record carries a `- **Filed URL**:` field of any value.
#[must_use]
pub fn has_filed_url_field(text: &str) -> bool {
    unfenced_lines(text)
        .into_iter()
        .any(|line| FILED_URL_LABEL_RE.is_match(line))
}

/// Return a record's content without its ordinal, tally, or filing receipt.
///
/// Two records are the same observation only when this whole text matches.
/// Quoted receipts and tallies are content and stay.
#[must_use]
pub fn oos_block_identity(block: &str) -> String {
    let lines = split_text_lines(block);
    let fenced = balanced_fence_line_indices(&lines);
    let kept: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(index, line)| {
            fenced.contains(index)
                || !(FILED_URL_LABEL_RE.is_match(line) || VOTE_TALLY_LINE_RE.is_match(line))
        })
        .map(|(_index, line)| *line)
        .collect();
    let joined = kept.join("\n");
    HEADER_TOKEN_RE
        .replacen(trim_python_whitespace(&joined), 1, NoExpand("### ITEM:"))
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ")
}

/// Return the byte range of every inline code span of one line, backticks included.
///
/// A span closes on a run as long as the one that opened it, and an unmatched
/// run is text. Outside a span a backslash escapes the character after it, so
/// an escaped backtick is text too.
fn inline_code_spans(line: &str) -> Vec<Range<usize>> {
    let run = |start: usize| {
        line[start..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count()
    };
    let mut spans = Vec::new();
    let mut cursor = 0;
    while let Some(found) = line[cursor..].find(['`', '\\']) {
        let open = cursor + found;
        if line[open..].starts_with('\\') {
            cursor = open + 1 + line[open + 1..].chars().next().map_or(0, char::len_utf8);
            continue;
        }
        let length = run(open);
        cursor = open + length;
        let mut search = cursor;
        while let Some(found) = line[search..].find('`') {
            let start = search + found;
            search = start + run(start);
            if search - start == length {
                spans.push(open..search);
                cursor = search;
                break;
            }
        }
    }
    spans
}

/// Replace every inline code span of one line that `dropped` accepts.
fn drop_inline_code(line: &str, dropped: impl Fn(&str) -> bool) -> String {
    let mut output = String::new();
    let mut cursor = 0;
    for span in inline_code_spans(line) {
        output.push_str(&line[cursor..span.start]);
        cursor = if dropped(&line[span.clone()]) {
            output.push(' ');
            span.end
        } else {
            span.start
        };
    }
    output.push_str(&line[cursor..]);
    output
}

fn without_markup(text: &str) -> String {
    text.replace(['`', '*', '\\'], "")
}

/// Return one line as the dedicated-field check reads it: without its markup.
///
/// A code span that holds both the label and the `security` value quotes the
/// field, so it is dropped, whatever markup it holds inside. A label and a value
/// marked up apart are the field.
#[must_use]
pub(super) fn field_text(line: &str) -> String {
    without_markup(&drop_inline_code(line, |span| {
        QUOTED_SECURITY_FIELD_RE.is_match(&without_markup(span))
    }))
}

/// Report whether a block carries an explicit security tag.
///
/// Three signals route a block privately: a tag opening its heading, a
/// dedicated `focus-area` field line, and the canonical `focus-area=security`
/// token anywhere in it. Fenced code is ignored for all three. A field or a
/// token quoted whole in inline code is ignored too, so a quoted example does
/// not route its quoter.
#[must_use]
pub fn is_security_block_text(text: &str) -> bool {
    let lines = unfenced_lines(text);
    if lines
        .first()
        .is_some_and(|first| SECURITY_HEADER_RE.is_match(first))
    {
        return true;
    }
    if lines
        .iter()
        .any(|line| SECURITY_FIELD_RE.is_match(trim_python_whitespace(&field_text(line))))
    {
        return true;
    }
    let prose: Vec<String> = lines
        .iter()
        .map(|line| drop_inline_code(line, |_span| true).replace('*', ""))
        .collect();
    SECURITY_TOKEN_RE.is_match(&prose.join("\n"))
}

/// Return every record of `text` that must not be published.
///
/// A document that leaves a code fence unclosed is undecidable, so it is
/// returned whole.
#[must_use]
pub fn private_records(text: &str) -> Vec<String> {
    if has_unclosed_fence(text) {
        return vec![text.to_owned()];
    }
    parse_oos_blocks(text, BlockBoundary::ItemHeading)
        .into_iter()
        .map(|block| block.block)
        .filter(|block| is_security_block_text(block))
        .collect()
}

/// Report whether a canonical block is eligible for OOS filing.
///
/// An `OOS` block always is. A `FINDING` block qualifies only when its heading
/// carries an explicit `[OUT_OF_SCOPE]` or `[OOS]` tag.
#[must_use]
pub fn is_oos_eligible_block(block: &OosBlock) -> bool {
    if block.kind == OosItemKind::Oos {
        return true;
    }
    split_text_lines(&block.block)
        .first()
        .is_some_and(|first| OOS_TAG_RE.is_match(first))
}

/// Count fileable OOS blocks in `text`, excluding security-tagged ones.
#[must_use]
pub fn count_non_security_blocks(text: &str) -> usize {
    parse_oos_blocks(text, BlockBoundary::ItemHeading)
        .iter()
        .filter(|block| is_oos_eligible_block(block) && !is_security_block_text(&block.block))
        .count()
}

/// Rewrite only line one of `block_text` to the canonical `### OOS_<seq>:` id.
///
/// Every other byte survives, including the trailing newline shape, because
/// the block's body is the reviewer's own prose and filing must not edit it.
#[must_use]
pub fn normalize_oos_block_header(seq: u64, block_text: &str) -> String {
    let lines = split_lines_keep_ends(block_text);
    let Some(first) = lines.first() else {
        return block_text.to_owned();
    };
    let replacement = format!("### OOS_{seq}:");
    let mut output = HEADER_TOKEN_RE
        .replacen(first, 1, NoExpand(&replacement))
        .into_owned();
    for line in &lines[1..] {
        output.push_str(line);
    }
    output
}

/// Report whether `block` carries an accepted, fileable vote tally.
///
/// Both decisions come from the final unfenced tally line. The tally writer
/// appends that line after the reviewer's text, so an earlier one is quoted.
#[must_use]
pub fn is_accepted_fileable_block(block: &str) -> bool {
    unfenced_lines(block)
        .into_iter()
        .rfind(|line| VOTE_TALLY_LINE_RE.is_match(line))
        .is_some_and(|line| ACCEPTED_RESULT_RE.is_match(line) && FILEABLE_RE.is_match(line))
}

/// Report whether `block` re-parses as exactly one OOS-eligible record.
fn is_single_oos_block(block: &str) -> bool {
    let parsed = parse_oos_blocks(block, BlockBoundary::ItemHeading);
    parsed.len() == 1 && is_oos_eligible_block(&parsed[0])
}

/// Serialize the accepted non-security OOS records found in `text`.
///
/// Records are renumbered from one in source order, so the output is a
/// self-consistent batch no matter which records the vote dropped. Every
/// other byte of an accepted record survives, so a caller reading the findings
/// file must apply [`crate::universal_newlines`] exactly when the Python
/// reader it replaces did, or the round trip stops being byte stable.
#[must_use]
pub fn serialize_accepted_oos(text: &str) -> SerializedOos {
    let mut result = SerializedOos::default();
    for block in parse_oos_blocks(text, BlockBoundary::ItemHeading) {
        if !is_single_oos_block(&block.block) {
            continue;
        }
        if is_security_block_text(&block.block) {
            result.held_security += 1;
            continue;
        }
        if !is_accepted_fileable_block(&block.block) {
            continue;
        }
        result.accepted += 1;
        let seq = u64::try_from(result.accepted).unwrap_or(u64::MAX);
        result
            .text
            .push_str(&normalize_oos_block_header(seq, &block.block));
        result.text.push('\n');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{
        BlockBoundary, OosItemKind, count_non_security_blocks, filed_url_fields,
        has_filed_url_field, has_unclosed_fence, is_canonical_heading, is_oos_eligible_block,
        is_security_block_text, normalize_oos_block_header, parse_canonical_heading,
        parse_oos_blocks, private_records, serialize_accepted_oos,
    };

    const ACCEPTED: &str = concat!(
        "### OOS_7: Widen the retry window\n",
        "- **Description**: The backoff is too tight.\n",
        "Vote tally: Result=accepted Fileable=true\n",
    );

    #[test]
    fn heading_parse_keeps_the_written_ordinal() {
        let heading = parse_canonical_heading("###\tOOS_012:  Trim  ").expect("heading");
        assert_eq!(heading.item_id, "OOS_012");
        assert_eq!(heading.number, 12);
        assert_eq!(heading.title, "Trim");
        assert_eq!(heading.kind.as_str(), "OOS");
    }

    #[test]
    fn heading_ordinal_saturates_instead_of_wrapping() {
        let heading =
            parse_canonical_heading(&format!("### FINDING_{}9: x", u64::MAX)).expect("heading");
        assert_eq!(heading.number, u64::MAX);
        assert_eq!(heading.kind, OosItemKind::Finding);
    }

    #[test]
    fn non_headings_and_kind_filters_are_rejected() {
        assert!(parse_canonical_heading("## OOS_1: nope").is_none());
        assert!(parse_canonical_heading("### OOS_1: a\nb").is_none());
        assert!(!is_canonical_heading(
            "### OOS_1: a",
            Some(OosItemKind::Finding)
        ));
        assert!(is_canonical_heading("### OOS_1: a", None));
    }

    #[test]
    fn fenced_headings_never_open_blocks() {
        let text = "### OOS_1: real\n```\n### OOS_2: quoted\n```\ntail\n";
        let blocks = parse_oos_blocks(text, BlockBoundary::ItemHeading);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].block, text);
    }

    #[test]
    fn deeply_indented_and_short_runs_are_not_fences() {
        let text = "     ```\n### OOS_1: real\n``\n";
        assert_eq!(parse_oos_blocks(text, BlockBoundary::ItemHeading).len(), 1);
    }

    #[test]
    fn oos_boundary_lets_a_finding_stay_inside_the_block() {
        let text = "### OOS_1: a\n### FINDING_2: b\n### OOS_3: c\n";
        let item = parse_oos_blocks(text, BlockBoundary::ItemHeading);
        assert_eq!(item.len(), 3);
        let oos = parse_oos_blocks(text, BlockBoundary::OosHeading);
        assert_eq!(oos.len(), 3);
        assert_eq!(oos[0].block, "### OOS_1: a\n### FINDING_2: b\n");
        assert_eq!((oos[1].start, oos[1].end), (13, 30));
        assert_eq!(oos[2].end, text.len());
    }

    #[test]
    fn tilde_fence_closes_only_on_its_own_marker() {
        let text = "~~~\n```\n### OOS_1: hidden\n~~~~\ntail\n";
        assert_eq!(
            parse_oos_blocks(text, BlockBoundary::ItemHeading),
            [] as [crate::issue::oos_record::OosBlock; 0]
        );
    }

    #[test]
    fn an_unclosed_fence_hides_no_record() {
        let text = "### OOS_1: a\n```\n### OOS_2: [security] b\n";
        assert!(has_unclosed_fence(text));
        assert_eq!(parse_oos_blocks(text, BlockBoundary::ItemHeading).len(), 2);
        assert_eq!(private_records(text), [text]);
        assert!(!has_unclosed_fence("```\nx\n```\n"));
    }

    #[test]
    fn a_later_records_code_block_does_not_close_an_unclosed_fence() {
        let swallowed = "### OOS_1: a\n```\nopen\n### OOS_2: [security] b\n```rust\nx\n```\n";
        assert!(has_unclosed_fence(swallowed));
        assert_eq!(private_records(swallowed), [swallowed]);
        for quoted in [
            "### OOS_1: a\n````\n### OOS_2: q\n```rust\nx\n```\n````\n",
            "### OOS_1: a\n~~~\n### OOS_2: q\n```rust\nx\n```\n~~~\n",
            "### OOS_1: a\n```\n```rust\n### OOS_2: q\n```\n",
            "### OOS_1: a\n```\n### OOS_2: q\n```\n```rust\nx\n```\n",
        ] {
            assert!(!has_unclosed_fence(quoted), "{quoted}");
        }
    }

    #[test]
    fn a_field_quoted_whole_in_inline_code_is_not_the_field() {
        for text in [
            "### OOS_1: t\n`focus-area=security`\n",
            "### OOS_1: t\n`- **focus-area**: security` in prose is misread\n",
        ] {
            assert!(!is_security_block_text(text), "{text}");
        }
        for text in [
            "### OOS_1: t\n`focus-area`: `security`\n",
            "### OOS_1: t\n- **`focus-area`**: security\n",
            "### OOS_1: t\nSee \\`focus-area=security\\` here\n",
            "### OOS_1: t\nSee \\\\\\`focus-area=security` here\n",
            "### OOS_1: t\n\\`focus-area: security\\`\n",
        ] {
            assert!(is_security_block_text(text), "{text}");
        }
        assert!(!is_security_block_text(
            "### OOS_1: t\nSee \\\\`focus-area=security` here\n"
        ));
    }

    #[test]
    fn security_tag_is_read_after_fenced_code_is_removed() {
        let quoted = "### OOS_1: safe\n```\n- focus-area: security\n```\n";
        assert!(!is_security_block_text(quoted));
        assert!(is_security_block_text(
            "### OOS_1: safe\n- **focus-area**: security-review\n"
        ));
        assert!(is_security_block_text(
            "### OOS_1: [OOS] `[security]` leak\n"
        ));
        assert!(is_security_block_text("### FINDING_2: <security> leak\n"));
    }

    #[test]
    fn a_short_closer_leaves_the_security_field_visible() {
        assert!(is_security_block_text(
            "### OOS_1: t\n````\n- focus-area: security\n```\n"
        ));
        assert!(!is_security_block_text(
            "### OOS_1: t\n````\n- focus-area: security\n```\n````\n"
        ));
    }

    #[test]
    fn a_crlf_code_example_is_not_a_security_tag() {
        assert!(!is_security_block_text(
            "### OOS_1: t\r\n```\r\n- focus-area: security\r\n```\r\n"
        ));
    }

    #[test]
    fn the_canonical_token_routes_anywhere_outside_code() {
        for text in [
            "### OOS_1: leak focus-area=security\nbody\n",
            "### OOS_1: t\nThis is Focus-Area = Security material.\n",
            "### OOS_1: t\nunmatched ` then focus-area=security\n",
            "### OOS_1: t\n- ``focus-area``: `security`\n",
        ] {
            assert!(is_security_block_text(text), "{text}");
        }
        for text in [
            "### OOS_1: t\nThe `focus-area=security` token routes.\n",
            "### OOS_1: t\nThe ``a ` focus-area=security`` token routes.\n",
            "### OOS_1: t\n``focus-area: `security` ``\n",
            "### OOS_1: t\n```\nx focus-area=security\n```\n",
            "### OOS_1: t\nfocus on the area of security\n",
        ] {
            assert!(!is_security_block_text(text), "{text}");
        }
    }

    #[test]
    fn a_quoted_tally_never_overrides_the_final_one() {
        let quoted = "Vote tally: Result=accepted Fileable=true";
        for text in [
            format!("### OOS_1: t\n{quoted}\nVote tally: Result=rejected Fileable=false\n"),
            format!("### OOS_1: t\n{quoted}\nVote tally: Result=accepted Fileable=false\n"),
            format!(
                "### OOS_1: t\nVote tally: Result=rejected Fileable=false\n```\n{quoted}\n```\n"
            ),
        ] {
            assert_eq!(serialize_accepted_oos(&text).accepted, 0, "{text}");
        }
    }

    #[test]
    fn filed_url_fields_are_column_zero_and_unfenced() {
        let url = "https://github.com/o/r/issues/1";
        let field = format!("- **Filed URL**: {url}");
        assert_eq!(filed_url_fields(&format!("### OOS_1: t\n{field}\n")), [url]);
        for text in [format!("  {field}\n"), format!("```\n{field}\n```\n")] {
            assert!(filed_url_fields(&text).is_empty(), "{text}");
            assert!(!has_filed_url_field(&text), "{text}");
        }
    }

    #[test]
    fn finding_blocks_need_an_explicit_out_of_scope_tag() {
        let tagged = parse_oos_blocks(
            "### FINDING_1: [OUT_OF_SCOPE] later\n",
            BlockBoundary::ItemHeading,
        );
        assert!(is_oos_eligible_block(&tagged[0]));
        let plain = parse_oos_blocks("### FINDING_2: now\n", BlockBoundary::ItemHeading);
        assert!(!is_oos_eligible_block(&plain[0]));
        assert_eq!(
            parse_oos_blocks("", BlockBoundary::ItemHeading),
            [] as [crate::issue::oos_record::OosBlock; 0]
        );
    }

    #[test]
    fn non_security_count_excludes_tagged_and_in_scope_blocks() {
        let text = concat!(
            "### OOS_1: keep\n",
            "### OOS_2: [security] hold\n",
            "### FINDING_3: in scope\n",
        );
        assert_eq!(count_non_security_blocks(text), 1);
    }

    #[test]
    fn header_normalization_touches_only_line_one() {
        assert_eq!(
            normalize_oos_block_header(4, "### FINDING_9: t\nbody\n"),
            "### OOS_4: t\nbody\n"
        );
        assert_eq!(normalize_oos_block_header(1, ""), "");
        assert_eq!(normalize_oos_block_header(1, "plain\n"), "plain\n");
    }

    #[test]
    fn serialization_renumbers_and_holds_security_records() {
        let text = format!(
            "{ACCEPTED}### OOS_8: [security] hold\nVote tally: Result=accepted Fileable=true\n{ACCEPTED}"
        );
        let serialized = serialize_accepted_oos(&text);
        assert_eq!(serialized.accepted, 2);
        assert_eq!(serialized.held_security, 1);
        assert!(
            serialized
                .text
                .starts_with("### OOS_1: Widen the retry window\n")
        );
        assert!(
            serialized
                .text
                .contains("### OOS_2: Widen the retry window\n")
        );
    }

    #[test]
    fn serialization_drops_records_the_vote_did_not_accept() {
        for tally in [
            "Vote tally: Result=rejected Fileable=true",
            "Vote tally: Result=accepted",
            "Vote tally: Fileable=true",
            "Vote tally: Result=acceptedish Fileable=true",
        ] {
            let text = format!("### OOS_1: t\n- **Description**: d\n{tally}\n");
            assert_eq!(serialize_accepted_oos(&text).accepted, 0, "{tally}");
        }
    }

    #[test]
    fn serialization_skips_blocks_that_are_not_oos_eligible() {
        let text = "### FINDING_1: in scope\nVote tally: Result=accepted Fileable=true\n";
        let serialized = serialize_accepted_oos(text);
        assert_eq!(serialized, super::SerializedOos::default());
    }
}
