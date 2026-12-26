//! Effect-free state transitions for `/design` OOS preparation and annotation.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::{
    BlockBoundary, OosItemKind, has_filed_url_field, has_private_item, has_unclosed_fence,
    is_accepted_fileable_block, is_high_risk_oos_block, is_security_block_text,
    issue::{cap_groups, combined_oos_blocks},
    next_oos_number, normalize_oos_block_header, oos_block_identity, parse_oos_blocks,
    private_records, universal_newlines, validate_issue_cap_input,
};

static ISSUE_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://github\.com/[^/\s]+/[^/\s]+/issues/\d+$").expect("issue URL")
});
static ISSUE_URL_KV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^ISSUE_(?:(\d+)_)?(URL|DUPLICATE_OF_URL)=(.*)$").expect("issue URL row")
});
static ISSUE_FAILED_KV_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ISSUE_(\d+)_FAILED=true$").expect("issue failure row"));

/// Parsed outcome rows emitted by `/issue`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesignOosIssueOutput {
    pub urls: BTreeMap<usize, String>,
    pub duplicates: BTreeMap<usize, String>,
    pub failed: BTreeSet<usize>,
    pub issues_failed: usize,
    /// Whether stdout named any non-empty URL/duplicate or failed slot, even
    /// when its index could not be represented canonically.
    pub has_slot_evidence: bool,
}

/// The accepted document after annotation and its durable OOS-to-URL rows.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesignOosAnnotation {
    pub accepted: String,
    pub map_lines: Vec<String>,
}

/// Keep only unfiled OOS blocks, preserving their source numbering and text.
#[must_use]
pub fn design_oos_unfiled(text: &str) -> String {
    let blocks = parse_oos_blocks(text, BlockBoundary::OosHeading)
        .into_iter()
        .filter(|block| block.kind == OosItemKind::Oos && !has_filed_url_field(&block.block))
        .map(|block| block.block.trim_end_matches('\n').to_owned())
        .collect::<Vec<_>>();
    if blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", blocks.join("\n\n"))
    }
}

fn aggregate_blocks(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    parse_oos_blocks(&normalized, BlockBoundary::ItemHeading)
        .into_iter()
        .map(|block| format!("{}\n", block.block.trim_matches('\n')))
        .collect()
}

fn block_identity(block: &str) -> String {
    oos_block_identity(block).to_lowercase()
}

/// Split unfiled records into the publishable batch and the private records.
///
/// A record is private when any record heading inside it opens a flagged block,
/// or when the publisher would read a private item out of it.
#[must_use]
pub fn design_oos_split_private(unfiled: &str) -> (String, Vec<String>) {
    let (private, public): (Vec<String>, Vec<String>) =
        parse_oos_blocks(unfiled, BlockBoundary::OosHeading)
            .into_iter()
            .filter(|block| block.kind == OosItemKind::Oos)
            .map(|block| block.block.trim_end_matches('\n').to_owned())
            .partition(|block| !private_records(block).is_empty() || has_private_item(block));
    let text = if public.is_empty() {
        String::new()
    } else {
        format!("{}\n", public.join("\n\n"))
    };
    (text, private)
}

/// Return the records of an accepted file that a published run log may carry.
///
/// A file that leaves a code fence unclosed is undecidable, so nothing of it is
/// publishable. Neither is anything of a batch whose items are not its records,
/// which preparation refuses too.
#[must_use]
pub fn design_oos_publishable(accepted: &str) -> String {
    let text = universal_newlines(accepted);
    if has_unclosed_fence(&text) {
        return String::new();
    }
    let (public, _private) = design_oos_split_private(&text);
    if validate_issue_cap_input(&public).is_err() {
        return String::new();
    }
    public
}

/// Return the identity prefix used to validate a cross-session cache.
#[must_use]
pub fn design_oos_identity_signature(text: &str) -> Vec<String> {
    aggregate_blocks(text)
        .iter()
        .map(|block| block_identity(block))
        .filter(|identity| !identity.is_empty())
        .collect()
}

/// Promote accepted, fileable, non-security aggregate-pool items once.
#[must_use]
pub fn design_oos_promote_pool(accepted: &str, pool: &str) -> String {
    let mut output = accepted.to_owned();
    let mut seen = aggregate_blocks(accepted)
        .iter()
        .map(|block| block_identity(block))
        .collect::<HashSet<_>>();
    let mut number = next_oos_number(accepted);
    let mut has_promoted = false;
    for block in aggregate_blocks(pool) {
        if is_security_block_text(&block) || !is_accepted_fileable_block(&block) {
            continue;
        }
        let identity = block_identity(&block);
        if identity.is_empty() || !seen.insert(identity) {
            continue;
        }
        let renumbered = normalize_oos_block_header(number, &block);
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        if has_promoted {
            output.push('\n');
        }
        output.push_str(renumbered.trim_end_matches('\n'));
        output.push('\n');
        has_promoted = true;
        number = number.saturating_add(1);
    }
    output
}

fn block_range(text: &str, number: &str) -> Option<(usize, usize)> {
    let item_id = format!("OOS_{number}");
    parse_oos_blocks(text, BlockBoundary::ItemHeading)
        .into_iter()
        .find(|block| block.kind == OosItemKind::Oos && block.item_id == item_id)
        .map(|block| (block.start, block.end))
}

fn add_filed_url(text: &str, number: &str, url: &str) -> Option<(String, bool)> {
    let (start, end) = block_range(text, number)?;
    let block = &text[start..end];
    if has_filed_url_field(block) {
        return Some((text.to_owned(), false));
    }
    let replacement = format!("{}\n- **Filed URL**: {url}\n", block.trim_end_matches('\n'));
    Some((
        format!("{}{}{}", &text[..start], replacement, &text[end..]),
        true,
    ))
}

/// Restore accepted-file annotations from a durable sentinel.
#[must_use]
pub fn design_oos_recover_accepted(accepted: &str, sentinel: &str) -> Option<String> {
    let mut maps = Vec::new();
    let mut plain = Vec::new();
    for line in sentinel.lines() {
        if let Some(rest) = line.strip_prefix("OOS_FILE_MAP\t") {
            let mut fields = rest.splitn(2, '\t');
            let number = fields.next().unwrap_or_default().trim();
            let url = fields.next().unwrap_or_default().trim();
            if !number.is_empty() && !url.is_empty() {
                maps.push((number, url));
            }
        } else if line.trim().starts_with("http") {
            plain.push(line.trim());
        }
    }
    let mut output = accepted.to_owned();
    if !maps.is_empty() {
        for (number, url) in maps {
            output = add_filed_url(&output, number, url)?.0;
        }
        return Some(output);
    }
    if plain.is_empty() {
        return Some(output);
    }
    let unfiled = parse_oos_blocks(accepted, BlockBoundary::ItemHeading)
        .iter()
        .filter(|block| block.kind == OosItemKind::Oos && !has_filed_url_field(&block.block))
        .count();
    if plain.len() > 1 || unfiled > 1 {
        return None;
    }
    let number = parse_oos_blocks(accepted, BlockBoundary::ItemHeading)
        .into_iter()
        .find(|block| block.kind == OosItemKind::Oos && !has_filed_url_field(&block.block))
        .and_then(|block| block.item_id.strip_prefix("OOS_").map(str::to_owned));
    match (plain.first(), number) {
        (Some(url), Some(number)) => add_filed_url(&output, &number, url).map(|value| value.0),
        _ => Some(output),
    }
}

/// Parse URL, duplicate, and failure rows emitted by `/issue`.
#[must_use]
pub fn parse_design_oos_issue_output(text: &str) -> DesignOosIssueOutput {
    let mut output = DesignOosIssueOutput::default();
    for line in text.split('\n') {
        if let Some(value) = line.strip_prefix("ISSUES_FAILED=") {
            output.issues_failed = value.trim().parse().unwrap_or(0);
        }
    }
    let normalized = universal_newlines(text);
    for line in normalized.lines() {
        if let Some(captures) = ISSUE_URL_KV_RE.captures(line) {
            let raw_index = captures.get(1).map_or("1", |value| value.as_str());
            let value = captures[3].trim();
            if value.is_empty() {
                continue;
            }
            output.has_slot_evidence = true;
            let Ok(index) = raw_index.parse::<usize>() else {
                continue;
            };
            if index.to_string() != raw_index {
                continue;
            }
            if &captures[2] == "URL" {
                output.urls.insert(index, value.to_owned());
            } else {
                output.duplicates.insert(index, value.to_owned());
            }
        } else if let Some(captures) = ISSUE_FAILED_KV_RE.captures(line) {
            output.has_slot_evidence = true;
            let raw_index = &captures[1];
            if let Ok(index) = raw_index.parse::<usize>()
                && index.to_string() == raw_index
            {
                output.failed.insert(index);
            }
        }
    }
    output
}

/// Return the source numbers each composed slot stands for, in slot order.
///
/// A batch with no composed slots left to read maps every number to its own.
fn slot_groups<'a>(order: &'a [String], combined: &str) -> Vec<&'a [String]> {
    let slots = match combined_oos_blocks(combined).len() {
        0 => order.len(),
        slots => slots,
    };
    cap_groups(order.len(), slots)
        .into_iter()
        .map(|group| &order[group])
        .collect()
}

/// Add successful filed URLs to accepted blocks and render durable map rows.
///
/// Every member of a rolled-up slot is annotated with its issue, and none of
/// them when the slot failed.
#[must_use]
pub fn design_oos_annotate(
    order: &[String],
    accepted: &str,
    combined: &str,
    issue_output: &DesignOosIssueOutput,
) -> DesignOosAnnotation {
    let mut output = accepted.to_owned();
    let mut map_lines = Vec::new();
    for (group, index) in slot_groups(order, combined).into_iter().zip(1..) {
        // A failed slot may still name the issue that was closed again.
        if issue_output.failed.contains(&index) {
            continue;
        }
        let Some(url) = issue_output
            .urls
            .get(&index)
            .or_else(|| issue_output.duplicates.get(&index))
            .filter(|url| !url.is_empty())
        else {
            continue;
        };
        for number in group {
            let Some((updated, inserted)) = add_filed_url(&output, number, url) else {
                continue;
            };
            output = updated;
            if inserted || group.len() > 1 {
                map_lines.push(format!("OOS_FILE_MAP\t{number}\t{url}"));
            }
        }
    }
    DesignOosAnnotation {
        accepted: output,
        map_lines,
    }
}

fn push_mapping(rows: &mut Vec<(String, bool)>, url: &str, priority: bool) {
    if let Some((_url, value)) = rows.iter_mut().find(|(existing, _)| existing == url) {
        *value |= priority;
    } else {
        rows.push((url.to_owned(), priority));
    }
}

fn sentinel_maps(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| line.strip_prefix("OOS_FILE_MAP\t"))
        .filter_map(|rest| {
            let mut fields = rest.split('\t');
            Some((fields.next()?, fields.next()?))
        })
        .map(|(number, url)| (number.trim().to_owned(), url.trim().to_owned()))
        .filter(|(number, url)| !number.is_empty() && !url.is_empty())
        .collect()
}

fn sentinel_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for line in text.lines() {
        let url = line
            .strip_prefix("OOS_FILE_MAP\t")
            .and_then(|rest| rest.split('\t').nth(1))
            .map_or_else(|| line.trim(), str::trim);
        if ISSUE_URL_RE.is_match(url) && !urls.iter().any(|seen| seen == url) {
            urls.push(url.to_owned());
        }
    }
    urls
}

/// Report whether a sentinel contains at least one validated GitHub issue URL.
#[must_use]
pub fn design_oos_has_filed_urls(sentinel: &str) -> bool {
    !sentinel_urls(sentinel).is_empty()
}

/// Map each filed URL to the high-risk verdict of its post-cap slot.
#[must_use]
pub fn design_oos_priority_map(
    sentinel: &str,
    combined: &str,
    order: Option<&[String]>,
    issue_stdout: Option<&str>,
) -> Vec<(String, bool)> {
    let blocks = combined_oos_blocks(combined);
    if blocks.is_empty() {
        return Vec::new();
    }
    let priority = blocks
        .iter()
        .map(|block| is_high_risk_oos_block(block))
        .collect::<Vec<_>>();
    let sentinel_urls = sentinel_urls(sentinel);
    if sentinel_urls.is_empty() {
        return Vec::new();
    }
    let verdict = |index: usize| {
        if blocks.len() == 1 {
            priority.iter().any(|value| *value)
        } else {
            priority
                .get(index.saturating_sub(1))
                .copied()
                .unwrap_or(false)
        }
    };
    if let Some(stdout) = issue_stdout {
        let parsed = parse_design_oos_issue_output(stdout);
        let mut rows = Vec::new();
        let slot_count = blocks.len().max(order.map_or(0, <[String]>::len)).max(
            parsed
                .urls
                .keys()
                .chain(parsed.duplicates.keys())
                .chain(&parsed.failed)
                .copied()
                .max()
                .unwrap_or(0),
        );
        for index in 1..=slot_count {
            if parsed.failed.contains(&index) {
                continue;
            }
            if let Some(url) = parsed
                .urls
                .get(&index)
                .or_else(|| parsed.duplicates.get(&index))
            {
                push_mapping(&mut rows, url, verdict(index));
            }
        }
        if parsed.has_slot_evidence {
            return rows;
        }
    }
    let maps = sentinel_maps(sentinel);
    let mut rows = Vec::new();
    if let Some(order) = order {
        for (group, slot) in slot_groups(order, combined).into_iter().zip(1..) {
            for number in group {
                if let Some((_number, url)) =
                    maps.iter().rev().find(|(mapped, _url)| mapped == number)
                {
                    push_mapping(&mut rows, url, verdict(slot));
                }
            }
        }
    } else {
        let mut slots = Vec::<(usize, String)>::new();
        for (number, url) in &maps {
            if let Ok(index) = number.parse() {
                if let Some((_index, existing)) =
                    slots.iter_mut().find(|(existing, _url)| *existing == index)
                {
                    url.clone_into(existing);
                } else {
                    slots.push((index, url.clone()));
                }
            }
        }
        for (index, url) in slots {
            push_mapping(&mut rows, &url, verdict(index));
        }
    }
    if !rows.is_empty() {
        return rows;
    }
    if blocks.len() == 1 {
        return sentinel_urls
            .into_iter()
            .map(|url| (url, verdict(1)))
            .collect();
    }
    if sentinel_urls.len() != blocks.len() {
        return Vec::new();
    }
    sentinel_urls
        .into_iter()
        .enumerate()
        .map(|(index, url)| (url, verdict(index + 1)))
        .collect()
}

/// Report whether the composed batch contains any high-risk item.
#[must_use]
pub fn design_oos_has_priority(combined: &str) -> bool {
    combined_oos_blocks(combined)
        .iter()
        .any(|block| is_high_risk_oos_block(block))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfiled_extraction_and_recovery_preserve_intervening_findings() {
        let accepted = concat!(
            "### OOS_1: one\nbody\n",
            "### FINDING_2: middle\nfinding\n",
            "### OOS_3: three\n- **Filed URL**: https://github.com/o/r/issues/3\n",
        );
        assert_eq!(
            design_oos_unfiled(accepted),
            "### OOS_1: one\nbody\n### FINDING_2: middle\nfinding\n"
        );
        let recovered = design_oos_recover_accepted(
            accepted,
            "OOS_FILE_MAP\t1\thttps://github.com/o/r/issues/1\n",
        )
        .expect("mapping recovers");
        assert!(recovered.contains("### FINDING_2: middle\nfinding\n"));
        assert!(recovered.contains("Filed URL**: https://github.com/o/r/issues/1"));
        let ambiguous = accepted.replace(
            "- **Filed URL**: https://github.com/o/r/issues/3\n",
            "unfiled\n",
        );
        assert!(
            design_oos_recover_accepted(&ambiguous, "https://github.com/o/r/issues/1\n").is_none()
        );
    }

    #[test]
    fn priority_mapping_uses_slot_gaps_and_rollup_semantics() {
        let sentinel = concat!(
            "OOS_FILE_MAP\t1\thttps://github.com/o/r/issues/101\n",
            "OOS_FILE_MAP\t3\thttps://github.com/o/r/issues/103\n",
        );
        let combined = concat!(
            "### OOS_1: one\n- **Focus area**: correctness\n\n",
            "### OOS_2: two\n- **Focus area**: risk\n\n",
            "### OOS_3: three\n- **Focus area**: regression\n",
        );
        let stdout = concat!(
            "ISSUE_1_URL=https://github.com/o/r/issues/101\n",
            "ISSUE_2_FAILED=true\n",
            "ISSUE_3_URL=https://github.com/o/r/issues/103\n",
        );
        assert_eq!(
            design_oos_priority_map(sentinel, combined, None, Some(stdout)),
            vec![
                ("https://github.com/o/r/issues/101".into(), true),
                ("https://github.com/o/r/issues/103".into(), true),
            ]
        );
        assert!(design_oos_has_filed_urls(sentinel));
        assert!(design_oos_has_filed_urls(
            "OOS_FILE_MAP\t1\thttps://github.com/o/r/issues/1\textra\n"
        ));
        assert!(!design_oos_has_filed_urls("OOS_FILE_MAP\t1\tnot-a-url\n"));
    }

    #[test]
    fn prepared_rollup_reparses_through_the_issue_contract() {
        let pool = concat!(
            "### FINDING_1: one\n- **Concern**: first\nVote tally: Result=accepted Fileable=true\n\n",
            "### FINDING_2: two\n- **Description**: second\nVote tally: Result=accepted Fileable=true\n",
        );
        let promoted = design_oos_promote_pool("", pool);
        assert_eq!(
            promoted,
            concat!(
                "### OOS_1: one\n",
                "- **Concern**: first\n",
                "Vote tally: Result=accepted Fileable=true\n\n",
                "### OOS_2: two\n",
                "- **Description**: second\n",
                "Vote tally: Result=accepted Fileable=true\n",
            )
        );
        let prepared = design_oos_unfiled(&promoted);
        let capped = crate::apply_issue_cap(&prepared, 1)
            .expect("valid OOS batch")
            .expect("two items roll up at cap one");
        let parsed = crate::parse_issue_input(&capped);
        assert_eq!(parsed.mode, crate::InputMode::Oos);
        assert_eq!(parsed.items.len(), 1);
        assert!(parsed.items.iter().all(|item| !item.malformed));

        let output = parse_design_oos_issue_output(
            "ISSUE_URL=https://github.com/o/r/issues/9\nISSUES_FAILED=1\n",
        );
        let annotated = design_oos_annotate(&["1".into(), "2".into()], &prepared, &capped, &output);
        assert_eq!(annotated.accepted.matches("issues/9").count(), 2);
        assert_eq!(annotated.map_lines.len(), 2);
    }

    #[test]
    fn promotion_filters_ineligible_and_duplicate_pool_entries() {
        let accepted = "### OOS_4: existing\n- **Description**: same body";
        let pool = concat!(
            "### FINDING_1: existing\n- **Description**: same body\nVote tally: Result=accepted Fileable=true\n\n",
            "### FINDING_2: rejected\n- **Description**: no\nVote tally: Result=rejected Fileable=true\n\n",
            "### FINDING_3: private\n- **Focus area**: security-hardening\nVote tally: Result=accepted Fileable=true\n\n",
            "### FINDING_4: not fileable\n- **Description**: no\nVote tally: Result=accepted Fileable=false\n\n",
            "### FINDING_5: promoted\n- **Concern**: unique\nVote tally: Result=accepted Fileable=true\n",
        );
        let promoted = design_oos_promote_pool(accepted, pool);
        assert!(promoted.contains("### OOS_5: promoted"), "{promoted}");
        assert_eq!(promoted.matches("same body").count(), 1);
        assert!(!promoted.contains("rejected"));
        assert!(!promoted.contains("private"));
        assert!(!promoted.contains("not fileable"));
        assert_eq!(design_oos_identity_signature(&promoted).len(), 2);
        assert_eq!(
            design_oos_unfiled(
                "### OOS_1: filed\n- **Filed URL**: https://github.com/o/r/issues/1\n"
            ),
            ""
        );
    }

    #[test]
    fn recovery_and_issue_output_cover_legacy_and_partial_shapes() {
        let accepted = "### OOS_8: one\nbody\n";
        assert_eq!(
            design_oos_recover_accepted(accepted, ""),
            Some(accepted.to_owned())
        );
        let recovered = design_oos_recover_accepted(accepted, "https://github.com/o/r/issues/8\n")
            .expect("one legacy URL is unambiguous");
        assert!(recovered.contains("Filed URL**: https://github.com/o/r/issues/8"));
        assert_eq!(
            design_oos_recover_accepted(
                &recovered,
                "OOS_FILE_MAP\t8\thttps://github.com/o/r/issues/8\n",
            ),
            Some(recovered.clone())
        );
        assert!(
            design_oos_recover_accepted(
                accepted,
                "OOS_FILE_MAP\t99\thttps://github.com/o/r/issues/99\n",
            )
            .is_none()
        );

        let output = parse_design_oos_issue_output(concat!(
            "ISSUE_URL=\n",
            "ISSUE_02_URL=https://github.com/o/r/issues/20\n",
            "ISSUE_2_DUPLICATE_OF_URL=https://github.com/o/r/issues/2\n",
            "ISSUE_03_FAILED=true\n",
            "ISSUE_3_FAILED=true\n",
            "ISSUES_FAILED=not-a-number\n",
            "ISSUE_999999999999999999999999_URL=https://github.com/o/r/issues/9\n",
        ));
        assert!(output.urls.is_empty());
        assert_eq!(
            output.duplicates.get(&2).map(String::as_str),
            Some("https://github.com/o/r/issues/2")
        );
        assert_eq!(output.failed, BTreeSet::from([3]));
        assert_eq!(output.issues_failed, 0);
        assert!(output.has_slot_evidence);
        let bare_cr = parse_design_oos_issue_output(concat!(
            "ISSUE_1_URL=https://github.com/o/r/issues/1\r",
            "ISSUE_2_FAILED=true\r",
            "ISSUES_FAILED=1",
        ));
        assert_eq!(
            bare_cr.urls.get(&1).map(String::as_str),
            Some("https://github.com/o/r/issues/1")
        );
        assert_eq!(bare_cr.failed, BTreeSet::from([2]));
        assert_eq!(bare_cr.issues_failed, 0);

        let annotated = design_oos_annotate(
            &["8".into(), "missing".into(), "failed".into()],
            accepted,
            accepted,
            &DesignOosIssueOutput {
                urls: BTreeMap::from([
                    (1, "https://github.com/o/r/issues/8".into()),
                    (2, "https://github.com/o/r/issues/2".into()),
                    (3, "https://github.com/o/r/issues/3".into()),
                ]),
                failed: BTreeSet::from([3]),
                ..DesignOosIssueOutput::default()
            },
        );
        assert_eq!(annotated.map_lines.len(), 1);
        assert!(annotated.accepted.contains("issues/8"));
    }

    #[test]
    fn priority_mapping_prefers_issue_stdout_and_named_slots() {
        let two_blocks = concat!(
            "### OOS_1: docs\n- **Focus area**: documentation\n\n",
            "### OOS_2: regression\n- **Focus area**: regression\n",
        );
        let duplicate_stdout = concat!(
            "ISSUE_1_URL=https://github.com/o/r/issues/10\n",
            "ISSUE_2_DUPLICATE_OF_URL=https://github.com/o/r/issues/10\n",
        );
        assert_eq!(
            design_oos_priority_map(
                "https://github.com/o/r/issues/10\n",
                two_blocks,
                None,
                Some(duplicate_stdout),
            ),
            vec![("https://github.com/o/r/issues/10".into(), true)]
        );

        let mapped = concat!(
            "OOS_FILE_MAP\t7\thttps://github.com/o/r/issues/7\n",
            "OOS_FILE_MAP\t8\thttps://github.com/o/r/issues/8\n",
        );
        assert_eq!(
            design_oos_priority_map(
                mapped,
                two_blocks,
                Some(&["7".into(), "8".into()]),
                Some("unrecognized output\n"),
            ),
            vec![
                ("https://github.com/o/r/issues/7".into(), false),
                ("https://github.com/o/r/issues/8".into(), true),
            ]
        );
        assert_eq!(
            design_oos_priority_map(
                mapped,
                two_blocks,
                Some(&["7".into(), "8".into()]),
                Some("ISSUE_1_FAILED=true\n"),
            ),
            [] as [(std::string::String, bool); 0]
        );
        assert_eq!(
            design_oos_priority_map(
                mapped,
                two_blocks,
                Some(&["7".into(), "8".into()]),
                Some("ISSUE_02_URL=https://github.com/o/r/issues/8\n"),
            ),
            [] as [(std::string::String, bool); 0]
        );
    }

    #[test]
    fn priority_mapping_falls_back_to_positional_sentinels() {
        let two_blocks = concat!(
            "### OOS_1: docs\n- **Focus area**: documentation\n\n",
            "### OOS_2: regression\n- **Focus area**: regression\n",
        );
        let positional = concat!(
            "OOS_FILE_MAP\t1\thttps://github.com/o/r/issues/7\n",
            "OOS_FILE_MAP\t2\thttps://github.com/o/r/issues/8\n",
        );
        assert_eq!(
            design_oos_priority_map(positional, two_blocks, None, None),
            vec![
                ("https://github.com/o/r/issues/7".into(), false),
                ("https://github.com/o/r/issues/8".into(), true),
            ]
        );
        assert_eq!(
            design_oos_priority_map(
                concat!(
                    "OOS_FILE_MAP\t01\thttps://github.com/o/r/issues/70\n",
                    "OOS_FILE_MAP\t1\thttps://github.com/o/r/issues/7\textra\n",
                    "OOS_FILE_MAP\t2\thttps://github.com/o/r/issues/8\n",
                ),
                two_blocks,
                None,
                None,
            ),
            vec![
                ("https://github.com/o/r/issues/7".into(), false),
                ("https://github.com/o/r/issues/8".into(), true),
            ]
        );

        let single = "### OOS_1: correctness\n- **Focus area**: correctness\n";
        assert_eq!(
            design_oos_priority_map("https://github.com/o/r/issues/1\n", single, None, None,),
            vec![("https://github.com/o/r/issues/1".into(), true)]
        );
        assert_eq!(
            design_oos_priority_map("", single, None, None),
            [] as [(std::string::String, bool); 0]
        );
        assert_eq!(
            design_oos_priority_map("https://github.com/o/r/issues/1\n", "", None, None,),
            [] as [(std::string::String, bool); 0]
        );
        assert_eq!(
            design_oos_priority_map("https://github.com/o/r/issues/1\n", two_blocks, None, None,),
            [] as [(std::string::String, bool); 0]
        );
        assert_eq!(
            design_oos_priority_map(
                concat!(
                    "https://github.com/o/r/issues/1\n",
                    "https://github.com/o/r/issues/2\n",
                ),
                two_blocks,
                None,
                None,
            ),
            vec![
                ("https://github.com/o/r/issues/1".into(), false),
                ("https://github.com/o/r/issues/2".into(), true),
            ]
        );
    }

    #[test]
    fn a_quoted_receipt_leaves_the_design_record_unfiled() {
        let quoted = "### OOS_1: a\n- **Description**: d\n```\n- **Filed URL**: https://github.com/o/r/issues/1\n```\n";
        assert_eq!(super::design_oos_unfiled(quoted), quoted);
        let filed = "### OOS_1: a\n- **Filed URL**: https://github.com/o/r/issues/1\n";
        assert_eq!(super::design_oos_unfiled(filed), "");
    }

    #[test]
    fn a_quoted_tally_never_promotes_a_rejected_pool_record() {
        let pool = "### OOS_1: a\nVote tally: Result=accepted Fileable=true\n\
                    Vote tally: Result=rejected Fileable=false\n";
        assert_eq!(super::design_oos_promote_pool("", pool), "");
        let accepted = "### OOS_1: a\nVote tally: Result=accepted Fileable=true\n";
        assert_eq!(super::design_oos_promote_pool("", accepted), accepted);
    }

    /// Cap `count` ordinary items at `cap` the way preparation does.
    fn capped(count: usize, cap: usize) -> (Vec<String>, String, String) {
        let accepted = (1..=count)
            .map(|n| format!("### OOS_{n}: item {n}\n- **Description**: d{n}\n"))
            .collect::<Vec<_>>()
            .join("\n");
        let combined = crate::apply_issue_cap(&accepted, cap)
            .expect("cap")
            .unwrap_or_else(|| accepted.clone());
        let order = (1..=count).map(|n| n.to_string()).collect();
        (order, accepted, combined)
    }

    #[test]
    fn a_failed_rollup_annotates_none_of_its_members() {
        let (order, accepted, combined) = capped(2, 1);
        let output = parse_design_oos_issue_output(concat!(
            "ISSUE_1_URL=https://github.com/o/r/issues/7\n",
            "ISSUE_1_FAILED=true\nISSUES_FAILED=1\n",
        ));
        let annotated = design_oos_annotate(&order, &accepted, &combined, &output);
        assert_eq!(annotated.accepted, accepted);
        assert_eq!(annotated.map_lines, Vec::<String>::new());
    }

    #[test]
    fn a_partial_rollup_annotates_every_member() {
        let (order, accepted, combined) = capped(5, 3);
        let url = |n: usize| format!("https://github.com/o/r/issues/{n}");
        let stdout = (1..=3)
            .map(|n| format!("ISSUE_{n}_URL={}\n", url(n)))
            .collect::<Vec<_>>()
            .concat();
        let output = parse_design_oos_issue_output(&stdout);
        let annotated = design_oos_annotate(&order, &accepted, &combined, &output);
        assert_eq!(
            annotated.map_lines,
            [(1, 1), (2, 2), (3, 3), (4, 3), (5, 3)]
                .map(|(item, issue)| format!("OOS_FILE_MAP\t{item}\t{}", url(issue)))
        );
        assert_eq!(super::design_oos_unfiled(&annotated.accepted), "");

        let failed = parse_design_oos_issue_output(&format!("{stdout}ISSUE_3_FAILED=true\n"));
        let annotated = design_oos_annotate(&order, &accepted, &combined, &failed);
        assert_eq!(annotated.map_lines.len(), 2);
        let left = super::design_oos_unfiled(&annotated.accepted);
        assert!(left.starts_with("### OOS_3:") && left.contains("### OOS_5:"));
    }

    #[test]
    fn a_later_ordinary_duplicate_keeps_the_high_risk_verdict() {
        let combined = concat!(
            "### OOS_1: A\n- **Description**: d\n- **focus-area**: correctness\n\n",
            "### OOS_2: B\n- **Description**: e\n",
        );
        let order = ["1".to_owned(), "2".to_owned()];
        let url = "https://github.com/o/r/issues/10";
        let sentinel = format!("OOS_FILE_MAP\t1\t{url}\nOOS_FILE_MAP\t2\t{url}\n");
        let stdout = format!("ISSUE_1_URL={url}\nISSUE_2_DUPLICATE_OF_URL={url}\n");
        for stdout in [Some(stdout.as_str()), None] {
            assert_eq!(
                design_oos_priority_map(&sentinel, combined, Some(&order), stdout),
                [(url.to_owned(), true)]
            );
        }
    }
}
