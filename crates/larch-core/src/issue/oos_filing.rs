//! Composition for the post-ship accepted-OOS filer.
//!
//! `oos file` turns the run's accepted-OOS artifacts into public issues. Every
//! decision it makes about *what* to file — which blocks are still pending,
//! which already carry a filed URL, which stable identity a filed issue binds
//! to, and what the sentinel and run-log records say afterwards — is decided
//! here, against text, so the driver in `larch-cli` is left with the effects.
//!
//! Identity is the load-bearing part. A run that is interrupted mid-batch must
//! resume without refiling, and the only durable link between an accepted block
//! and the issue it became is its stable id: the block's own `OOS_<n>` heading
//! scoped by the artifact it came from, or a digest of its normalized text when
//! it has no canonical heading. Combining and capping can fold several source
//! blocks into one filed issue, so a filed issue records every source id it
//! absorbed rather than only the first.
//!
//! Ports the composition half of Python `larch.issue.oos_filer`.

use std::collections::{BTreeSet, HashMap, HashSet};

use regex::Regex;
use sha2::{Digest as _, Sha256};
use std::sync::LazyLock;

use super::oos_batch::{normalize_title, sanitize_public_text};
use super::oos_priority::is_high_risk_oos_block;
use super::oos_record::{
    BlockBoundary, OosItemKind, filed_url_fields, is_oos_eligible_block, is_security_block_text,
    normalize_oos_block_header, oos_block_identity, parse_canonical_heading, parse_oos_blocks,
};
use crate::redaction::redact;
use crate::text::ensure_ascii_json;

/// The artifact stem the legacy unscoped stable ids were minted from.
pub const LEGACY_PRIMARY_OOS_SOURCE: &str = "oos-accepted-main-agent";
/// The line that marks a synthetic record of recovered filing evidence.
const RECOVERY_DESCRIPTION: &str =
    "- **Description**: Recovered already filed OOS disposition from prior sentinel evidence.";
/// Prefix of the placeholder a carve-out run records instead of an issue URL.
const PLACEHOLDER_PREFIX: &str = "skipped://";
/// Footer a body part carries when the remainder continues in a later issue.
const BODY_PART_FOOTER: &str = "\n\n*[Continued in a follow-up issue.]*";
/// Header every continuation body part opens with.
const BODY_PART_HEADER: &str = "\n\n*[Continuation of a prior out-of-scope issue.]*\n\n";

static GITHUB_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https://[^\s|)]+/issues/[0-9]+").expect("github issue url expression")
});
static STABLE_ID_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*-[ \t]+\*\*Stable ID\*\*:[ \t]*(\S+)").expect("stable id expression")
});
static TITLE_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*-[ \t]+\*\*Title\*\*:[ \t]*(.+)$").expect("title line expression")
});
static SENTINEL_ROW_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\|[ \t]*(.*?)[ \t]*\|[ \t]*#[0-9]+[ \t]*\|[ \t]*(https://[^|]+/issues/[0-9]+)[ \t]*\|",
    )
    .expect("sentinel table expression")
});
static BARE_ITEM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[^:]+:)?((?:OOS|FINDING)_[0-9]+)$").expect("bare item expression")
});
/// One exact issue URL, its scheme and host captured, or a carve-out placeholder.
static ISSUE_IDENTITY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(https://[A-Za-z0-9.-]+/)[A-Za-z0-9-]+/[A-Za-z0-9._-]+/issues/[0-9]+|skipped://oos/[0-9]+)$",
    )
    .expect("issue identity expression")
});
/// Any value a run-log row holds as its filed URL, scrubbed or not.
static ROW_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^- \*\*Filed URL\*\*: (.+)$").expect("row url expression"));
/// The stable ids this module mints, scoped or not, with a body-part suffix.
static MINTED_STABLE_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:oos-accepted-[a-z-]+:)?(?:(?:OOS|FINDING)_[0-9]+|[0-9a-f]{16})(?::part[0-9]+)?$",
    )
    .expect("minted stable id expression")
});
/// One accepted, still-unfiled OOS block from the run's input artifacts.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AcceptedBlock {
    /// The block's heading title, as written.
    pub title: String,
    /// Every byte of the block, heading included.
    pub body: String,
    /// The block's durable identity across retries.
    pub stable_id: String,
    /// The ids of the identical records this one block stands for.
    pub merged_stable_ids: Vec<String>,
    /// Whether the block needs the high-risk OOS label.
    pub priority: bool,
}

impl AcceptedBlock {
    /// Every source id this block answers for, its own first.
    #[must_use]
    pub fn source_stable_ids(&self) -> Vec<String> {
        std::iter::once(&self.stable_id)
            .chain(&self.merged_stable_ids)
            .filter(|id| !id.is_empty())
            .cloned()
            .collect()
    }
}

/// One issue this run either filed or found already filed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FiledIssue {
    /// The issue title, as filed.
    pub title: String,
    /// The issue URL, or a `skipped://` placeholder under a carve-out.
    pub url: String,
    /// Whether the URL was recovered rather than created by this pass.
    pub duplicate: bool,
    /// The primary stable id this issue binds to.
    pub stable_id: String,
    /// Every source stable id this issue absorbed, first one primary.
    pub source_stable_ids: Vec<String>,
    /// Whether the issue carries the high-risk OOS label.
    pub priority: bool,
}

impl FiledIssue {
    /// Build one recovered record, which is always a duplicate by definition.
    fn recovered(title: String, url: String, source_stable_ids: Vec<String>) -> Self {
        Self {
            title,
            url,
            duplicate: true,
            stable_id: source_stable_ids.first().cloned().unwrap_or_default(),
            source_stable_ids,
            priority: false,
        }
    }
}

/// Return the `OOS_<n>` suffix of a stable id, dropping any source scope.
#[must_use]
pub fn bare_oos_item_suffix(stable_id: &str) -> Option<String> {
    BARE_ITEM_RE
        .captures(stable_id)
        .map(|captures| captures[1].to_owned())
}

/// Split a stable id into its source scope, which is empty when unscoped.
fn stable_id_source(stable_id: &str) -> &str {
    stable_id.rsplit_once(':').map_or("", |(source, _)| source)
}

/// Mint the durable identity for one accepted block.
///
/// A canonical `### OOS_<n>:` heading is the identity when the block has one,
/// because it survives rewording. Only a block without one falls back to a
/// digest, which changes whenever the text does.
#[must_use]
pub fn stable_identifier(title: &str, body: &str, source_key: &str) -> String {
    let heading = body
        .lines()
        .filter_map(parse_canonical_heading)
        .find(|heading| heading.kind == OosItemKind::Oos);
    let bare = if let Some(heading) = heading {
        heading.item_id
    } else {
        let normalized = normalize_title(&format!("{title}\n{body}")).to_lowercase();
        let digest = Sha256::digest(normalized.as_bytes());
        crate::hex_lower(&digest)[..16].to_owned()
    };
    if source_key.is_empty() {
        bare
    } else {
        format!("{source_key}:{bare}")
    }
}

/// Flatten one untrusted title the way match comparisons read it.
#[must_use]
pub fn normalized_title(text: &str) -> String {
    normalize_title(text).to_lowercase()
}

/// Report whether a filed issue is the one that owns `stable_id`.
///
/// The scopes deliberately bridge: a block minted before artifact scoping
/// existed carries a bare `OOS_<n>`, and the primary main-agent artifact is the
/// only source that may claim one, so a rerun does not refile it.
#[must_use]
pub fn issue_covers_stable_id(issue: &FiledIssue, stable_id: &str) -> bool {
    if stable_id.is_empty() {
        return false;
    }
    if issue.stable_id == stable_id || issue.source_stable_ids.iter().any(|id| id == stable_id) {
        return true;
    }
    let block_suffix = bare_oos_item_suffix(stable_id);
    if let Some(suffix) = block_suffix.as_deref()
        && issue.source_stable_ids.iter().any(|id| id == suffix)
    {
        let block_source = stable_id_source(stable_id);
        if block_source.is_empty() || block_source == LEGACY_PRIMARY_OOS_SOURCE {
            return true;
        }
    }
    let issue_suffix = bare_oos_item_suffix(&issue.stable_id);
    if issue_suffix.is_none() || issue_suffix != block_suffix {
        return false;
    }
    let issue_source = stable_id_source(&issue.stable_id);
    let block_source = stable_id_source(stable_id);
    match (issue_source.is_empty(), block_source.is_empty()) {
        (false, false) => issue_source == block_source,
        (true, false) => block_source == LEGACY_PRIMARY_OOS_SOURCE,
        (false, true) => issue_source == LEGACY_PRIMARY_OOS_SOURCE,
        (true, true) => true,
    }
}

/// Report whether a block's own text already records this filed URL.
fn block_has_filed_url(block: &AcceptedBlock, url: &str) -> bool {
    !url.is_empty()
        && filed_url_fields(&block.body)
            .iter()
            .any(|field| field == url)
}

/// One accepted-OOS input artifact: its stem and its text.
pub struct AcceptedSource<'a> {
    /// The file stem, which scopes every stable id minted from this artifact.
    pub source_key: &'a str,
    /// The artifact's full text.
    pub text: &'a str,
}

/// Return every stable id one accepted record answers for.
///
/// A synthetic recovery record is renumbered, so it answers for the ids it
/// records and not for its heading. It may record none.
fn record_stable_ids(title: &str, body: &str, source_key: &str) -> Vec<String> {
    recovered_stable_ids(body).unwrap_or_else(|| vec![stable_identifier(title, body, source_key)])
}

/// Return the ids a synthetic recovery record names, or `None` for any other.
///
/// Prose can quote the recovery description, so only a record that is exactly
/// what [`recovery_fields`] renders for its one filed URL and its ids is one.
fn recovered_stable_ids(body: &str) -> Option<Vec<String>> {
    let (_heading, fields) = body.split_once('\n')?;
    let [url] = <[String; 1]>::try_from(filed_url_fields(body)).ok()?;
    let ids = stable_id_lines(fields);
    (fields.trim_end() == recovery_fields(&url, &ids)).then_some(ids)
}

/// Render the fields of one synthetic recovery record.
fn recovery_fields(url: &str, stable_ids: &[String]) -> String {
    let mut lines = vec![
        RECOVERY_DESCRIPTION.to_owned(),
        format!("- **Filed URL**: {url}"),
    ];
    lines.extend(stable_ids.iter().map(|id| format!("- **Stable ID**: {id}")));
    lines.push("- **Phase**: implement".to_owned());
    lines.join("\n")
}

/// Return the value of every `Stable ID` line of `text`.
fn stable_id_lines(text: &str) -> Vec<String> {
    STABLE_ID_LINE_RE
        .captures_iter(text)
        .map(|captures| captures[1].to_owned())
        .collect()
}

/// Return the stable ids of the records the artifacts hold, filed ones too.
///
/// With `private_only`, only the security-routed records count.
#[must_use]
pub fn accepted_stable_ids(sources: &[AcceptedSource<'_>], private_only: bool) -> BTreeSet<String> {
    sources
        .iter()
        .flat_map(|source| {
            parse_oos_blocks(source.text, BlockBoundary::ItemHeading)
                .into_iter()
                .map(|item| (item.title, item.block.trim_end().to_owned()))
                .filter(|(_title, body)| !private_only || is_security_block_text(body))
                .flat_map(|(title, body)| record_stable_ids(&title, &body, source.source_key))
        })
        .collect()
}

/// Return the stable id of every record heading in the artifacts, fenced or not.
///
/// This reads an artifact whose records can't be told apart.
#[must_use]
pub fn heading_stable_ids(sources: &[AcceptedSource<'_>]) -> BTreeSet<String> {
    sources
        .iter()
        .flat_map(|source| {
            source
                .text
                .lines()
                .filter_map(parse_canonical_heading)
                .map(|heading| format!("{}:{}", source.source_key, heading.item_id))
        })
        .collect()
}

/// Split the run's accepted-OOS artifacts into pending blocks, filed URLs, and
/// private records.
///
/// Security blocks never reach public filing: each one without a filing receipt
/// comes back in the third list, for the caller to keep privately. A block that already records a
/// `Filed URL` is reported as filed rather than pending, and its priority is
/// still carried onto whichever duplicate-titled block remains pending, so a
/// high-risk item does not lose its label by being restated. Pending blocks
/// collapse only when their whole content is identical, and the survivor keeps
/// every source id.
#[must_use]
pub fn working_batch(
    sources: &[AcceptedSource<'_>],
) -> (Vec<AcceptedBlock>, Vec<FiledIssue>, Vec<String>) {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut pending_priority: HashMap<String, bool> = HashMap::new();
    let mut blocks: Vec<AcceptedBlock> = Vec::new();
    let mut already: Vec<FiledIssue> = Vec::new();
    let mut private: Vec<String> = Vec::new();
    for source in sources {
        for item in parse_oos_blocks(source.text, BlockBoundary::ItemHeading) {
            let body = item.block.trim_end().to_owned();
            if is_security_block_text(&body) {
                if is_oos_eligible_block(&item) && filed_url_fields(&body).is_empty() {
                    private.push(body);
                }
                continue;
            }
            if item.kind != OosItemKind::Oos {
                continue;
            }
            let normalized = normalized_title(&item.title);
            let ids = record_stable_ids(&item.title, &body, source.source_key);
            let stable_id = ids.first().cloned().unwrap_or_default();
            let item_priority = is_high_risk_oos_block(&body);
            let filed = filed_url_fields(&body);
            if !filed.is_empty() {
                let mut pending = blocks
                    .iter_mut()
                    .filter(|block| normalized_title(&block.title) == normalized)
                    .peekable();
                if pending.peek().is_none() {
                    *pending_priority.entry(normalized.clone()).or_insert(false) |= item_priority;
                }
                pending.for_each(|block| block.priority |= item_priority);
                already.extend(filed.into_iter().map(|url| FiledIssue {
                    title: item.title.clone(),
                    url,
                    duplicate: true,
                    stable_id: stable_id.clone(),
                    source_stable_ids: ids.clone(),
                    priority: item_priority,
                }));
                continue;
            }
            let identity = oos_block_identity(&body);
            if let Some(&index) = seen.get(&identity) {
                let block: &mut AcceptedBlock = &mut blocks[index];
                block.priority |= item_priority;
                if !block.source_stable_ids().contains(&stable_id) {
                    block.merged_stable_ids.push(stable_id);
                }
                continue;
            }
            seen.insert(identity, blocks.len());
            let priority = item_priority || pending_priority.remove(&normalized).unwrap_or(false);
            blocks.push(AcceptedBlock {
                title: item.title.clone(),
                body,
                stable_id,
                merged_stable_ids: Vec::new(),
                priority,
            });
        }
    }
    (blocks, already, private)
}

/// Render the pending batch as one renumbered document.
#[must_use]
pub fn render_blocks(blocks: &[AcceptedBlock]) -> String {
    let rendered: Vec<String> = blocks
        .iter()
        .enumerate()
        .map(|(index, block)| {
            let seq = u64::try_from(index + 1).unwrap_or(u64::MAX);
            normalize_oos_block_header(seq, &block.body)
        })
        .collect();
    if rendered.is_empty() {
        return String::new();
    }
    let joined = rendered.join("\n\n");
    format!("{}\n", joined.trim_end())
}

/// Count the OOS blocks one composed document carries.
#[must_use]
pub fn combined_block_count(text: &str) -> usize {
    combined_oos_blocks(text).len()
}

/// Return the OOS blocks of one composed document, in order.
#[must_use]
pub fn combined_oos_blocks(text: &str) -> Vec<String> {
    parse_oos_blocks(text, BlockBoundary::ItemHeading)
        .into_iter()
        .filter(|block| block.kind == OosItemKind::Oos)
        .map(|block| block.block)
        .collect()
}

/// Recover every filed issue the sentinel already records.
#[must_use]
pub fn sentinel_urls(text: &str) -> Vec<FiledIssue> {
    let mut stable_by_url: HashMap<String, Vec<String>> = HashMap::new();
    let mut title_by_url: HashMap<String, String> = HashMap::new();
    let mut current_stable_ids: Vec<String> = Vec::new();
    let mut current_title = String::new();
    for line in text.lines() {
        if let Some(captures) = STABLE_ID_LINE_RE.captures(line) {
            current_stable_ids.push(captures[1].to_owned());
            continue;
        }
        if let Some(captures) = TITLE_LINE_RE.captures(line) {
            captures[1].trim().clone_into(&mut current_title);
            current_stable_ids.clear();
            continue;
        }
        if let Some(url) = filed_url_fields(line).pop() {
            let _replaced =
                stable_by_url.insert(url.clone(), std::mem::take(&mut current_stable_ids));
            let _titled = title_by_url.insert(url, current_title.clone());
            continue;
        }
        if let Some(captures) = SENTINEL_ROW_RE.captures(line) {
            let title = captures[1].trim();
            let url = captures[2].trim();
            if !title.starts_with("OOS title") {
                let _inserted = title_by_url
                    .entry(url.to_owned())
                    .or_insert_with(|| title.to_owned());
            }
        }
    }
    let issues: Vec<FiledIssue> = GITHUB_URL_RE
        .find_iter(text)
        .map(|found| {
            let url = found.as_str();
            let title = title_by_url
                .get(url)
                .filter(|title| !title.is_empty())
                .cloned()
                .unwrap_or_else(|| "Recovered OOS disposition".to_owned());
            FiledIssue::recovered(
                title,
                url.to_owned(),
                stable_by_url.get(url).cloned().unwrap_or_default(),
            )
        })
        .collect();
    dedupe_filed(issues)
}

/// Recover every filed issue the run-log OOS batch already records.
#[must_use]
pub fn ndjson_filed_evidence(text: &str) -> Vec<FiledIssue> {
    let mut issues: Vec<FiledIssue> = Vec::new();
    for raw in text.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        let Ok(serde_json::Value::Object(record)) = serde_json::from_str(raw) else {
            continue;
        };
        let body = record
            .get("body")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let mut urls = filed_url_fields(body);
        if urls.is_empty() {
            urls = GITHUB_URL_RE
                .find_iter(body)
                .map(|found| found.as_str().to_owned())
                .collect();
        }
        let title = TITLE_LINE_RE.captures(body).map_or_else(
            || "Recovered OOS disposition".to_owned(),
            |captures| captures[1].trim().to_owned(),
        );
        let stable_ids = stable_id_lines(body);
        issues.extend(urls.into_iter().map(|url| FiledIssue {
            title: title.clone(),
            url,
            duplicate: true,
            stable_id: stable_ids.first().cloned().unwrap_or_default(),
            source_stable_ids: stable_ids.clone(),
            priority: false,
        }));
    }
    dedupe_filed(issues)
}

/// Keep one record for each URL, in first-seen order.
///
/// The survivor answers for every source id any record of that URL names, and is
/// high-risk when one of them is.
#[must_use]
pub fn dedupe_filed(filed: Vec<FiledIssue>) -> Vec<FiledIssue> {
    let mut index_by_url: HashMap<String, usize> = HashMap::new();
    let mut kept: Vec<FiledIssue> = Vec::new();
    for issue in filed {
        let Some(&index) = index_by_url.get(&issue.url) else {
            index_by_url.insert(issue.url.clone(), kept.len());
            kept.push(issue);
            continue;
        };
        let first = &mut kept[index];
        let mut ids = recorded_stable_ids(first);
        for id in recorded_stable_ids(&issue) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if first.stable_id.is_empty() {
            first.stable_id = ids.first().cloned().unwrap_or_default();
        }
        first.source_stable_ids = ids;
        first.priority |= issue.priority;
    }
    kept
}

/// Report whether a filed issue owns any id this block stands for.
fn covers_block(issue: &FiledIssue, block: &AcceptedBlock) -> bool {
    block
        .source_stable_ids()
        .iter()
        .any(|id| issue_covers_stable_id(issue, id))
}

/// Report whether one recovered issue is the one this block became.
///
/// A title binds only evidence that records no source id: recorded ids say
/// exactly which records the issue stands for.
fn issue_matches_block(issue: &FiledIssue, block: &AcceptedBlock, allow_title_match: bool) -> bool {
    if covers_block(issue, block) || block_has_filed_url(block, &issue.url) {
        return true;
    }
    allow_title_match
        && recorded_stable_ids(issue).is_empty()
        && normalized_title(&issue.title) == normalized_title(&block.title)
}

/// Split pending blocks into the ones still to file and the ones already filed.
///
/// A title match is only allowed when the batch holds exactly one block with
/// that title: two same-titled blocks would otherwise both bind to whichever
/// issue was recovered first, leaving the second silently unfiled.
#[must_use]
pub fn split_persisted_matches(
    blocks: &[AcceptedBlock],
    persisted: &[FiledIssue],
) -> (Vec<AcceptedBlock>, Vec<FiledIssue>) {
    let mut title_counts: HashMap<String, usize> = HashMap::new();
    for block in blocks {
        *title_counts
            .entry(normalized_title(&block.title))
            .or_insert(0) += 1;
    }
    let mut remaining: Vec<AcceptedBlock> = Vec::new();
    let mut matched: Vec<FiledIssue> = Vec::new();
    let mut used_urls: HashSet<String> = HashSet::new();
    for block in blocks {
        let allow_title_match =
            title_counts.get(&normalized_title(&block.title)).copied() == Some(1);
        let found = persisted.iter().find(|issue| {
            (!used_urls.contains(&issue.url) || covers_block(issue, block))
                && issue_matches_block(issue, block, allow_title_match)
        });
        match found {
            Some(issue) => {
                let _inserted = used_urls.insert(issue.url.clone());
                matched.push(issue.clone());
            }
            None => remaining.push(block.clone()),
        }
    }
    (remaining, matched)
}

/// Render recovered issues as a synthetic accepted-OOS artifact.
///
/// Sentinel evidence outlives the artifacts it came from, so a resumed run in
/// a pruned session directory still has blocks to bind its recovered URLs to.
/// Evidence that names no source id stays without one: an invented id could
/// cover a record that was lost.
#[must_use]
pub fn render_recovery_evidence(filed: &[FiledIssue]) -> String {
    filed
        .iter()
        .enumerate()
        .map(|(offset, issue)| {
            let index = offset + 1;
            let title = if issue.title.is_empty() || issue.title == "Recovered OOS disposition" {
                format!("Recovered OOS disposition {index}")
            } else {
                issue.title.clone()
            };
            let fields = recovery_fields(&issue.url, &recorded_stable_ids(issue));
            format!("### OOS_{index}: {title}\n{fields}\n")
        })
        .collect::<Vec<String>>()
        .join("\n")
}

/// Wrap one sanitized OOS body in the public issue template.
#[must_use]
pub fn wrap_oos_body(body: &str, reviewer: &str, phase: &str, vote: &str) -> String {
    let reviewer = if reviewer.is_empty() { "N/A" } else { reviewer };
    let phase = if phase.is_empty() { "implement" } else { phase };
    let vote = if vote.is_empty() { "N/A" } else { vote };
    format!(
        "## Out-of-Scope Observation\n\n\
         **Surfaced by**: {reviewer}\n\
         **Phase**: {phase}\n\
         **Vote tally**: {vote}\n\n\
         ## Description\n\n\
         {body}\n\n\
         ---\n\
         *This issue was automatically created by the larch `/implement` workflow from an out-of-scope observation surfaced during the workflow.*\n",
        body = body.trim_end(),
    )
}

/// Truncate to at most `max_bytes`, never splitting a UTF-8 character.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Split one body into GitHub-sized parts, each labelled as a continuation.
#[must_use]
pub fn split_to_github_limit(body: &str, limit: usize) -> Vec<String> {
    if body.len() <= limit {
        return vec![body.to_owned()];
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut remaining = body;
    while !remaining.is_empty() {
        let header = if chunks.is_empty() {
            ""
        } else {
            BODY_PART_HEADER
        };
        if !chunks.is_empty() && remaining.len() + header.len() <= limit {
            chunks.push(format!("{header}{remaining}"));
            break;
        }
        let footer_budget = BODY_PART_FOOTER.len();
        let max_content = limit.saturating_sub(header.len() + footer_budget);
        let content = truncate_utf8(remaining, max_content);
        // A limit too small for even one character would loop forever; the
        // whole remainder is published in one part instead of never finishing.
        if content.is_empty() {
            chunks.push(format!("{header}{remaining}"));
            break;
        }
        remaining = &remaining[content.len()..];
        let footer = if remaining.is_empty() {
            ""
        } else {
            BODY_PART_FOOTER
        };
        chunks.push(format!("{header}{content}{footer}"));
    }
    chunks
}

/// Return the stable ids one filed issue records, primary first.
fn recorded_stable_ids(issue: &FiledIssue) -> Vec<String> {
    if issue.source_stable_ids.is_empty() {
        if issue.stable_id.is_empty() {
            Vec::new()
        } else {
            vec![issue.stable_id.clone()]
        }
    } else {
        issue.source_stable_ids.clone()
    }
}

/// Render the run's filing sentinel.
#[must_use]
pub fn render_sentinel(filed: &[FiledIssue]) -> String {
    let mut lines: Vec<String> = vec![
        "| OOS title | Issue | URL |".to_owned(),
        "|---|---|---|".to_owned(),
    ];
    for issue in filed {
        let number = issue.url.rsplit('/').next().unwrap_or_default();
        lines.push(format!("| {} | #{number} | {} |", issue.title, issue.url));
    }
    lines.push(String::new());
    for issue in filed {
        lines.push(format!("- **Title**: {}", issue.title));
        lines.extend(
            recorded_stable_ids(issue)
                .into_iter()
                .map(|stable_id| format!("- **Stable ID**: {stable_id}")),
        );
        lines.push(format!("- **Filed URL**: {}", issue.url));
    }
    lines.push(format!("- **Filed**: {}", filed.len()));
    format!("{}\n", lines.join("\n"))
}

/// Render a record field that holds an identity rather than prose.
///
/// Redaction is for prose: it rewrites a repository or a digest that only looks
/// like an account or a phone number. A value that is not the exact identity it
/// claims to be, that the secret scrub would change, or whose host is not public
/// is scrubbed like any other text.
fn identity_field(value: &str) -> String {
    let identity = ISSUE_IDENTITY_RE.captures(value).map_or_else(
        || MINTED_STABLE_ID_RE.is_match(value),
        |captures| {
            captures
                .get(1)
                .is_none_or(|host| sanitize_public_text(host.as_str()).trim_end() == host.as_str())
        },
    );
    if identity && redact(value).text() == value {
        value.to_owned()
    } else {
        sanitize_public_text(value).trim_end().to_owned()
    }
}

/// Render the run-log OOS batch, one NDJSON record per filed issue.
///
/// The prose of each record is sanitized; its URL and stable ids stay exact.
#[must_use]
pub fn render_oos_ndjson(filed: &[FiledIssue], status: &str) -> String {
    if filed.is_empty() {
        return String::new();
    }
    let records: Vec<String> = filed
        .iter()
        .map(|issue| {
            let stable_lines = recorded_stable_ids(issue).into_iter().fold(
                String::new(),
                |mut rendered, stable_id| {
                    rendered.push_str("\n- **Stable ID**: ");
                    rendered.push_str(&identity_field(&stable_id));
                    rendered
                },
            );
            let body = format!(
                "## Accepted / Out-of-Scope Observations\n\n- **Disposition**: {status}\n- **Filed URL**: {url}\n- **Title**: {title}{stable_lines}\n",
                url = identity_field(&issue.url),
                title = sanitize_public_text(&issue.title).trim_end(),
            );
            // The batch reader is byte oriented and the record shape is a
            // published contract: the four keys keep their written order and
            // every non-ASCII scalar stays escaped, as `json.dumps` emitted it.
            let encoded = serde_json::Value::String(body).to_string();
            ensure_ascii_json(&format!(
                "{{\"phase\":\"implement\",\"step\":\"9a.1\",\"category\":\"OOS\",\"body\":{encoded}}}"
            ))
        })
        .collect();
    format!("{}\n", records.join("\n"))
}

/// Return the issues whose evidence the run-log OOS batch does not hold yet.
///
/// An issue needs a row when no row names its URL, or when it answers for a
/// source id those rows don't record. Carve-out placeholders are numbered anew
/// in each pass, so only their ids identify them.
#[must_use]
pub fn unrecorded_issues(batch: &str, filed: &[FiledIssue]) -> Vec<FiledIssue> {
    let row_key = |url: &str| {
        if url.starts_with(PLACEHOLDER_PREFIX) {
            PLACEHOLDER_PREFIX.to_owned()
        } else {
            url.to_owned()
        }
    };
    let mut recorded: HashMap<String, HashSet<String>> = HashMap::new();
    for issue in ndjson_filed_evidence(batch) {
        let ids = recorded_stable_ids(&issue);
        recorded.entry(issue.url).or_default().extend(ids);
    }
    for line in batch.lines() {
        let Ok(serde_json::Value::Object(record)) = serde_json::from_str(line) else {
            continue;
        };
        let Some(body) = record.get("body").and_then(serde_json::Value::as_str) else {
            continue;
        };
        for captures in ROW_URL_RE.captures_iter(body) {
            recorded
                .entry(row_key(&captures[1]))
                .or_default()
                .extend(stable_id_lines(body));
        }
    }
    filed
        .iter()
        .filter(|issue| {
            recorded
                .get(&row_key(&identity_field(&issue.url)))
                .is_none_or(|ids| {
                    recorded_stable_ids(issue)
                        .iter()
                        .any(|id| !ids.contains(&identity_field(id)))
                })
        })
        .cloned()
        .collect()
}

/// Report whether a filed record is a live issue rather than a carve-out stub.
fn is_real(issue: &FiledIssue) -> bool {
    !issue.url.starts_with(PLACEHOLDER_PREFIX)
}

/// Collect the filed URLs that must carry the high-risk OOS label.
///
/// An issue is high-risk when its own record says so or when a source id it
/// records belongs to a high-risk block. A title binds only a record that names
/// no source id: an ordinary issue must not take the label of a namesake.
#[must_use]
pub fn priority_urls(filed: &[FiledIssue], blocks: &[AcceptedBlock]) -> BTreeSet<String> {
    filed
        .iter()
        .filter(|issue| is_real(issue))
        .filter(|issue| {
            issue.priority
                || blocks
                    .iter()
                    .filter(|block| block.priority || is_high_risk_oos_block(&block.body))
                    .any(|block| issue_matches_block(issue, block, true))
        })
        .map(|issue| issue.url.clone())
        .collect()
}

/// Matches the identity value of one record field inside a rendered NDJSON row.
static IDENTITY_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"- \*\*(?:Filed URL|Stable ID)\*\*: ([A-Za-z0-9._:/-]+)")
        .expect("identity field expression")
});

/// Redact one run-log OOS batch payload, keeping each exact record identity.
///
/// `redact` owns the scrub. A URL or a stable id that is exactly what its field
/// claims and carries no secret is held out of it, because the scrub rewrites a
/// repository name that only looks like an account. Every other byte is redacted.
#[must_use]
pub fn redact_oos_batch(raw: &str, redact: impl Fn(&str) -> String) -> String {
    let mut held: Vec<&str> = Vec::new();
    let mut masked = String::with_capacity(raw.len());
    let mut from = 0;
    let marker = |index: usize| format!("skipped://oos/held-{index}-");
    for captures in IDENTITY_FIELD_RE.captures_iter(raw) {
        let Some(value) = captures.get(1) else {
            continue;
        };
        if identity_field(value.as_str()) != value.as_str() {
            continue;
        }
        masked.push_str(&raw[from..value.start()]);
        masked.push_str(&marker(held.len()));
        held.push(value.as_str());
        from = value.end();
    }
    if held.is_empty() || raw.contains("skipped://oos/held-") {
        return redact(raw);
    }
    masked.push_str(&raw[from..]);
    held.iter()
        .enumerate()
        .fold(redact(&masked), |text, (index, value)| {
            text.replace(&marker(index), value)
        })
}

#[cfg(test)]
mod tests {
    use super::{
        AcceptedBlock, AcceptedSource, FiledIssue, bare_oos_item_suffix, combined_block_count,
        dedupe_filed, issue_covers_stable_id, ndjson_filed_evidence, priority_urls,
        redact_oos_batch, render_blocks, render_oos_ndjson, render_recovery_evidence,
        render_sentinel, sentinel_urls, split_persisted_matches, split_to_github_limit,
        stable_identifier, unrecorded_issues, working_batch, wrap_oos_body,
    };
    fn block(title: &str, stable_id: &str) -> AcceptedBlock {
        AcceptedBlock {
            title: title.to_owned(),
            body: format!("### OOS_1: {title}\n- **Description**: d\n"),
            stable_id: stable_id.to_owned(),
            merged_stable_ids: Vec::new(),
            priority: false,
        }
    }

    #[test]
    fn working_batch_collapses_only_identical_content() {
        let same = "### OOS_1: Missing error handling\n- **Description**: a.rs\n";
        let other = "### OOS_1: Missing error handling\n- **Description**: b.rs\n";
        let copy = "### OOS_7: Missing error handling\n- **Description**: a.rs\n";
        let main = format!("{same}{copy}");
        let (blocks, _filed, _private) = working_batch(&[
            AcceptedSource {
                source_key: "main",
                text: &main,
            },
            AcceptedSource {
                source_key: "review",
                text: other,
            },
        ]);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].source_stable_ids(), ["main:OOS_1", "main:OOS_7"]);
        assert_eq!(blocks[1].source_stable_ids(), ["review:OOS_1"]);
    }

    #[test]
    fn working_batch_keeps_titles_that_only_redaction_makes_equal() {
        let text = concat!(
            "### OOS_1: Fix organization\n- **Description**: d\n",
            "### OOS_2: Fix user_interface\n- **Description**: d\n",
        );
        assert_eq!(
            super::normalized_title("Fix organization"),
            super::normalized_title("Fix user_interface")
        );
        let (blocks, _filed, _private) = working_batch(&[AcceptedSource {
            source_key: "main",
            text,
        }]);
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn a_quoted_or_indented_receipt_leaves_the_block_pending() {
        let field = "- **Filed URL**: https://github.com/o/r/issues/1";
        for body in [
            format!("```\n{field}\n```"),
            format!("- **Description**: d\n  {field}"),
        ] {
            let text = format!("### OOS_1: t\n{body}\n");
            let (blocks, filed, _private) = working_batch(&[AcceptedSource {
                source_key: "main",
                text: &text,
            }]);
            assert_eq!((blocks.len(), filed.len()), (1, 0), "{text}");
        }
    }

    #[test]
    fn stable_identifier_prefers_the_canonical_heading() {
        let body = "### OOS_7: Something\n- **Description**: d\n";
        assert_eq!(
            stable_identifier("Something", body, "oos-accepted-review"),
            "oos-accepted-review:OOS_7"
        );
        assert_eq!(stable_identifier("Something", body, ""), "OOS_7");
    }

    #[test]
    fn stable_identifier_digests_a_block_without_a_heading() {
        let first = stable_identifier("A", "no heading here", "src");
        let second = stable_identifier("A", "no heading here", "src");
        let third = stable_identifier("A", "different text", "src");
        assert_eq!(first, second);
        assert_ne!(first, third);
        assert_eq!(first.len(), "src:".len() + 16);
    }

    #[test]
    fn bare_suffix_reads_scoped_and_unscoped_ids() {
        assert_eq!(bare_oos_item_suffix("src:OOS_2").as_deref(), Some("OOS_2"));
        assert_eq!(
            bare_oos_item_suffix("FINDING_9").as_deref(),
            Some("FINDING_9")
        );
        assert_eq!(bare_oos_item_suffix("deadbeef"), None);
    }

    #[test]
    fn coverage_bridges_only_the_legacy_primary_source() {
        let issue = FiledIssue {
            stable_id: "OOS_1".to_owned(),
            ..FiledIssue::default()
        };
        assert!(issue_covers_stable_id(
            &issue,
            "oos-accepted-main-agent:OOS_1"
        ));
        assert!(!issue_covers_stable_id(&issue, "oos-accepted-review:OOS_1"));
        assert!(!issue_covers_stable_id(&issue, ""));
        let scoped = FiledIssue {
            stable_id: "oos-accepted-review:OOS_1".to_owned(),
            ..FiledIssue::default()
        };
        assert!(issue_covers_stable_id(&scoped, "oos-accepted-review:OOS_1"));
        assert!(!issue_covers_stable_id(&scoped, "OOS_1"));
        let sourced = FiledIssue {
            stable_id: "oos-accepted-main-agent:OOS_3".to_owned(),
            ..FiledIssue::default()
        };
        assert!(issue_covers_stable_id(&sourced, "OOS_3"));
    }

    #[test]
    fn coverage_reads_absorbed_source_ids() {
        let issue = FiledIssue {
            stable_id: "src:OOS_1".to_owned(),
            source_stable_ids: vec!["src:OOS_1".to_owned(), "OOS_4".to_owned()],
            ..FiledIssue::default()
        };
        assert!(issue_covers_stable_id(&issue, "src:OOS_1"));
        assert!(issue_covers_stable_id(
            &issue,
            "oos-accepted-main-agent:OOS_4"
        ));
    }

    #[test]
    fn working_batch_holds_security_and_binds_filed_urls() {
        let text = "### OOS_1: Public one\n- **Description**: d\n\n\
                    ### OOS_2: [security] Private\n- **Description**: d\n\n\
                    ### OOS_3: Already done\n- **Description**: d\n- **Filed URL**: https://github.com/o/r/issues/5\n";
        let (blocks, already, private) = working_batch(&[AcceptedSource {
            source_key: "oos-accepted-review",
            text,
        }]);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].title, "Public one");
        assert_eq!(already.len(), 1);
        assert_eq!(already[0].url, "https://github.com/o/r/issues/5");
        assert!(already[0].duplicate);
        assert_eq!(
            private,
            ["### OOS_2: [security] Private\n- **Description**: d"]
        );

        let disposed = "### OOS_2: [security] Private\n- **Description**: d\n- **Filed URL**: https://github.com/o/r/issues/6\n";
        let (blocks, already, private) = working_batch(&[AcceptedSource {
            source_key: "oos-accepted-review",
            text: disposed,
        }]);
        assert!(blocks.is_empty() && already.is_empty() && private.is_empty());
    }

    #[test]
    fn working_batch_carries_priority_onto_a_restated_block() {
        let filed = "### OOS_1: Same\n- **Description**: d\n- **focus-area**: correctness\n- **Filed URL**: https://github.com/o/r/issues/5\n";
        let pending = "### OOS_1: Same\n- **Description**: d\n";
        let (blocks, already, _private) = working_batch(&[
            AcceptedSource {
                source_key: "a",
                text: filed,
            },
            AcceptedSource {
                source_key: "b",
                text: pending,
            },
        ]);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].priority);
        assert_eq!(already.len(), 1);
    }

    #[test]
    fn working_batch_keeps_the_priority_of_each_same_titled_block() {
        let text = "### OOS_1: Same\n- **Description**: d\n\n\
                    ### OOS_2: Same\n- **Description**: d\n- **focus-area**: correctness\n";
        let (blocks, _already, _private) = working_batch(&[AcceptedSource {
            source_key: "a",
            text,
        }]);
        assert_eq!(blocks.len(), 2);
        assert!(!blocks[0].priority);
        assert!(blocks[1].priority);
    }

    #[test]
    fn render_blocks_renumbers_and_terminates() {
        let blocks = vec![block("First", "a:OOS_1"), block("Second", "a:OOS_2")];
        let rendered = render_blocks(&blocks);
        assert!(rendered.starts_with("### OOS_1: First"));
        assert!(rendered.contains("### OOS_2: Second"));
        assert!(rendered.ends_with('\n'));
        assert_eq!(render_blocks(&[]), "");
        assert_eq!(combined_block_count(&rendered), 2);
    }

    #[test]
    fn sentinel_recovers_titles_stable_ids_and_table_rows() {
        let text = "| OOS title | Issue | URL |\n|---|---|---|\n\
                    | Table title | #4 | https://github.com/o/r/issues/4 |\n\n\
                    - **Title**: Detailed title\n\
                    - **Stable ID**: s:OOS_1\n\
                    - **Stable ID**: s:OOS_2\n\
                    - **Filed URL**: https://github.com/o/r/issues/9\n\
                    - **Filed**: 1\n";
        let recovered = sentinel_urls(text);
        assert_eq!(recovered.len(), 2);
        let detailed = recovered
            .iter()
            .find(|issue| issue.url.ends_with("/9"))
            .expect("recovered detailed row");
        assert_eq!(detailed.title, "Detailed title");
        assert_eq!(detailed.stable_id, "s:OOS_1");
        assert_eq!(detailed.source_stable_ids.len(), 2);
        let tabled = recovered
            .iter()
            .find(|issue| issue.url.ends_with("/4"))
            .expect("recovered table row");
        assert_eq!(tabled.title, "Table title");
        assert_eq!(
            sentinel_urls(""),
            [] as [crate::issue::oos_filing::FiledIssue; 0]
        );
    }

    #[test]
    fn ndjson_evidence_reads_bodies_and_skips_unreadable_lines() {
        let text = "{\"body\":\"- **Title**: T\\n- **Stable ID**: s:OOS_1\\n- **Filed URL**: https://github.com/o/r/issues/2\"}\n\
                    not json\n\
                    {\"body\":\"loose https://github.com/o/r/issues/3 url\"}\n\
                    \n";
        let recovered = ndjson_filed_evidence(text);
        assert_eq!(recovered.len(), 2);
        assert_eq!(recovered[0].title, "T");
        assert_eq!(recovered[0].stable_id, "s:OOS_1");
        assert_eq!(recovered[1].title, "Recovered OOS disposition");
    }

    #[test]
    fn dedupe_keeps_the_first_record_per_url() {
        let issues = vec![
            FiledIssue {
                url: "u".to_owned(),
                title: "first".to_owned(),
                ..FiledIssue::default()
            },
            FiledIssue {
                url: "u".to_owned(),
                title: "second".to_owned(),
                ..FiledIssue::default()
            },
        ];
        let deduped = dedupe_filed(issues);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].title, "first");
    }

    #[test]
    fn duplicate_titles_refuse_a_title_only_match() {
        let blocks = vec![block("Same", "s:OOS_1"), block("Same", "s:OOS_2")];
        let persisted = vec![FiledIssue {
            title: "Same".to_owned(),
            url: "https://github.com/o/r/issues/1".to_owned(),
            ..FiledIssue::default()
        }];
        let (remaining, matched) = split_persisted_matches(&blocks, &persisted);
        assert_eq!(remaining.len(), 2);
        assert_eq!(matched, [] as [crate::issue::oos_filing::FiledIssue; 0]);

        let unique = vec![block("Same", "s:OOS_1")];
        let (left, bound) = split_persisted_matches(&unique, &persisted);
        assert_eq!(left, [] as [crate::issue::oos_filing::AcceptedBlock; 0]);
        assert_eq!(bound.len(), 1);
    }

    #[test]
    fn a_title_never_overrides_the_recorded_sources() {
        // The issue of A and C took B's title, and B's own issue was withdrawn.
        let blocks = [
            block("B", "s:OOS_2"),
            block("A", "s:OOS_1"),
            block("C", "s:OOS_3"),
        ];
        let persisted = [FiledIssue {
            title: "B".to_owned(),
            url: "https://github.com/o/r/issues/1".to_owned(),
            source_stable_ids: vec!["s:OOS_1".to_owned(), "s:OOS_3".to_owned()],
            ..FiledIssue::default()
        }];
        let (remaining, matched) = split_persisted_matches(&blocks, &persisted);
        assert_eq!(remaining, [blocks[0].clone()]);
        assert_eq!(matched.len(), 2);
    }

    #[test]
    fn recovery_evidence_answers_for_the_ids_it_records() {
        let rendered = render_recovery_evidence(&[FiledIssue {
            title: "T".to_owned(),
            url: "https://github.com/o/r/issues/1".to_owned(),
            source_stable_ids: vec!["s:OOS_2".to_owned(), "s:OOS_3".to_owned()],
            ..FiledIssue::default()
        }]);
        let (_blocks, filed, _private) = working_batch(&[AcceptedSource {
            source_key: "s",
            text: &rendered,
        }]);
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].source_stable_ids, ["s:OOS_2", "s:OOS_3"]);
        assert!(!issue_covers_stable_id(&filed[0], "s:OOS_1"));
    }

    #[test]
    fn recovery_evidence_names_untitled_rows_by_position() {
        let rendered = render_recovery_evidence(&[FiledIssue {
            title: "Recovered OOS disposition".to_owned(),
            url: "https://github.com/o/r/issues/1".to_owned(),
            ..FiledIssue::default()
        }]);
        assert!(rendered.contains("### OOS_1: Recovered OOS disposition 1"));
        assert!(!rendered.contains("**Stable ID**"), "{rendered}");
        let sources = [AcceptedSource {
            source_key: super::LEGACY_PRIMARY_OOS_SOURCE,
            text: &rendered,
        }];
        let (_blocks, filed, _private) = working_batch(&sources);
        assert_eq!(filed.len(), 1);
        assert!(!issue_covers_stable_id(
            &filed[0],
            "oos-accepted-main-agent:OOS_1"
        ));
        assert_eq!(super::accepted_stable_ids(&sources, false).len(), 0);
    }

    #[test]
    fn prose_that_quotes_the_recovery_description_keeps_its_identity() {
        let description = super::RECOVERY_DESCRIPTION;
        let url = "- **Filed URL**: https://github.com/o/r/issues/1\n";
        for (fields, pending) in [
            (String::new(), 1),
            ("- **Stable ID**: s:OOS_1\n".to_owned(), 1),
            (
                "- **Stable ID**: s:OOS_1\n- **Phase**: implement\n".to_owned(),
                1,
            ),
            // A filed record with any other field is not a recovery record.
            (
                format!("{url}- **Stable ID**: s:OOS_1\n- **Reviewer**: r\n"),
                0,
            ),
        ] {
            let text = format!("### OOS_2: Quoted\n{description}\n{fields}");
            let (blocks, filed, _private) = working_batch(&[AcceptedSource {
                source_key: "s",
                text: &text,
            }]);
            assert_eq!(blocks.len(), pending, "{text}");
            let ids: Vec<&String> = blocks
                .iter()
                .map(|block| &block.stable_id)
                .chain(filed.iter().map(|issue| &issue.stable_id))
                .collect();
            assert_eq!(ids, ["s:OOS_2"], "{text}");
        }
    }

    #[test]
    fn body_parts_carry_continuation_markers() {
        let body = "x".repeat(300);
        let parts = split_to_github_limit(&body, 100);
        assert!(parts.len() > 2);
        assert!(parts[0].ends_with("*[Continued in a follow-up issue.]*"));
        assert!(parts[1].starts_with("\n\n*[Continuation of a prior out-of-scope issue.]*"));
        assert!(!parts[parts.len() - 1].ends_with("*[Continued in a follow-up issue.]*"));
        assert_eq!(
            split_to_github_limit("short", 100),
            vec!["short".to_owned()]
        );
        // A limit smaller than the markers still terminates, in one part.
        assert_eq!(split_to_github_limit(&body, 4), vec![body.clone()]);
    }

    #[test]
    fn wrapped_bodies_fill_missing_fields() {
        let wrapped = wrap_oos_body("detail", "", "", "");
        assert!(wrapped.contains("**Surfaced by**: N/A"));
        assert!(wrapped.contains("**Phase**: implement"));
        assert!(wrapped.contains("**Vote tally**: N/A"));
    }

    #[test]
    fn sentinel_and_ndjson_record_every_absorbed_id() {
        let filed = vec![FiledIssue {
            title: "T".to_owned(),
            url: "https://github.com/o/r/issues/8".to_owned(),
            source_stable_ids: vec!["s:OOS_1".to_owned(), "s:OOS_2".to_owned()],
            ..FiledIssue::default()
        }];
        let sentinel = render_sentinel(&filed);
        assert!(sentinel.contains("| T | #8 | https://github.com/o/r/issues/8 |"));
        assert!(sentinel.contains("- **Stable ID**: s:OOS_2"));
        assert!(sentinel.ends_with("- **Filed**: 1\n"));
        let ndjson = render_oos_ndjson(&filed, "Filed");
        assert!(ndjson.starts_with(
            "{\"phase\":\"implement\",\"step\":\"9a.1\",\"category\":\"OOS\",\"body\":\""
        ));
        assert!(ndjson.contains("s:OOS_2"));
        assert_eq!(render_oos_ndjson(&[], "Filed"), "");
        // Non-ASCII in the disposition stays escaped the way `json.dumps` wrote it.
        let escaped = render_oos_ndjson(&filed, "Skipped — forked target");
        assert!(escaped.contains("Skipped \\u2014 forked target"));
    }

    #[test]
    fn only_an_issue_that_records_a_high_risk_source_takes_the_label() {
        let issue = |title: &str, number: u64, ids: &[&str]| FiledIssue {
            title: title.to_owned(),
            url: format!("https://github.com/o/r/issues/{number}"),
            source_stable_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            ..FiledIssue::default()
        };
        let mut high_risk = block("B", "s:OOS_2");
        high_risk.priority = true;
        let filed = vec![
            issue("A", 1, &["s:OOS_1"]),
            issue("Rollup", 2, &["s:OOS_3", "s:OOS_2"]),
            issue("B", 3, &["s:OOS_4"]),
            issue("B", 4, &[]),
        ];
        let urls = priority_urls(&filed, &[high_risk]);
        assert_eq!(
            urls.into_iter().collect::<Vec<_>>(),
            [
                "https://github.com/o/r/issues/2",
                "https://github.com/o/r/issues/4"
            ]
        );
    }

    #[test]
    fn redaction_of_the_batch_spares_only_exact_identities() {
        let raw = "{\"body\":\"- **Filed URL**: https://github.com/acme/user-management/issues/5\\n- **Title**: user-management\\n\"}\n";
        let scrubbed = redact_oos_batch(raw, |text| text.replace("user-management", "X"));
        assert!(scrubbed.contains("https://github.com/acme/user-management/issues/5\\n"));
        assert!(scrubbed.contains("**Title**: X"));
        let forged = "- **Filed URL**: user-management\n";
        assert_eq!(
            redact_oos_batch(forged, |text| text.replace("user-management", "X")),
            "- **Filed URL**: X\n"
        );
    }

    #[test]
    fn a_credential_in_an_identity_is_scrubbed() {
        // Built here so that no scanner reads a key in this file.
        let key = ["s", "k-", &"a1".repeat(12)].concat();
        let issue = |repo: &str| FiledIssue {
            title: "T".to_owned(),
            url: format!("https://github.com/acme/{repo}/issues/5"),
            ..FiledIssue::default()
        };
        let filed = [issue(&key), issue("user-management")];
        let rendered = render_oos_ndjson(&filed, "Filed");
        let raw = filed
            .each_ref()
            .map(|issue| format!("- **Filed URL**: {}\n", issue.url))
            .concat();
        let batch = redact_oos_batch(&raw, |text| {
            crate::redaction::redact(text).text().to_owned()
        });
        for text in [&rendered, &batch] {
            assert!(!text.contains(&key), "{text}");
            assert!(text.contains(&filed[1].url), "{text}");
        }
        // The scrubbed row still counts as recorded.
        assert_eq!(unrecorded_issues(&rendered, &filed).len(), 0);
    }

    #[test]
    fn a_batch_needs_a_row_for_every_source_id() {
        let issue = |url: &str, ids: &[&str]| FiledIssue {
            url: url.to_owned(),
            source_stable_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            ..FiledIssue::default()
        };
        let url = "https://github.com/o/r/issues/4";
        let first = issue(url, &["OOS_1"]);
        let both = issue(url, &["OOS_1", "OOS_2"]);
        let mut batch = render_oos_ndjson(std::slice::from_ref(&first), "Filed");
        assert_eq!(unrecorded_issues(&batch, &[first]).len(), 0);
        let added = unrecorded_issues(&batch, std::slice::from_ref(&both));
        assert_eq!(added, std::slice::from_ref(&both));
        batch.push_str(&render_oos_ndjson(&added, "Filed"));
        assert_eq!(unrecorded_issues(&batch, &[both]).len(), 0);

        let skipped = render_oos_ndjson(&[issue("skipped://oos/1", &["OOS_1"])], "Skipped");
        assert_eq!(
            unrecorded_issues(&skipped, &[issue("skipped://oos/2", &["OOS_1"])]).len(),
            0
        );
        let other = [issue("skipped://oos/1", &["OOS_2"])];
        assert_eq!(unrecorded_issues(&skipped, &other), other);
    }

    #[test]
    fn priority_urls_skip_carve_out_placeholders() {
        let filed = vec![FiledIssue {
            url: "skipped://oos/1".to_owned(),
            priority: true,
            ..FiledIssue::default()
        }];
        let urls = priority_urls(&filed, &[]);
        assert!(urls.is_empty());
    }

    #[test]
    fn one_url_keeps_the_source_ids_and_priority_of_every_record() {
        let url = "https://github.com/o/r/issues/4";
        let record = |id: &str, priority| FiledIssue {
            url: url.to_owned(),
            stable_id: id.to_owned(),
            priority,
            ..FiledIssue::default()
        };
        let filed = dedupe_filed(vec![
            record("d:OOS_1", false),
            record("d:OOS_2", true),
            record("d:OOS_1", false),
        ]);
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].source_stable_ids, ["d:OOS_1", "d:OOS_2"]);
        assert!(filed[0].priority);
        let evidence = ndjson_filed_evidence(&render_oos_ndjson(&filed, "Filed"));
        assert_eq!(evidence[0].source_stable_ids, ["d:OOS_1", "d:OOS_2"]);
    }

    #[test]
    fn the_run_log_keeps_the_exact_url_and_scrubs_the_title() {
        let url = "https://github.com/acme/user-management/issues/5";
        let filed = [FiledIssue {
            title: "Mail admin@example.com".to_owned(),
            url: url.to_owned(),
            stable_id: "oos-accepted-review:1234567890123456".to_owned(),
            ..FiledIssue::default()
        }];
        let text = render_oos_ndjson(&filed, "Filed");
        assert!(!text.contains("admin@example.com"), "{text}");
        let evidence = ndjson_filed_evidence(&text);
        assert_eq!(evidence[0].url, url);
        assert_eq!(evidence[0].stable_id, filed[0].stable_id);

        let odd = [FiledIssue {
            url: "https://github.com/o/r/admin@example.com/issues/5".to_owned(),
            ..FiledIssue::default()
        }];
        let text = render_oos_ndjson(&odd, "Filed");
        assert!(!text.contains("admin@example.com"), "{text}");
    }
}
