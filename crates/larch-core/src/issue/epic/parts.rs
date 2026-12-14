//! Compact epic proposals and the comments they authenticate.
//!
//! Only this boundary uses ordinals. The scratch record stays self-contained
//! for the existing filing, graph and partition checks.

use super::{
    EPIC_PROPOSAL_TOKEN, INVALID_PROPOSAL_RECORD, LeafState, MAX_EPIC_LEAVES, ProposalRecord,
    UMBRELLA_PROPOSAL_TOKEN, check_leaf_cap, is_canonical_gitlab_epic_ref, is_sha256_hex,
    parse_record_value, same_immutable_shape, text_sha256,
};
use crate::{
    issue::{
        DescriptionWriter, EPIC_PROPOSAL_BLOCK_MARKER, MALFORMED_EPIC_DESCRIPTION,
        body::{compose_named_block, parse_named_block, replace_named_block},
        check_shared_description_write, epic_proposal_block, with_epic_proposal_block,
    },
    text::{balanced_fence_line_indices, is_positive_decimal, split_lines_keep_ends},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const GITHUB_DESCRIPTION_LIMIT: usize = 65_536;
pub const GITLAB_DESCRIPTION_LIMIT: usize = 1_048_576;
pub const DESCRIPTION_TOO_LARGE: &str = "epic-description-too-large";
const INVALID: &str = INVALID_PROPOSAL_RECORD.reason();
const LEGACY_BLOCK: &str = "umbrella-proposal";
const VERSION: u64 = 2;
// Bound UTF-8 bytes too, so each part also fits the GitHub transport's
// 64 KiB string limit, including its marker and framing.
const CHUNK_BYTES: usize = 60_000;
const PART_MARKER: &str = "larch:epic-part";
/// A reference to a comment absent from the epic.
pub const MISSING_PART: &str = "proposal-part-missing";
/// A comment changed after the protected record was published.
pub const PART_HASH_MISMATCH: &str = "proposal-part-hash-mismatch";

/// Check the complete body the forge will store, in characters.
///
/// # Errors
/// Returns [`DESCRIPTION_TOO_LARGE`] before the write.
pub fn check_description(body: &str, limit: usize) -> Result<(), &'static str> {
    if body.chars().count() > limit {
        Err(DESCRIPTION_TOO_LARGE)
    } else {
        Ok(())
    }
}

/// Read the proposal under either current or historical boundaries.
///
/// # Errors
/// Refuses malformed boundaries or competing records.
pub fn description_record(body: &str) -> Result<Option<String>, &'static str> {
    let current = epic_proposal_block(body)?;
    let legacy = parse_named_block(body, LEGACY_BLOCK).map_err(|_| MALFORMED_EPIC_DESCRIPTION)?;
    let inline = inline_record(body)?.map(|(_, text)| text);
    let mut records = [current, legacy, inline].into_iter().flatten();
    let first = records.next();
    if records.next().is_some() {
        return Err(INVALID);
    }
    Ok(first)
}

type InlineRecord = (std::ops::Range<usize>, String);

/// GitHub v1 used a marker line and one JSON object, optionally fenced.
/// Track the exact span so the first checkpoint upgrades only this record.
fn inline_record(body: &str) -> Result<Option<InlineRecord>, &'static str> {
    let lines = split_lines_keep_ends(body);
    let fenced = balanced_fence_line_indices(&lines);
    let markers =
        [EPIC_PROPOSAL_TOKEN, UMBRELLA_PROPOSAL_TOKEN].map(|token| format!("<!-- {token} v1 -->"));
    let mut found = None;
    for (i, line) in lines.iter().enumerate() {
        if fenced.contains(&i) || !markers.iter().any(|marker| marker == line.trim()) {
            continue;
        }
        if found.is_some() {
            return Err(INVALID);
        }
        let mut start = i + 1;
        while lines.get(start).is_some_and(|line| line.trim().is_empty()) {
            start += 1;
        }
        let (end, text) = match lines.get(start).map(|line| line.trim()) {
            Some("```json" | "```") => {
                start += 1;
                let end = start
                    + lines[start..]
                        .iter()
                        .position(|line| line.trim() == "```")
                        .ok_or(INVALID)?;
                (end, lines[start..end].concat())
            }
            Some(line) => (start, line.to_owned()),
            None => return Err(INVALID),
        };
        if !text.trim_start().starts_with('{') {
            return Err(INVALID);
        }
        let offset = |slice: &[&str]| slice.iter().map(|line| line.len()).sum::<usize>();
        found = Some((offset(&lines[..i])..offset(&lines[..=end]), text));
    }
    Ok(found)
}

/// The named block to update. Preserve the legacy boundaries when resuming
/// an older GitLab named-block record.
///
/// # Errors
/// Refuses malformed proposal markers.
pub fn block_marker(before: &str) -> Result<&'static str, &'static str> {
    if parse_named_block(before, LEGACY_BLOCK)
        .map_err(|_| MALFORMED_EPIC_DESCRIPTION)?
        .is_some()
    {
        Ok(LEGACY_BLOCK)
    } else {
        Ok(EPIC_PROPOSAL_BLOCK_MARKER)
    }
}

fn with_record(before: &str, text: &str) -> Result<String, &'static str> {
    let marker = block_marker(before)?;
    if marker == LEGACY_BLOCK {
        let after =
            replace_named_block(before, marker, text).map_err(|_| MALFORMED_EPIC_DESCRIPTION)?;
        check_shared_description_write(before, &after, DescriptionWriter::Epic)?;
        return Ok(after);
    }
    if let Some((span, _)) = inline_record(before)? {
        let mut after = before.to_owned();
        after.replace_range(span, &compose_named_block(marker, text));
        check_shared_description_write(before, &after, DescriptionWriter::Epic)?;
        return Ok(after);
    }
    if epic_proposal_block(before)?.is_some() {
        return with_epic_proposal_block(before, text);
    }
    // A GitHub conversion must retain every source byte, including blank
    // lines at the end. Only append the separator that is still needed.
    let separator = if before.is_empty() || before.ends_with("\n\n") {
        ""
    } else if before.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let after = format!("{before}{separator}{}", compose_named_block(marker, text));
    check_shared_description_write(before, &after, DescriptionWriter::Epic)?;
    Ok(after)
}

fn marker(index: usize) -> String {
    format!("<!-- {PART_MARKER}:{} -->\n    |", index + 1)
}

/// The hashes in the description authenticate the parts. Look up comments
/// by id on this epic, regardless of author.
pub type PartComments = BTreeMap<String, String>;

/// The immutable parts and the small header awaiting their forge ids.
pub struct Publication {
    header: Value,
    parts: Vec<String>,
    limit: usize,
}

// Reserve the largest binding the forge can return for each unfiled
// leaf. GitLab supports a custom DNS name (253 bytes) and port.
fn binding_reserve(record: &ProposalRecord, github: bool) -> usize {
    let pending = record
        .leaves
        .iter()
        .filter(|leaf| leaf.state != LeafState::Resolved)
        .count();
    let repo = &record.repository;
    let url = if github {
        format!("https://github.com/{repo}/issues/{}", u64::MAX)
    } else {
        format!(
            "https://{}:65535/{repo}/-/issues/{}",
            "x".repeat(253),
            u64::MAX
        )
    };
    let binding = json!({
        "number": u64::MAX.to_string(), "issue_id": u64::MAX.to_string(), "url": url,
    });
    pending * binding.to_string().chars().count()
}

impl Publication {
    /// Compose and size the entire description before publishing a comment.
    /// A dense edge list fits in one additional part, even for a complete DAG.
    ///
    /// # Errors
    /// Refuses a malformed record, oversized description or foreign block edit.
    pub fn plan(record: &ProposalRecord, before: &str) -> Result<Self, &'static str> {
        check_leaf_cap(record).map_err(super::EpicRefusal::reason)?;
        let github = is_positive_decimal(&record.epic);
        let limit = if github {
            GITHUB_DESCRIPTION_LIMIT
        } else {
            GITLAB_DESCRIPTION_LIMIT
        };
        let mut ordinals = BTreeMap::new();
        let mut leaves = Vec::new();
        for (index, leaf) in record.leaves.iter().enumerate() {
            let ordinal = index + 1;
            ordinals.insert(&leaf.identity, ordinal);
            let mut row = json!({
                "ordinal": ordinal, "title": leaf.title,
                "identity": leaf.identity, "state": leaf.state.as_str(),
            });
            if leaf.state == LeafState::Resolved {
                row["number"] = json!(leaf.number);
                row["url"] = json!(leaf.url);
                row["issue_id"] = json!(leaf.issue_id);
            }
            leaves.push(row);
        }
        let edges = record
            .dependency_edges
            .iter()
            .map(|edge| {
                Ok([
                    *ordinals.get(&edge.blocker).ok_or(INVALID)?,
                    *ordinals.get(&edge.blocked).ok_or(INVALID)?,
                ])
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
        let mut plan = Self {
            header: json!({
                "version": VERSION, "epic": record.epic, "repository": record.repository,
                "expected_updated_at": record.expected_updated_at,
                "prepared_input_sha256": record.prepared_input_sha256,
                "prepared_deps_sha256": record.prepared_deps_sha256,
                "leaves": leaves, "dependency_edges": edges,
                "parts": [], "flight_anchor": null,
            }),
            parts: Vec::new(),
            limit,
        };
        let bodies = record
            .leaves
            .iter()
            .map(|leaf| leaf.body.as_str())
            .collect::<Vec<_>>();
        let encoded = serde_json::to_string(&bodies).map_err(|_| INVALID)?;
        let mut rest = encoded.as_str();
        while !rest.is_empty() {
            let (chunk, remaining) =
                rest.split_at(rest.floor_char_boundary(CHUNK_BYTES.min(rest.len())));
            plan.add_part(chunk)?;
            rest = remaining;
        }
        // Leave room for the bindings the next checkpoint will add. Always
        // size the final rendered body again with the actual ids and URLs.
        let preview = with_record(before, &plan.header.to_string())?;
        let reserve = binding_reserve(record, github);
        let id_len = if github {
            u64::MAX.to_string().len()
        } else {
            "gid://gitlab/Note/".len() + u64::MAX.to_string().len()
        };
        let reference_len = plan.header["parts"][0].to_string().len() + id_len + 1;
        if preview.chars().count() + reserve + plan.parts.len() * id_len > limit
            && plan.header["dependency_edges"].to_string().len() > reference_len + "null".len()
        {
            let spill = plan.header["dependency_edges"].take();
            plan.add_part(&spill.to_string())?;
        }
        let rendered = with_record(before, &plan.header.to_string())?;
        check_description(&rendered, limit)?;
        if reserve != 0 && rendered.chars().count() + reserve + plan.parts.len() * id_len > limit {
            return Err(DESCRIPTION_TOO_LARGE);
        }
        Ok(plan)
    }

    fn add_part(&mut self, content: &str) -> Result<(), &'static str> {
        let part = format!("{}{content}|", marker(self.parts.len()));
        // Decimal GitHub ids and GitLab global note ids are not assigned yet.
        let description = json!({"id": "", "sha256": text_sha256(&part)});
        self.header["parts"]
            .as_array_mut()
            .ok_or(INVALID)?
            .push(description);
        self.parts.push(part);
        Ok(())
    }

    /// Set the last issue that existed before filing this batch.
    pub fn set_flight_anchor(&mut self, anchor: Option<u64>) {
        self.header["flight_anchor"] = json!(anchor);
    }

    /// Return the header before any forge id is allocated.
    #[must_use]
    pub fn header(&self) -> String {
        self.header.to_string()
    }

    #[must_use]
    pub fn parts(&self) -> &[String] {
        &self.parts
    }

    /// Bind each part to the id proven by its same-epic read-back.
    ///
    /// # Errors
    /// Refuses missing bindings, oversized text or a malformed description.
    pub fn render(mut self, before: &str, ids: &[String]) -> Result<String, &'static str> {
        if ids.len() != self.parts.len() || ids.iter().any(String::is_empty) {
            return Err(INVALID);
        }
        for (index, id) in ids.iter().enumerate() {
            self.header["parts"][index]["id"] = json!(id);
        }
        let after = with_record(before, &self.header.to_string())?;
        check_description(&after, self.limit)?;
        Ok(after)
    }
}

/// The last issue visible before a batch went in flight bounds the scan
/// needed to distinguish an unattempted leaf from a lost create response.
pub struct StoredProposal {
    pub record: ProposalRecord,
    pub flight_anchor: Option<u64>,
    pub inline_bodies: bool,
}

impl StoredProposal {
    /// Hydrate a v2 record or read a v1 inline record through the original
    /// parser. Both go through the same identity, state and DAG checks.
    ///
    /// # Errors
    /// A missing or changed part has its own refusal. No missing text is
    /// substituted, even for leaves that already have numbers.
    pub fn read(text: &str, comments: &PartComments) -> Result<Self, &'static str> {
        let mut value: Value = serde_json::from_str(text).map_err(|_| INVALID)?;
        let version = value.get("version").and_then(Value::as_u64);
        let flight_anchor = match version {
            Some(VERSION) => {
                hydrate(&mut value, comments)?;
                serde_json::from_value(value["flight_anchor"].take()).map_err(|_| INVALID)?
            }
            Some(1) => None,
            None if value.get("version").is_none() => None,
            _ => return Err(INVALID),
        };
        if flight_anchor == Some(0) {
            return Err(INVALID);
        }
        let record = parse_record_value(&value, |epic| {
            is_positive_decimal(epic) || is_canonical_gitlab_epic_ref(epic)
        })
        .map_err(super::EpicRefusal::reason)?;
        Ok(Self {
            record,
            flight_anchor,
            inline_bodies: version != Some(VERSION),
        })
    }

    /// Never overwrite a different approved partition or undo a binding.
    #[must_use]
    pub fn permits(&self, next: &ProposalRecord) -> bool {
        let old = &self.record;
        old.epic == next.epic
            && old.repository == next.repository
            && old.expected_updated_at == next.expected_updated_at
            && old.prepared_input_sha256 == next.prepared_input_sha256
            && old.prepared_deps_sha256 == next.prepared_deps_sha256
            && same_immutable_shape(old, next)
            && old
                .leaves
                .iter()
                .zip(&next.leaves)
                .all(|(prev, next)| match prev.state {
                    // Inline records could omit the database id or store a
                    // node id. The publisher must prove the live binding.
                    LeafState::Resolved => {
                        prev == next
                            || (self.inline_bodies
                                && !is_positive_decimal(&prev.issue_id)
                                && is_positive_decimal(&next.issue_id)
                                && next.state == LeafState::Resolved
                                && prev.number == next.number
                                && prev.url == next.url)
                    }
                    LeafState::InFlight => next.state != LeafState::Pending,
                    LeafState::Pending => true,
                })
    }
}

fn hydrate(value: &mut Value, comments: &PartComments) -> Result<(), &'static str> {
    if value.get("common_context").is_some() || value.get("dependency_edges").is_none() {
        return Err(INVALID);
    }
    let parts = value["parts"].as_array().ok_or(INVALID)?;
    if parts.is_empty() || parts.len() > comments.len() {
        return Err(MISSING_PART);
    }
    let mut seen = BTreeSet::new();
    let mut chunks = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let id = part["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(INVALID)?;
        let hash = part["sha256"]
            .as_str()
            .filter(|hash| is_sha256_hex(hash))
            .ok_or(INVALID)?;
        if !seen.insert(id) {
            return Err(INVALID);
        }
        let body = comments.get(id).ok_or(MISSING_PART)?;
        if text_sha256(body) != hash {
            return Err(PART_HASH_MISMATCH);
        }
        let chunk = body
            .strip_prefix(&marker(index))
            .and_then(|rest| rest.strip_suffix('|'))
            .ok_or(INVALID)?;
        if chunk.len() > CHUNK_BYTES {
            return Err(INVALID);
        }
        chunks.push(chunk);
    }
    let pairs: Vec<[usize; 2]> = if value["dependency_edges"].is_null() {
        serde_json::from_str(chunks.pop().ok_or(INVALID)?).map_err(|_| INVALID)?
    } else {
        serde_json::from_value(value["dependency_edges"].take()).map_err(|_| INVALID)?
    };
    let bodies: Vec<String> = serde_json::from_str(&chunks.concat()).map_err(|_| INVALID)?;
    let leaves = value["leaves"].as_array_mut().ok_or(INVALID)?;
    if leaves.len() != bodies.len() || leaves.len() > MAX_EPIC_LEAVES {
        return Err(INVALID);
    }
    let mut bound = BTreeSet::new();
    for (i, (leaf, body)) in leaves.iter_mut().zip(bodies).enumerate() {
        if leaf["ordinal"] != i + 1 || !leaf["state"].is_string() || leaf.get("body").is_some() {
            return Err(INVALID);
        }
        if leaf["state"] == LeafState::Resolved.as_str() {
            let number = leaf["number"]
                .as_str()
                .filter(|number| is_positive_decimal(number))
                .ok_or(INVALID)?;
            if !bound.insert(number.to_owned())
                || !leaf["issue_id"].as_str().is_some_and(is_positive_decimal)
            {
                return Err(INVALID);
            }
        } else if ["number", "url", "issue_id"]
            .iter()
            .any(|key| leaf.get(key).is_some())
        {
            return Err(INVALID);
        }
        leaf["body"] = Value::String(body);
    }
    let identity = |n: usize| {
        leaves
            .get(n.checked_sub(1)?)
            .and_then(|leaf| leaf["identity"].as_str())
    };
    let edges = pairs
        .into_iter()
        .map(|[up, down]| {
            Ok(json!({
                "blocker": identity(up).ok_or(INVALID)?,
                "blocked": identity(down).ok_or(INVALID)?,
            }))
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    value["dependency_edges"] = Value::Array(edges);
    value["common_context"] = Value::String(String::new());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EpicSnapshot, prepare_proposal_from_batch};
    use std::fmt::Write as _;

    fn proposal(size: usize) -> ProposalRecord {
        let mut batch = String::new();
        let mut deps = String::new();
        for i in 1..=size {
            writeln!(batch, "### 変更 {i}\n\n{}\n", "é🎒".repeat(120)).expect("body");
            for j in 1..i {
                writeln!(deps, "{j}\t{i}").expect("edge");
            }
        }
        prepare_proposal_from_batch(
            &EpicSnapshot {
                number: "42".into(),
                repository: "o/r".into(),
                title: "Split".into(),
                body: "Context shown once.".into(),
                state: "OPEN".into(),
                updated_at: "now".into(),
                adopted_epic: false,
            },
            &batch,
            &deps,
        )
        .expect("partition")
        .0
    }

    fn publish(record: &ProposalRecord, before: &str) -> (Value, PartComments) {
        let plan = Publication::plan(record, before).expect("plan");
        let ids = (1..=plan.parts().len())
            .map(|index| index.to_string())
            .collect::<Vec<_>>();
        let comments = ids
            .iter()
            .cloned()
            .zip(plan.parts().iter().cloned())
            .collect();
        let rendered = plan.render(before, &ids).expect("render");
        assert_eq!(rendered.matches("Context shown once.").count(), 1);
        let header = description_record(&rendered)
            .expect("body")
            .expect("record");
        (serde_json::from_str(&header).expect("header"), comments)
    }

    #[test]
    fn a_dense_graph_spills_into_an_authenticated_part_and_keeps_its_ordinals() {
        let record = proposal(100);
        let (header, comments) = publish(&record, &record.common_context);
        assert_eq!(header["version"], 2);
        assert_eq!(header["leaves"][99]["ordinal"], 100);
        assert!(header["dependency_edges"].is_null());
        assert!(header.get("common_context").is_none());
        assert!(header["leaves"][0].get("body").is_none());
        assert!(
            comments
                .values()
                .all(|text| text.len() < GITHUB_DESCRIPTION_LIMIT)
        );
        let stored = StoredProposal::read(&header.to_string(), &comments).expect("round-trip");
        assert_eq!(stored.record.leaves, record.leaves);
        assert_eq!(stored.record.dependency_edges, record.dependency_edges);
        assert!(stored.permits(&record));
        let mut changed = record.clone();
        changed.leaves.swap(0, 1);
        assert!(!stored.permits(&changed));
        let mut broken = comments;
        broken
            .get_mut(&broken.len().to_string())
            .expect("edge part")
            .push('!');
        assert_eq!(
            StoredProposal::read(&header.to_string(), &broken).err(),
            Some("proposal-part-hash-mismatch")
        );
    }

    #[test]
    fn ordinals_states_immutable_hashes_and_the_dag_are_checked_after_reassembly() {
        let record = proposal(2);
        let (header, comments) = publish(&record, &record.common_context);
        assert_eq!(header["dependency_edges"], json!([[1, 2]]));
        for (pointer, change) in [
            ("/leaves/0/ordinal", json!(2)),
            ("/leaves/0/title", json!("different")),
            ("/leaves/1/identity", json!("bad")),
            ("/leaves/1/state", json!("resolved")),
            ("/leaves/1", Value::Null),
            ("/parts/0/sha256", json!("bad")),
            ("/dependency_edges", json!([[0, 1]])),
            ("/dependency_edges", json!([[1, 3]])),
            ("/dependency_edges", json!([[1, 2], [2, 1]])),
            ("/dependency_edges", json!([[1, 2], [1, 2]])),
            ("/flight_anchor", json!(0)),
            ("/version", json!(3)),
        ] {
            let mut broken = header.clone();
            *broken.pointer_mut(pointer).expect("known field") = change;
            assert_eq!(
                StoredProposal::read(&broken.to_string(), &comments).err(),
                Some(INVALID),
                "{pointer}"
            );
        }
        let text = header.to_string();
        let mut comments = comments;
        let part = comments.get_mut("1").expect("part");
        *part = part.replace('é', "e");
        let mut updated = header;
        updated["parts"][0]["sha256"] = json!(text_sha256(part));
        assert_eq!(
            StoredProposal::read(&text, &comments).err(),
            Some("proposal-part-hash-mismatch")
        );
        assert_eq!(
            StoredProposal::read(&updated.to_string(), &comments).err(),
            Some(INVALID)
        );
    }

    #[test]
    fn sizes_count_all_characters_including_the_final_part_id() {
        for limit in [GITHUB_DESCRIPTION_LIMIT, GITLAB_DESCRIPTION_LIMIT] {
            let exact = "🦀".repeat(limit);
            assert_eq!(check_description(&exact, limit), Ok(()));
            assert_eq!(
                check_description(&format!("{exact}é"), limit),
                Err(DESCRIPTION_TOO_LARGE)
            );
        }
        let mut record = proposal(2);
        for (i, leaf) in record.leaves.iter_mut().enumerate() {
            leaf.state = LeafState::Resolved;
            leaf.number = (i + 1).to_string();
            leaf.issue_id = (i + 100).to_string();
            leaf.url = format!("https://github.com/o/r/issues/{}", leaf.number);
        }
        let sample = Publication::plan(&record, "x")
            .expect("plan")
            .render("x", &["1".into()])
            .expect("render");
        let context = "é".repeat(1 + GITHUB_DESCRIPTION_LIMIT - sample.chars().count());
        let plan = Publication::plan(&record, &context).expect("fits with short id");
        // With a long context even spilling the edge will not save enough.
        assert_eq!(
            plan.render(&context, &["123456789".into()]),
            Err(DESCRIPTION_TOO_LARGE)
        );
    }

    #[test]
    fn the_first_checkpoint_must_have_space_for_the_last_binding_even_after_spilling() {
        let mut record = proposal(100);
        record.dependency_edges.truncate(500);
        let context = "é".repeat(43_000);
        assert_eq!(
            Publication::plan(&record, &context).err(),
            Some(DESCRIPTION_TOO_LARGE)
        );
        record.epic = "g&42".into();
        let context = "é".repeat(GITLAB_DESCRIPTION_LIMIT - 30_000);
        assert_eq!(
            Publication::plan(&record, &context).err(),
            Some(DESCRIPTION_TOO_LARGE)
        );
    }

    #[test]
    fn converting_a_source_preserves_trailing_blank_lines_verbatim() {
        for source in ["", "Text", "Text\n", "Text\n\n", "Text\n\n\n\n"] {
            let body = with_record(source, "{}").expect("conversion");
            assert!(body.starts_with(source));
            assert_eq!(description_record(&body), Ok(Some("{}\n".into())));
        }
    }

    #[test]
    fn competing_and_malformed_boundaries_never_select_a_record() {
        for marker in [EPIC_PROPOSAL_TOKEN, UMBRELLA_PROPOSAL_TOKEN] {
            let line = format!("<!-- {marker} v1 -->\n");
            assert_eq!(description_record(&line), Err(INVALID));
            let example = format!("```md\n{line}{{}}\n```\n");
            assert_eq!(description_record(&example), Ok(None));
            let legacy = format!("{line}{{}}\n");
            assert_eq!(description_record(&legacy), Ok(Some("{}".into())));
            assert_eq!(description_record(&legacy.repeat(2)), Err(INVALID));
            let paired = with_epic_proposal_block(&legacy, "{}").expect("paired");
            assert_eq!(description_record(&paired), Err(INVALID));
        }
    }
}
