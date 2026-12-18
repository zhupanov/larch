//! The durable `/epic` proposal record and every comparison it decides.
//!
//! `/epic` turns one approved decomposition into a flat set of GitHub leaf
//! issues. The skill owns the decomposition; this module owns the record that
//! survives a crash between two leaf filings, so a resumed run cannot select an
//! unrelated issue, recreate a leaf that is already in flight, or accept a
//! partition the parent never approved.
//!
//! Three properties make that possible and all three live here:
//!
//! * A leaf's identity is a hash of the exact title and body it will carry, so
//!   the record binds to content rather than to a run-local path or timestamp.
//! * The record renders as the exact bytes Python's `json.dumps` produced for
//!   the same value, so a run that started under Python and resumes under Rust
//!   — or the reverse — reads the same file.
//! * Every refusal is one stable token. The caller publishes it verbatim, so a
//!   refusal is a contract rather than a message.
//!
//! Issue titles and bodies reaching this module are untrusted (G-Sec-2): they
//! are hashed, compared, and re-rendered, never interpreted.

use crate::{
    env_file::{
        CommentPolicy, CrStrip, DuplicateInputPolicy, EmptyKeyPolicy, KeyPolicy, KvDocument,
        MalformedLinePolicy, ParseOptions, WhitespacePolicy,
    },
    forge::{EpicRef, Forge},
    gitlab::{GitLabReference, escape_quick_actions as gitlab_escape_quick_actions},
    issue::{
        DONE_PREFIX, EPIC_PREFIX, IMPLEMENTING_PREFIX, UMBRELLA_PREFIX,
        input::{InputMode, parse_issue_input},
    },
    issue_mutation::EPIC_PROPOSAL_MARKER,
    text::{is_positive_decimal, is_python_whitespace, split_text_lines},
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

pub mod parts;

/// Marker that proves a body carries a durable epic proposal record.
pub const UMBRELLA_PROPOSAL_TOKEN: &str = "larch:umbrella-proposal";
/// Marker that proves a body carries a durable epic proposal record.
pub const EPIC_PROPOSAL_TOKEN: &str = "larch:epic-proposal";
/// Proposal-record key that names the epic issue number.
const PROPOSAL_EPIC_KEY: &str = "epic";
/// Legacy proposal-record key for the epic number. Readers still accept it;
/// the renderer writes [`PROPOSAL_EPIC_KEY`].
const LEGACY_PROPOSAL_EPIC_KEY: &str = "umbrella";
/// Every epic identity title prefix a reader accepts: the legacy `[UMBRELLA] `
/// and the new `[EPIC] `.
pub const EPIC_TITLE_PREFIXES: [&str; 2] = [UMBRELLA_PREFIX, EPIC_PREFIX];
/// Every chief identity title prefix a reader accepts, legacy form first.
pub const CHIEF_EPIC_TITLE_PREFIXES: [&str; 2] = ["[CHIEF UMBRELLA] ", "[CHIEF EPIC] "];
/// Legacy snapshot source value for an external epic accepted for first
/// adoption. Readers still accept it; writers emit [`ADOPTED_EPIC_SOURCE`].
pub const ADOPTED_UMBRELLA_SOURCE: &str = "adopted-umbrella";
/// Snapshot source value for an external epic accepted for first adoption.
pub const ADOPTED_EPIC_SOURCE: &str = "adopted-epic";
/// Marker that proves a body carries an implementation plan block.
const PLAN_BLOCK_TOKEN: &str = "<!-- larch:plan";
/// Title prefix reserved for a pull request the epic flow cannot convert.
const PULL_REQUEST_PREFIX: &str = "[PR]";
/// The two managed lifecycle titles the prepared-partition carve-out accepts.
pub const MANAGED_PARTITION_PREFIXES: [&str; 2] = ["[DESIGNING] ", "[IMPLEMENTING] "];
/// GitHub allows at most 100 direct sub-issues per parent.
pub const MAX_EPIC_LEAVES: usize = 100;
/// Direct leaves a prepared parent partition must carry at minimum.
pub const MIN_PREPARED_LEAVES: usize = 2;
/// Bytes a prepared partition batch may occupy.
pub const MAX_PREPARED_INPUT_BYTES: usize = 2 * 1024 * 1024;
/// The /issue TSV bound fits all 4,950 edges of a 100-leaf DAG.
pub const MAX_PREPARED_DEPS_BYTES: usize = 64 * 1024;
/// Tab-separated fields one prepared dependency row carries.
const PREPARED_DEP_FIELD_COUNT: usize = 2;
/// Hexadecimal characters in a SHA-256 digest.
const SHA256_HEX_LENGTH: usize = 64;
/// Version row every completion sentinel carries. Version 3 carries the epic
/// as a typed `owner/repo#N` reference rather than a bare number.
pub const COMPLETION_SENTINEL_VERSION: &str = "3";
/// Value the sentinel's proof row carries once verification has succeeded.
const GRAPH_VERIFIED_VALUE: &str = "true";

/// One stable, safe reason token for a refused epic operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EpicRefusal(&'static str);

impl EpicRefusal {
    /// Return the token the caller publishes as its `REASON=` row.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        self.0
    }
}

/// The record could not be read as a bounded, self-consistent proposal.
pub const INVALID_PROPOSAL_RECORD: EpicRefusal = EpicRefusal("invalid-proposal-record");
/// A drafted leaf identity does not hash its exact title and body.
pub const IDENTITY_MISMATCH: EpicRefusal = EpicRefusal("identity-mismatch");
/// A drafted leaf title does not carry its epic's exact prefix.
pub const MISSING_LEAF_PREFIX: EpicRefusal = EpicRefusal("missing-leaf-prefix");
/// A drafted leaf body does not begin with the fixed epic instruction.
pub const MISSING_LEAF_OPENING: EpicRefusal = EpicRefusal("missing-leaf-opening");
/// A drafted leaf carries an unknown or internally incomplete state.
pub const BAD_STATE: EpicRefusal = EpicRefusal("bad-state");
/// A number that must identify an issue was absent, non-decimal, or zero.
pub const INVALID_EPIC_REF: EpicRefusal = EpicRefusal("invalid-epic");
/// A leaf number that must identify an issue was absent, non-decimal, or zero.
pub const INVALID_LEAF_NUMBER: EpicRefusal = EpicRefusal("invalid-leaf");
/// A resolved leaf carried no URL.
pub const INVALID_RESOLVED_LEAF: EpicRefusal = EpicRefusal("invalid-resolved-leaf");
/// The record has more leaves than one epic may carry.
pub const LEAF_CAP_EXCEEDED: EpicRefusal = EpicRefusal("leaf-cap-exceeded");
/// The named identity is not in the record.
pub const UNKNOWN_LEAF_IDENTITY: EpicRefusal = EpicRefusal("unknown-leaf-identity");
/// The named leaf is already resolved and cannot re-enter flight.
pub const LEAF_ALREADY_RESOLVED: EpicRefusal = EpicRefusal("leaf-already-resolved");
/// Recovery found no single remote issue carrying the exact leaf contract.
pub const AMBIGUOUS_IN_FLIGHT_RECOVERY: EpicRefusal = EpicRefusal("ambiguous-in-flight-recovery");
/// The parent partition is not one bounded, generic, well-formed batch.
pub const INVALID_PREPARED_PARTITION: EpicRefusal = EpicRefusal("invalid-prepared-partition");
/// The parent partition or its edge list is larger than the bound.
pub const PREPARED_PARTITION_TOO_LARGE: EpicRefusal = EpicRefusal("prepared-partition-too-large");
/// A prepared edge row is not two distinct in-range one-based indices.
pub const INVALID_PREPARED_DEPENDENCIES: EpicRefusal = EpicRefusal("invalid-prepared-dependencies");
/// The prepared edges describe a cycle.
pub const PREPARED_DEPENDENCY_CYCLE: EpicRefusal = EpicRefusal("prepared-dependency-cycle");
/// `--approvals-lift` text that is not `lift-section` output, or a run id
/// that is not a single token.
pub const INVALID_APPROVALS_LIFT: EpicRefusal = EpicRefusal("invalid-approvals-lift");
/// The source issue is closed.
pub const CLOSED_INPUT: EpicRefusal = EpicRefusal("closed-input");
/// The source issue is a pull request or already carries a plan block.
pub const INCOMPATIBLE_INPUT: EpicRefusal = EpicRefusal("incompatible-input");
/// The source is an `[UMBRELLA]` or `[EPIC]` without a durable proposal record and cannot
/// be safely adopted.
pub const INCOMPATIBLE_EPIC: EpicRefusal = EpicRefusal("incompatible-epic");
/// The prepared-partition carve-out was requested for an ineligible source.
pub const INCOMPATIBLE_MANAGED_PARTITION: EpicRefusal =
    EpicRefusal("incompatible-managed-partition");
/// The final title or body does not carry the epic contract.
pub const INVALID_FINAL_EPIC: EpicRefusal = EpicRefusal("invalid-final-epic");
/// A recorded leaf is unresolved, off-contract, or drifted from its issue.
pub const INCOMPLETE_GRAPH_STATE: EpicRefusal = EpicRefusal("incomplete-graph-state");
/// The live prepared artifacts no longer prove the persisted record.
pub const STALE_PREPARED_PARTITION: EpicRefusal = EpicRefusal("stale-prepared-partition");
/// The sentinel is not the exact seven `KEY=value` rows a proof carries.
pub const INVALID_COMPLETION_SENTINEL: EpicRefusal = EpicRefusal("invalid-completion-sentinel");
/// The sentinel's rows disagree with the live artifacts it claims to prove.
pub const STALE_COMPLETION_SENTINEL: EpicRefusal = EpicRefusal("stale-completion-sentinel");

/// The bounded fields one epic source issue contributes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EpicSnapshot {
    pub repository: String,
    pub number: String,
    pub title: String,
    pub body: String,
    pub state: String,
    pub updated_at: String,
    /// Whether preparation proved this record-less epic is safe to adopt.
    pub adopted_epic: bool,
}

/// The path preparation selected for one source issue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpicSourceKind {
    /// A regular issue or approved managed partition that still needs conversion.
    Convertible,
    /// A managed epic that already carries its durable proposal record.
    Resumable,
    /// An external record-less epic whose empty graph makes adoption safe.
    AdoptedEpic,
}

impl EpicSourceKind {
    /// Report whether this source needs the guarded external-adoption mutation.
    #[must_use]
    pub const fn is_adopted(self) -> bool {
        matches!(self, Self::AdoptedEpic)
    }
}

/// Where one recorded leaf stands between proposal and native graph wiring.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LeafState {
    /// Approved but not yet handed to `/issue`.
    #[default]
    Pending,
    /// Handed to `/issue`; the remote outcome is not yet recorded.
    InFlight,
    /// Bound to one exact remote issue.
    Resolved,
}

impl LeafState {
    /// Render the token the record carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InFlight => "in-flight",
            Self::Resolved => "resolved",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "in-flight" => Some(Self::InFlight),
            "resolved" => Some(Self::Resolved),
            _ => None,
        }
    }
}

/// One recorded leaf, bound to the exact title and body it will carry.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExpectedLeaf {
    pub identity: String,
    pub title: String,
    pub body: String,
    pub state: LeafState,
    pub number: String,
    pub url: String,
    pub issue_id: String,
}

/// One recorded edge, expressed between leaf identities.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DependencyEdge {
    pub blocker: String,
    pub blocked: String,
}

/// The durable record one `/epic` run resumes from.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProposalRecord {
    pub epic: String,
    pub repository: String,
    pub expected_updated_at: String,
    pub common_context: String,
    pub leaves: Vec<ExpectedLeaf>,
    pub dependency_edges: Vec<DependencyEdge>,
    pub prepared_input_sha256: String,
    pub prepared_deps_sha256: String,
}

/// One leaf bound to the remote issue that now carries it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedLeaf {
    pub identity: String,
    pub number: String,
    pub url: String,
    pub issue_id: String,
}

/// One remote issue offered as an in-flight recovery match.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CandidateIssue {
    pub number: Option<u64>,
    pub url: String,
    pub title: String,
    pub body: String,
    pub issue_id: String,
}

/// One live GitHub issue the recorded graph is verified against.
///
/// A field the remote row could not supply as text arrives empty. Every
/// recorded leaf reaching verification already carries the fixed leaf title and
/// opening, so an empty field can only fail to match, never match by accident.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RemoteLeaf {
    pub number: String,
    pub title: String,
    pub body: String,
}

/// The seven rows one completion sentinel publishes, in the order it writes.
///
/// The parent that approved a partition reads this file to prove the child
/// consumed exactly that partition and nothing else, so every row is compared
/// rather than inspected: an unexpected value is staleness, not a message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletionSentinel {
    pub version: String,
    pub repository: String,
    /// The epic as a canonical typed GitHub reference, `owner/repo#N`.
    pub epic: String,
    pub prepared_input_sha256: String,
    pub prepared_deps_sha256: String,
    pub prepared_graph_sha256: String,
    pub graph_verified: String,
}

impl CompletionSentinel {
    /// The one decoding policy a completion proof is read under.
    const PARSE_OPTIONS: ParseOptions = ParseOptions {
        malformed_lines: MalformedLinePolicy::Reject,
        key_policy: Some(KeyPolicy::Wire),
        empty_keys: EmptyKeyPolicy::Keep,
        comments: CommentPolicy::Keep,
        key_whitespace: WhitespacePolicy::Preserve,
        value_whitespace: WhitespacePolicy::Preserve,
        cr_strip: CrStrip::None,
        duplicates: DuplicateInputPolicy::Reject,
    };

    /// Render the sentinel as the exact bytes an atomic publish writes.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = String::new();
        for (key, value) in self.rows() {
            let _ = writeln!(text, "{key}={value}");
        }
        text
    }

    /// Read one sentinel from its stored text.
    ///
    /// The proof is decoded through the shared `KEY=value` codec under the one
    /// policy this file allows: every record must be a well-formed pair, no key
    /// may repeat, and no carriage return or blank record may stand where a row
    /// belongs. Anything else is not a weaker proof, it is not a proof.
    ///
    /// # Errors
    /// Returns [`INVALID_COMPLETION_SENTINEL`] for a record that is not one
    /// `KEY=value` pair, a repeated key, any key set but the exact seven, or an
    /// `EPIC_REF` that is not a canonical `owner/repo#N` epic reference.
    pub fn parse(text: &str) -> Result<Self, EpicRefusal> {
        if text.contains('\r') || split_text_lines(text).iter().any(|line| line.is_empty()) {
            return Err(INVALID_COMPLETION_SENTINEL);
        }
        let document = KvDocument::parse(text, Self::PARSE_OPTIONS)
            .map_err(|_| INVALID_COMPLETION_SENTINEL)?;
        let mut rows: BTreeMap<&str, &str> = BTreeMap::new();
        for row in document.rows() {
            let _ = rows.insert(row.key(), row.value());
        }
        let mut parsed = Self {
            version: String::new(),
            repository: String::new(),
            epic: String::new(),
            prepared_input_sha256: String::new(),
            prepared_deps_sha256: String::new(),
            prepared_graph_sha256: String::new(),
            graph_verified: String::new(),
        };
        for (key, slot) in [
            ("EPIC_SENTINEL_VERSION", &mut parsed.version),
            ("REPOSITORY", &mut parsed.repository),
            ("EPIC_REF", &mut parsed.epic),
            ("PREPARED_INPUT_SHA256", &mut parsed.prepared_input_sha256),
            ("PREPARED_DEPS_SHA256", &mut parsed.prepared_deps_sha256),
            ("PREPARED_GRAPH_SHA256", &mut parsed.prepared_graph_sha256),
            ("GRAPH_VERIFIED", &mut parsed.graph_verified),
        ] {
            let value = rows.remove(key).ok_or(INVALID_COMPLETION_SENTINEL)?;
            slot.push_str(value);
        }
        if rows.is_empty() && is_canonical_github_epic_ref(&parsed.epic) {
            Ok(parsed)
        } else {
            Err(INVALID_COMPLETION_SENTINEL)
        }
    }

    /// Return the rows in publication order, keyed by their contract names.
    const fn rows(&self) -> [(&'static str, &str); 7] {
        [
            ("EPIC_SENTINEL_VERSION", self.version.as_str()),
            ("REPOSITORY", self.repository.as_str()),
            ("EPIC_REF", self.epic.as_str()),
            ("PREPARED_INPUT_SHA256", self.prepared_input_sha256.as_str()),
            ("PREPARED_DEPS_SHA256", self.prepared_deps_sha256.as_str()),
            ("PREPARED_GRAPH_SHA256", self.prepared_graph_sha256.as_str()),
            ("GRAPH_VERIFIED", self.graph_verified.as_str()),
        ]
    }
}

/// Report whether `text` is a GitHub epic reference in its one canonical
/// `owner/repo#N` spelling.
fn is_canonical_github_epic_ref(text: &str) -> bool {
    EpicRef::parse(text, &Forge::GitHub).is_ok_and(|reference| reference.to_string() == text)
}

/// Return the canonical `owner/repo#N` reference to one GitHub epic.
///
/// # Errors
/// Returns [`INVALID_EPIC_REF`] when the slug and number do not form one.
fn github_epic_ref(repository: &str, number: &str) -> Result<String, EpicRefusal> {
    let reference = format!("{repository}#{number}");
    if is_canonical_github_epic_ref(&reference) {
        Ok(reference)
    } else {
        Err(INVALID_EPIC_REF)
    }
}

/// Return how a leaf names its epic: `#N` for a GitHub issue number, and the
/// full `group&iid` reference for a GitLab group epic, whose leaves live in a
/// project rather than beside the epic.
fn leaf_epic_reference(epic: &str) -> String {
    if is_positive_decimal(epic) {
        format!("#{epic}")
    } else {
        epic.to_owned()
    }
}

/// Return the legacy umbrella-form first body line a direct leaf of `epic` carries.
/// Readers still accept it; writers emit [`epic_leaf_opening_text`].
#[must_use]
pub fn umbrella_leaf_opening_text(epic: &str) -> String {
    format!(
        "This is a leaf of umbrella {}. Read the umbrella in full before acting.",
        leaf_epic_reference(epic)
    )
}

/// Return the exact first body line every new direct leaf of `epic` carries.
///
/// `epic` is a GitHub issue number or a GitLab `group&iid` epic reference.
#[must_use]
pub fn epic_leaf_opening_text(epic: &str) -> String {
    format!(
        "This is a leaf of epic {}. Read the epic in full before acting.",
        leaf_epic_reference(epic)
    )
}

/// Return both first body lines a reader accepts for a direct leaf of `epic`,
/// legacy form first.
#[must_use]
pub fn leaf_opening_texts(epic: &str) -> [String; 2] {
    [
        umbrella_leaf_opening_text(epic),
        epic_leaf_opening_text(epic),
    ]
}

/// Report whether the first line of `body` is either accepted leaf opening for `epic`.
#[must_use]
pub fn first_line_opens_leaf(body: &str, epic: &str) -> bool {
    body.lines().next().is_some_and(|line| {
        leaf_opening_texts(epic)
            .iter()
            .any(|opening| opening == line)
    })
}

/// Report whether the first line of `body` is the epic leaf opening for `epic`,
/// the only opening a writer gives a new leaf.
#[must_use]
pub fn first_line_opens_new_leaf(body: &str, epic: &str) -> bool {
    body.lines().next() == Some(epic_leaf_opening_text(epic).as_str())
}

/// Report whether `body` carries a durable proposal record marker in either form.
///
/// This matches the bare token, as `/epic` classification always has; the
/// issue-mutation guard's `has_proposal_marker` keeps its stricter
/// `<!-- `-prefixed match.
#[must_use]
pub fn has_proposal_token(body: &str) -> bool {
    body.contains(UMBRELLA_PROPOSAL_TOKEN) || body.contains(EPIC_PROPOSAL_TOKEN)
}

/// Return a stable identity that excludes run-local paths and timestamps.
#[must_use]
pub fn leaf_identity(title: &str, body: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(title.trim_matches(is_python_whitespace).as_bytes());
    digest.update(b"\n");
    digest.update(body.as_bytes());
    hex(&digest.finalize())
}

fn text_sha256(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    let mut rendered = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(rendered, "{byte:02x}").expect("writing to a String cannot fail");
    }
    rendered
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == SHA256_HEX_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Report whether `title` names one of the two managed lifecycle partitions.
#[must_use]
pub fn is_managed_partition_title(title: &str) -> bool {
    MANAGED_PARTITION_PREFIXES
        .iter()
        .any(|prefix| title.starts_with(prefix))
}

/// Report whether `title` carries the `[UMBRELLA]` or `[EPIC]` identity prefix.
#[must_use]
pub fn is_epic_title(title: &str) -> bool {
    EPIC_TITLE_PREFIXES
        .iter()
        .any(|prefix| title.starts_with(prefix.trim_end()))
}

/// Return `title` without the exact `[UMBRELLA] ` or `[EPIC] ` prefix it starts
/// with, or `None` when it carries neither.
#[must_use]
pub fn strip_epic_title_prefix(title: &str) -> Option<&str> {
    EPIC_TITLE_PREFIXES
        .iter()
        .find_map(|prefix| title.strip_prefix(prefix))
}

/// Report whether `title` names a controlling epic after lifecycle prefixes.
///
/// Strips a leading `[IMPLEMENTING]` or `[DONE]` prefix, then accepts
/// `[UMBRELLA]`, `[EPIC]`, `[CHIEF UMBRELLA]`, or `[CHIEF EPIC]`. Audit and
/// complete flows use this to refuse nested epic children without treating
/// a chief parent as nesting.
#[must_use]
pub fn is_controlling_epic_title(title: &str) -> bool {
    let title = title
        .strip_prefix(IMPLEMENTING_PREFIX)
        .or_else(|| title.strip_prefix(DONE_PREFIX))
        .unwrap_or(title);
    strip_epic_title_prefix(title).is_some()
        || CHIEF_EPIC_TITLE_PREFIXES
            .iter()
            .any(|prefix| title.starts_with(prefix))
}

/// Report whether `title` has a non-empty title after an exact epic prefix.
fn is_adoptable_epic_title(title: &str) -> bool {
    strip_epic_title_prefix(title).is_some_and(|suffix| !suffix.trim().is_empty())
}

/// Report whether `title` names a leaf owned by one epic number.
#[must_use]
pub fn is_epic_leaf_title(title: &str, epic: &str) -> bool {
    title.starts_with(&format!("[LEAF OF {epic}]"))
}

/// Decide whether one source issue may become or resume an epic.
///
/// The prepared-partition path is the sole protected-title carve-out: an exact
/// `[DESIGNING]` or `[IMPLEMENTING]` source is accepted only with
/// `managed_partition`, and only that path may carry an existing plan block.
///
/// # Errors
/// Returns the refusal token for a closed, pull-request, plan-bearing, or
/// unsafe record-less epic source. `adoption_safe` must be independently
/// established from the live issue graph before a record-less epic is
/// accepted.
pub fn classify_epic_source(
    title: &str,
    body: &str,
    state: &str,
    managed_partition: bool,
    adoption_safe: bool,
) -> Result<EpicSourceKind, EpicRefusal> {
    if !state.eq_ignore_ascii_case("open") {
        return Err(CLOSED_INPUT);
    }
    let compatible_epic = is_epic_title(title) && has_proposal_token(body);
    if managed_partition && !is_managed_partition_title(title) && !compatible_epic {
        return Err(INCOMPATIBLE_MANAGED_PARTITION);
    }
    if title.starts_with(PULL_REQUEST_PREFIX)
        || (body.contains(PLAN_BLOCK_TOKEN) && !managed_partition && !compatible_epic)
    {
        return Err(INCOMPATIBLE_INPUT);
    }
    if is_epic_title(title) && !has_proposal_token(body) {
        if adoption_safe && !managed_partition && is_adoptable_epic_title(title) {
            return Ok(EpicSourceKind::AdoptedEpic);
        }
        return Err(INCOMPATIBLE_EPIC);
    }
    if compatible_epic {
        Ok(EpicSourceKind::Resumable)
    } else {
        Ok(EpicSourceKind::Convertible)
    }
}

/// Report whether `body` starts with either accepted leaf opening for `epic`.
fn body_opens_leaf(body: &str, epic: &str) -> bool {
    leaf_opening_texts(epic)
        .iter()
        .any(|opening| body.starts_with(opening.as_str()))
}

/// Report whether one recorded leaf still carries the fixed epic contract.
fn leaf_keeps_contract(leaf: &ExpectedLeaf, epic: &str) -> bool {
    is_epic_leaf_title(&leaf.title, epic) && body_opens_leaf(&leaf.body, epic)
}

fn string_field(row: &serde_json::Map<String, Value>, key: &str) -> Result<String, EpicRefusal> {
    match row.get(key) {
        Some(Value::String(value)) => Ok(value.clone()),
        _ => Err(INVALID_PROPOSAL_RECORD),
    }
}

fn optional_string_field(
    row: &serde_json::Map<String, Value>,
    key: &str,
    default: &str,
) -> Result<String, EpicRefusal> {
    match row.get(key) {
        None => Ok(default.to_owned()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(_) => Err(INVALID_PROPOSAL_RECORD),
    }
}

fn expected_leaf(value: &Value) -> Result<ExpectedLeaf, EpicRefusal> {
    let row = value.as_object().ok_or(INVALID_PROPOSAL_RECORD)?;
    let identity = string_field(row, "identity")?;
    let title = string_field(row, "title")?;
    let body = string_field(row, "body")?;
    let state = optional_string_field(row, "state", "pending")?;
    let number = optional_string_field(row, "number", "")?;
    let url = optional_string_field(row, "url", "")?;
    let issue_id = optional_string_field(row, "issue_id", "")?;
    let state = LeafState::parse(&state).ok_or(INVALID_PROPOSAL_RECORD)?;
    if leaf_identity(&title, &body) != identity {
        return Err(INVALID_PROPOSAL_RECORD);
    }
    if state == LeafState::Resolved
        && (number.is_empty()
            || !number.bytes().all(|byte| byte.is_ascii_digit())
            || url.is_empty())
    {
        return Err(INVALID_PROPOSAL_RECORD);
    }
    Ok(ExpectedLeaf {
        identity,
        title,
        body,
        state,
        number,
        url,
        issue_id,
    })
}

/// Read one durable proposal record from its JSON text.
///
/// The record is self-proving: every leaf identity is recomputed from the exact
/// title and body it names, duplicate identities are refused, and the edge set
/// must reference only recorded leaves and describe no cycle. The repository
/// slug is validated by the caller, which owns the slug grammar.
///
/// # Errors
/// Returns [`INVALID_PROPOSAL_RECORD`] for any malformed or self-inconsistent
/// record and [`INVALID_EPIC_REF`] for a non-positive epic number.
pub fn parse_proposal(text: &str) -> Result<ProposalRecord, EpicRefusal> {
    parse_inline_proposal(text, is_positive_decimal)
}

/// Read one durable proposal record of a GitLab group epic.
///
/// The record has the GitHub record's grammar, but its `epic` is the epic's
/// full `group&iid` reference and its `repository` is the project path the
/// leaves are filed in. The caller validates the project path.
///
/// # Errors
/// As [`parse_proposal`], with [`INVALID_EPIC_REF`] for an `epic` that is not
/// a GitLab epic reference in its canonical spelling.
pub fn parse_gitlab_proposal(text: &str) -> Result<ProposalRecord, EpicRefusal> {
    parse_inline_proposal(text, is_canonical_gitlab_epic_ref)
}

/// Report whether `text` is a GitLab group epic reference, `group/sub&iid`,
/// in its one canonical spelling.
#[must_use]
pub fn is_canonical_gitlab_epic_ref(text: &str) -> bool {
    matches!(
        GitLabReference::parse(text),
        Ok(GitLabReference::Epic { group, iid }) if format!("{group}&{iid}") == text
    )
}

fn parse_inline_proposal(
    text: &str,
    epic_is_valid: impl Fn(&str) -> bool,
) -> Result<ProposalRecord, EpicRefusal> {
    let value: Value = serde_json::from_str(text).map_err(|_| INVALID_PROPOSAL_RECORD)?;
    if value.get("version").is_some_and(|version| version != 1) {
        return Err(INVALID_PROPOSAL_RECORD);
    }
    parse_proposal_with(&value, epic_is_valid)
}

fn parse_proposal_with(
    value: &Value,
    epic_is_valid: impl Fn(&str) -> bool,
) -> Result<ProposalRecord, EpicRefusal> {
    let row = value.as_object().ok_or(INVALID_PROPOSAL_RECORD)?;
    let epic = match (
        row.contains_key(PROPOSAL_EPIC_KEY),
        row.contains_key(LEGACY_PROPOSAL_EPIC_KEY),
    ) {
        (true, false) => string_field(row, PROPOSAL_EPIC_KEY)?,
        (false, true) => string_field(row, LEGACY_PROPOSAL_EPIC_KEY)?,
        _ => return Err(INVALID_PROPOSAL_RECORD),
    };
    let repository = string_field(row, "repository")?;
    let expected_updated_at = string_field(row, "expected_updated_at")?;
    let common_context = string_field(row, "common_context")?;
    let leaves_value = row.get("leaves").ok_or(INVALID_PROPOSAL_RECORD)?;
    let rows = leaves_value.as_array().ok_or(INVALID_PROPOSAL_RECORD)?;
    if rows.is_empty() || rows.len() > MAX_EPIC_LEAVES {
        return Err(INVALID_PROPOSAL_RECORD);
    }
    let leaves = rows
        .iter()
        .map(expected_leaf)
        .collect::<Result<Vec<ExpectedLeaf>, EpicRefusal>>()?;
    let identities: BTreeSet<&str> = leaves.iter().map(|leaf| leaf.identity.as_str()).collect();
    if identities.len() != leaves.len() {
        return Err(INVALID_PROPOSAL_RECORD);
    }
    let mut edges = Vec::new();
    let edge_rows: &[Value] = match row.get("dependency_edges") {
        None => &[],
        Some(Value::Array(items)) => items,
        Some(_) => return Err(INVALID_PROPOSAL_RECORD),
    };
    for item in edge_rows {
        let edge = item.as_object().ok_or(INVALID_PROPOSAL_RECORD)?;
        let upstream = string_field(edge, "blocker")?;
        let downstream = string_field(edge, "blocked")?;
        if upstream == downstream
            || !identities.contains(upstream.as_str())
            || !identities.contains(downstream.as_str())
        {
            return Err(INVALID_PROPOSAL_RECORD);
        }
        edges.push(DependencyEdge {
            blocker: upstream,
            blocked: downstream,
        });
    }
    validate_dependency_graph(&leaves, &edges, INVALID_PROPOSAL_RECORD)?;
    let prepared_input_sha256 = optional_string_field(row, "prepared_input_sha256", "")?;
    let prepared_deps_sha256 = optional_string_field(row, "prepared_deps_sha256", "")?;
    if prepared_input_sha256.is_empty() != prepared_deps_sha256.is_empty()
        || (!prepared_input_sha256.is_empty()
            && (!is_sha256_hex(&prepared_input_sha256) || !is_sha256_hex(&prepared_deps_sha256)))
    {
        return Err(INVALID_PROPOSAL_RECORD);
    }
    if !epic_is_valid(&epic) {
        return Err(INVALID_EPIC_REF);
    }
    Ok(ProposalRecord {
        epic,
        repository,
        expected_updated_at,
        common_context,
        leaves,
        dependency_edges: edges,
        prepared_input_sha256,
        prepared_deps_sha256,
    })
}

/// Read a caller-drafted proposal and name the leaf invariant it violates.
///
/// The durable parser intentionally keeps one compatibility refusal for old
/// records. The public drafting boundary can be more precise: it checks the
/// values an author can repair before falling back to the durable grammar.
///
/// # Errors
/// Returns a specific leaf-contract refusal when identity, lifecycle state,
/// title prefix, or opening text is wrong. Other malformed records retain
/// [`INVALID_PROPOSAL_RECORD`] or [`INVALID_EPIC_REF`].
pub fn parse_drafted_proposal(text: &str) -> Result<ProposalRecord, EpicRefusal> {
    let value: Value = serde_json::from_str(text).map_err(|_| INVALID_PROPOSAL_RECORD)?;
    let row = value.as_object().ok_or(INVALID_PROPOSAL_RECORD)?;
    let leaves = row
        .get("leaves")
        .and_then(Value::as_array)
        .ok_or(INVALID_PROPOSAL_RECORD)?;
    for value in leaves {
        let leaf = value.as_object().ok_or(INVALID_PROPOSAL_RECORD)?;
        let identity = string_field(leaf, "identity")?;
        let title = string_field(leaf, "title")?;
        let body = string_field(leaf, "body")?;
        if leaf_identity(&title, &body) != identity {
            return Err(IDENTITY_MISMATCH);
        }
        let state = optional_string_field(leaf, "state", "pending")?;
        let Some(state) = LeafState::parse(&state) else {
            return Err(BAD_STATE);
        };
        if state == LeafState::Resolved {
            let number = optional_string_field(leaf, "number", "")?;
            let url = optional_string_field(leaf, "url", "")?;
            if number.is_empty()
                || !number.bytes().all(|byte| byte.is_ascii_digit())
                || url.is_empty()
            {
                return Err(BAD_STATE);
            }
        }
    }
    let record = parse_proposal(text)?;
    let prefix = format!("[LEAF OF {}] ", record.epic);
    if record
        .leaves
        .iter()
        .any(|leaf| !leaf.title.starts_with(&prefix))
    {
        return Err(MISSING_LEAF_PREFIX);
    }
    if record
        .leaves
        .iter()
        .any(|leaf| !body_opens_leaf(&leaf.body, &record.epic))
    {
        return Err(MISSING_LEAF_OPENING);
    }
    Ok(record)
}

/// Refuse a duplicated, self-referential, dangling, or cyclic edge set.
fn validate_dependency_graph(
    leaves: &[ExpectedLeaf],
    edges: &[DependencyEdge],
    reason: EpicRefusal,
) -> Result<(), EpicRefusal> {
    let identities: BTreeSet<&str> = leaves.iter().map(|leaf| leaf.identity.as_str()).collect();
    let unique: BTreeSet<&DependencyEdge> = edges.iter().collect();
    if unique.len() != edges.len()
        || edges.iter().any(|edge| {
            edge.blocker == edge.blocked
                || !identities.contains(edge.blocker.as_str())
                || !identities.contains(edge.blocked.as_str())
        })
    {
        return Err(reason);
    }
    let mut blocked_by: BTreeMap<&str, usize> =
        identities.iter().map(|identity| (*identity, 0)).collect();
    let mut unblocks: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges {
        *blocked_by.get_mut(edge.blocked.as_str()).ok_or(reason)? += 1;
        unblocks
            .entry(edge.blocker.as_str())
            .or_default()
            .push(edge.blocked.as_str());
    }
    let mut ready: Vec<&str> = blocked_by
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(identity, _)| *identity)
        .collect();
    let mut ordered = 0_usize;
    while let Some(identity) = ready.pop() {
        ordered += 1;
        for next in unblocks.get(identity).map_or_default(Vec::as_slice) {
            let count = blocked_by.get_mut(*next).ok_or(reason)?;
            *count -= 1;
            if *count == 0 {
                ready.push(next);
            }
        }
    }
    if ordered == identities.len() {
        Ok(())
    } else {
        Err(reason)
    }
}

/// Render one record as the exact bytes Python's `json.dumps` produced.
///
/// Keys are sorted, separators are compact, and every non-ASCII scalar and
/// every character Python escaped is escaped the same way, so a record written
/// by either runtime reads identically in the other.
#[must_use]
pub fn render_proposal(record: &ProposalRecord) -> String {
    let mut text = String::new();
    text.push('{');
    push_pair(&mut text, "common_context", &record.common_context, true);
    text.push_str(",\"dependency_edges\":[");
    for (index, edge) in record.dependency_edges.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push('{');
        push_pair(&mut text, "blocked", &edge.blocked, true);
        text.push(',');
        push_pair(&mut text, "blocker", &edge.blocker, true);
        text.push('}');
    }
    text.push_str("],");
    push_pair(&mut text, PROPOSAL_EPIC_KEY, &record.epic, true);
    text.push(',');
    push_pair(
        &mut text,
        "expected_updated_at",
        &record.expected_updated_at,
        true,
    );
    text.push_str(",\"leaves\":[");
    for (index, leaf) in record.leaves.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push('{');
        push_pair(&mut text, "body", &leaf.body, true);
        text.push(',');
        push_pair(&mut text, "identity", &leaf.identity, true);
        text.push(',');
        push_pair(&mut text, "issue_id", &leaf.issue_id, true);
        text.push(',');
        push_pair(&mut text, "number", &leaf.number, true);
        text.push(',');
        push_pair(&mut text, "state", leaf.state.as_str(), true);
        text.push(',');
        push_pair(&mut text, "title", &leaf.title, true);
        text.push(',');
        push_pair(&mut text, "url", &leaf.url, true);
        text.push('}');
    }
    text.push_str("],");
    push_pair(
        &mut text,
        "prepared_deps_sha256",
        &record.prepared_deps_sha256,
        true,
    );
    text.push(',');
    push_pair(
        &mut text,
        "prepared_input_sha256",
        &record.prepared_input_sha256,
        true,
    );
    text.push(',');
    push_pair(&mut text, "repository", &record.repository, true);
    text.push_str(",\"version\":1}\n");
    text
}

/// Render one source snapshot the way `json.dumps(..., sort_keys=True)` did.
///
/// The snapshot handoff kept Python's default separators, so this renderer does
/// too; only the record above is compact. The adoption-only `source` field is
/// additive, so every pre-existing source shape remains byte-compatible.
#[must_use]
pub fn render_snapshot(snapshot: &EpicSnapshot) -> String {
    let mut text = String::new();
    text.push('{');
    let mut field_count = 0;
    let mut push_field = |key: &str, value: &str| {
        if field_count > 0 {
            text.push_str(", ");
        }
        push_pair(&mut text, key, value, false);
        field_count += 1;
    };
    for (key, value) in [
        ("body", &snapshot.body),
        ("number", &snapshot.number),
        ("repository", &snapshot.repository),
    ] {
        push_field(key, value);
    }
    if snapshot.adopted_epic {
        push_field("source", ADOPTED_EPIC_SOURCE);
    }
    for (key, value) in [
        ("state", &snapshot.state),
        ("title", &snapshot.title),
        ("updated_at", &snapshot.updated_at),
    ] {
        push_field(key, value);
    }
    text.push_str("}\n");
    text
}

fn push_pair(text: &mut String, key: &str, value: &str, compact: bool) {
    push_json_string(text, key);
    text.push(':');
    if !compact {
        text.push(' ');
    }
    push_json_string(text, value);
}

/// Escape one string the way Python's `json.dumps` with `ensure_ascii` did.
fn push_json_string(text: &mut String, value: &str) {
    text.push('"');
    for character in value.chars() {
        match character {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\u{8}' => text.push_str("\\b"),
            '\u{c}' => text.push_str("\\f"),
            ' '..='~' => text.push(character),
            other => {
                let mut units = [0; 2];
                for unit in other.encode_utf16(&mut units) {
                    write!(text, "\\u{unit:04x}").expect("writing to a String cannot fail");
                }
            }
        }
    }
    text.push('"');
}

/// Read the parent-approved edge list as identity edges over `leaves`.
fn prepared_edges(
    deps_text: &str,
    leaves: &[ExpectedLeaf],
) -> Result<Vec<DependencyEdge>, EpicRefusal> {
    if deps_text.contains('\r') {
        return Err(INVALID_PREPARED_DEPENDENCIES);
    }
    let mut edges = Vec::new();
    let mut seen = BTreeSet::new();
    for line in split_text_lines(deps_text) {
        if line.is_empty() {
            return Err(INVALID_PREPARED_DEPENDENCIES);
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != PREPARED_DEP_FIELD_COUNT {
            return Err(INVALID_PREPARED_DEPENDENCIES);
        }
        let mut indices = [0_usize; PREPARED_DEP_FIELD_COUNT];
        for (slot, part) in indices.iter_mut().zip(parts) {
            *slot = parse_dependency_index(part, leaves.len())?;
        }
        let [upstream, downstream] = indices;
        if upstream == downstream || !seen.insert((upstream, downstream)) {
            return Err(INVALID_PREPARED_DEPENDENCIES);
        }
        edges.push(DependencyEdge {
            blocker: leaves[upstream - 1].identity.clone(),
            blocked: leaves[downstream - 1].identity.clone(),
        });
    }
    validate_dependency_graph(leaves, &edges, PREPARED_DEPENDENCY_CYCLE)?;
    Ok(edges)
}

fn parse_dependency_index(part: &str, leaves: usize) -> Result<usize, EpicRefusal> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(INVALID_PREPARED_DEPENDENCIES);
    }
    let index: usize = part.parse().map_err(|_| INVALID_PREPARED_DEPENDENCIES)?;
    if index < 1 || index > leaves {
        return Err(INVALID_PREPARED_DEPENDENCIES);
    }
    Ok(index)
}

/// Convert one validated parent partition into exact epic leaf records.
///
/// The returned batch is the exact text `/issue` will read, and it is proven by
/// re-parsing it: a title or body that would not survive the round trip refuses
/// here rather than filing a leaf whose remote content differs from the record.
///
/// Every leaf opens with the epic form of the fixed instruction.
///
/// # Errors
/// Returns the bound, grammar, duplicate, edge, or cycle refusal token.
pub fn prepare_proposal_from_batch(
    snapshot: &EpicSnapshot,
    input_text: &str,
    deps_text: &str,
) -> Result<(ProposalRecord, String), EpicRefusal> {
    prepare_proposal_with_opening(
        snapshot,
        input_text,
        deps_text,
        &epic_leaf_opening_text(&snapshot.number),
        false,
    )
}

/// Compose the leaves of a GitLab group epic from one drafted batch.
///
/// `snapshot.number` is the epic's `group&iid` reference and
/// `snapshot.repository` the project the leaves are filed in. Each leaf is
/// titled `[LEAF OF group&iid] <title>` and opens with
/// [`epic_leaf_opening_text`]. A body line GitLab would run as a quick action
/// gets the backslash `/issue` adds on GitLab before the identity is hashed,
/// so the recorded body is the exact body GitLab stores.
///
/// # Errors
/// As [`prepare_proposal_from_batch`], plus [`INVALID_EPIC_REF`] when
/// `snapshot.number` is not a GitLab epic reference.
pub fn prepare_gitlab_proposal(
    snapshot: &EpicSnapshot,
    input_text: &str,
    deps_text: &str,
) -> Result<(ProposalRecord, String), EpicRefusal> {
    if !is_canonical_gitlab_epic_ref(&snapshot.number) {
        return Err(INVALID_EPIC_REF);
    }
    prepare_proposal_with_opening(
        snapshot,
        input_text,
        deps_text,
        &epic_leaf_opening_text(&snapshot.number),
        true,
    )
}

/// A drafted leaf batch with `/epic --approvals-lift`'s addition after each
/// leaf body (#9201).
///
/// The addition is the note for `kept`, or the section and
/// `<!-- larch:filed-by epic <run> <ordinal> -->` for `lift`, the ordinal
/// counting leaves from 1. The batch is unchanged for `none`. It runs before
/// the leaves are composed, so the recorded bodies and identities, and so
/// in-flight recovery, already carry the addition.
///
/// # Errors
/// Returns [`INVALID_PREPARED_PARTITION`] for a batch that is not a generic
/// batch of well-formed items, and [`INVALID_APPROVALS_LIFT`] for a `run` that
/// is not a single token.
pub fn lift_drafted_batch(
    input_text: &str,
    addition: &crate::implement_epic::lift::Addition,
    run: &str,
) -> Result<String, EpicRefusal> {
    if *addition == crate::implement_epic::lift::Addition::None {
        return Ok(input_text.to_owned());
    }
    let parsed = parse_issue_input(input_text);
    if parsed.mode != InputMode::Generic || parsed.items.iter().any(|item| item.malformed) {
        return Err(INVALID_PREPARED_PARTITION);
    }
    let mut parts = Vec::with_capacity(parsed.items.len());
    for (position, item) in parsed.items.iter().enumerate() {
        let title = item.title.trim_matches(is_python_whitespace);
        let body = addition
            .apply(
                item.body.trim_matches(is_python_whitespace),
                "epic",
                run,
                &(position + 1).to_string(),
            )
            .map_err(|_| INVALID_APPROVALS_LIFT)?;
        parts.push(format!("### {title}\n\n{body}"));
    }
    Ok(format!("{}\n", parts.join("\n")))
}

/// Convert one partition into leaf records that open with `opening`.
///
/// `escape_quick_actions` applies GitLab's quick-action escape to each leaf body.
fn prepare_proposal_with_opening(
    snapshot: &EpicSnapshot,
    input_text: &str,
    deps_text: &str,
    opening: &str,
    escape_quick_actions: bool,
) -> Result<(ProposalRecord, String), EpicRefusal> {
    if input_text.len() > MAX_PREPARED_INPUT_BYTES || deps_text.len() > MAX_PREPARED_DEPS_BYTES {
        return Err(PREPARED_PARTITION_TOO_LARGE);
    }
    let parsed = parse_issue_input(input_text);
    if parsed.mode != InputMode::Generic
        || parsed.items.len() < MIN_PREPARED_LEAVES
        || parsed.items.len() > MAX_EPIC_LEAVES
        || parsed.items.iter().any(|item| {
            item.malformed
                || item.title.trim_matches(is_python_whitespace).is_empty()
                || item.body.trim_matches(is_python_whitespace).is_empty()
                || item
                    .title
                    .trim_start_matches(is_python_whitespace)
                    .to_lowercase()
                    .starts_with("[leaf of ")
        })
    {
        return Err(INVALID_PREPARED_PARTITION);
    }
    let mut leaves = Vec::with_capacity(parsed.items.len());
    let mut batch_parts = Vec::with_capacity(parsed.items.len());
    for item in &parsed.items {
        let base_title = item.title.trim_matches(is_python_whitespace);
        let leaf_title = format!("[LEAF OF {}] {base_title}", snapshot.number);
        let item_body = item.body.trim_matches(is_python_whitespace);
        let leaf_body = if escape_quick_actions {
            format!("{opening}\n\n{}", gitlab_escape_quick_actions(item_body))
        } else {
            format!("{opening}\n\n{item_body}")
        };
        batch_parts.push(format!("### {base_title}\n\n{leaf_body}"));
        leaves.push(ExpectedLeaf {
            identity: leaf_identity(&leaf_title, &leaf_body),
            title: leaf_title,
            body: leaf_body,
            ..ExpectedLeaf::default()
        });
    }
    let identities: BTreeSet<&str> = leaves.iter().map(|leaf| leaf.identity.as_str()).collect();
    if identities.len() != leaves.len() {
        return Err(INVALID_PREPARED_PARTITION);
    }
    let record = ProposalRecord {
        epic: snapshot.number.clone(),
        repository: snapshot.repository.clone(),
        expected_updated_at: snapshot.updated_at.clone(),
        common_context: snapshot.body.clone(),
        dependency_edges: prepared_edges(deps_text, &leaves)?,
        prepared_input_sha256: text_sha256(input_text),
        prepared_deps_sha256: text_sha256(deps_text),
        leaves,
    };
    let issue_input = format!("{}\n", batch_parts.join("\n"));
    let round_trip = parse_issue_input(&issue_input);
    let prefix = format!("[LEAF OF {}] ", snapshot.number);
    if round_trip.mode != InputMode::Generic
        || round_trip.items.len() != record.leaves.len()
        || round_trip
            .items
            .iter()
            .zip(&record.leaves)
            .any(|(item, leaf)| {
                item.title.trim_matches(is_python_whitespace)
                    != leaf.title.strip_prefix(&prefix).unwrap_or(&leaf.title)
                    || item.body != leaf.body
            })
    {
        return Err(INVALID_PREPARED_PARTITION);
    }
    Ok((record, issue_input))
}

/// Return the record with one named leaf moved into flight.
///
/// # Errors
/// Returns [`UNKNOWN_LEAF_IDENTITY`] for an absent identity and
/// [`LEAF_ALREADY_RESOLVED`] for a leaf that is already bound to an issue.
pub fn mark_leaf_in_flight(
    record: &ProposalRecord,
    identity: &str,
) -> Result<ProposalRecord, EpicRefusal> {
    let mut updated = record.clone();
    let leaf = updated
        .leaves
        .iter_mut()
        .find(|leaf| leaf.identity == identity)
        .ok_or(UNKNOWN_LEAF_IDENTITY)?;
    if leaf.state == LeafState::Resolved {
        return Err(LEAF_ALREADY_RESOLVED);
    }
    leaf.state = LeafState::InFlight;
    Ok(updated)
}

/// Return the record with one named leaf bound to its remote issue.
///
/// # Errors
/// Returns [`INVALID_LEAF_NUMBER`] or [`INVALID_RESOLVED_LEAF`] for an
/// unusable binding and [`UNKNOWN_LEAF_IDENTITY`] for an absent identity.
pub fn record_leaf_resolved(
    record: &ProposalRecord,
    resolved: &ResolvedLeaf,
) -> Result<ProposalRecord, EpicRefusal> {
    if !is_positive_decimal(&resolved.number) {
        return Err(INVALID_LEAF_NUMBER);
    }
    if resolved.url.is_empty() {
        return Err(INVALID_RESOLVED_LEAF);
    }
    let mut updated = record.clone();
    let leaf = updated
        .leaves
        .iter_mut()
        .find(|leaf| leaf.identity == resolved.identity)
        .ok_or(UNKNOWN_LEAF_IDENTITY)?;
    leaf.state = LeafState::Resolved;
    leaf.number.clone_from(&resolved.number);
    leaf.url.clone_from(&resolved.url);
    leaf.issue_id.clone_from(&resolved.issue_id);
    Ok(updated)
}

/// Resolve exactly one remote issue matching the immutable in-flight contract.
///
/// Recovery is deliberately all-or-nothing: a leaf that is not in flight, has
/// lost its title or opening contract, or matches zero or several remote issues
/// refuses rather than binding the record to a plausible neighbour.
///
/// # Errors
/// Returns [`AMBIGUOUS_IN_FLIGHT_RECOVERY`] whenever the match is not unique.
pub fn reconcile_in_flight(
    record: &ProposalRecord,
    identity: &str,
    candidates: &[CandidateIssue],
) -> Result<ResolvedLeaf, EpicRefusal> {
    let leaf = record
        .leaves
        .iter()
        .find(|leaf| leaf.identity == identity)
        .ok_or(AMBIGUOUS_IN_FLIGHT_RECOVERY)?;
    if leaf.state != LeafState::InFlight || !leaf_keeps_contract(leaf, &record.epic) {
        return Err(AMBIGUOUS_IN_FLIGHT_RECOVERY);
    }
    let mut matches = candidates.iter().filter(|candidate| {
        candidate.title == leaf.title
            && candidate.body == leaf.body
            && candidate.number.is_some()
            && !candidate.url.is_empty()
    });
    let (Some(candidate), None) = (matches.next(), matches.next()) else {
        return Err(AMBIGUOUS_IN_FLIGHT_RECOVERY);
    };
    Ok(ResolvedLeaf {
        identity: identity.to_owned(),
        number: candidate.number.unwrap_or_default().to_string(),
        url: candidate.url.clone(),
        issue_id: candidate.issue_id.clone(),
    })
}

/// Refuse a final epic that would lose its prefix or its durable record, or
/// that a writer would emit in the legacy form.
///
/// This is the last check standing between a live managed issue and a title or
/// body a resumed run could no longer recognize as an epic, so it runs before
/// the mutation rather than after it. A new epic is titled `[EPIC] <title>`.
/// Adoption keeps the exact existing title, so an `adopted` epic may keep its
/// legacy `[UMBRELLA]` prefix. Either way the body carries the new
/// `<!-- larch:epic-proposal` record marker.
///
/// # Errors
/// Returns [`INVALID_FINAL_EPIC`] for a title without the required prefix
/// or a body without the epic proposal marker.
pub fn validate_final_epic(title: &str, body: &str, adopted: bool) -> Result<(), EpicRefusal> {
    let titled = if adopted {
        is_adoptable_epic_title(title)
    } else {
        title
            .strip_prefix(EPIC_PREFIX)
            .is_some_and(|suffix| !suffix.trim().is_empty())
    };
    if titled && body.contains(EPIC_PROPOSAL_MARKER) {
        Ok(())
    } else {
        Err(INVALID_FINAL_EPIC)
    }
}

/// Prove every recorded leaf is resolved, on contract, and unchanged remotely.
///
/// Verification is all-or-nothing on purpose: the epic is only complete
/// when each recorded leaf names exactly one live issue whose title and body
/// are still the exact bytes the record bound the leaf to. One unresolved leaf,
/// one leaf that lost its `[LEAF OF N]` title or fixed opening, one number that
/// matches no issue or several, or one byte of drift refuses the whole graph.
///
/// # Errors
/// Returns [`INCOMPLETE_GRAPH_STATE`] for every one of those outcomes.
pub fn verify_graph_state(
    record: &ProposalRecord,
    remote: &[RemoteLeaf],
) -> Result<(), EpicRefusal> {
    for leaf in &record.leaves {
        if leaf.state != LeafState::Resolved || !leaf_keeps_contract(leaf, &record.epic) {
            return Err(INCOMPLETE_GRAPH_STATE);
        }
        let mut matches = remote.iter().filter(|row| row.number == leaf.number);
        let (Some(row), None) = (matches.next(), matches.next()) else {
            return Err(INCOMPLETE_GRAPH_STATE);
        };
        if row.title != leaf.title || row.body != leaf.body {
            return Err(INCOMPLETE_GRAPH_STATE);
        }
    }
    Ok(())
}

/// Return the digest of the record's deterministic leaf and edge shape.
///
/// Only the fields a partition fixes are hashed. The run-local state a leaf
/// accumulates — its number, URL, node id, and lifecycle — is deliberately
/// excluded, so the same approved partition hashes identically before the
/// first leaf is filed and after the last one is bound.
fn prepared_graph_sha256(record: &ProposalRecord) -> String {
    let mut text = String::from("{\"dependency_edges\":[");
    for (index, edge) in record.dependency_edges.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push('{');
        push_pair(&mut text, "blocked", &edge.blocked, true);
        text.push(',');
        push_pair(&mut text, "blocker", &edge.blocker, true);
        text.push('}');
    }
    text.push_str("],\"leaves\":[");
    for (index, leaf) in record.leaves.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push('{');
        push_pair(&mut text, "body", &leaf.body, true);
        text.push(',');
        push_pair(&mut text, "identity", &leaf.identity, true);
        text.push(',');
        push_pair(&mut text, "title", &leaf.title, true);
        text.push('}');
    }
    text.push_str("]}");
    text_sha256(&text)
}

/// Report whether two records describe the same fixed leaves and edges.
fn same_immutable_shape(left: &ProposalRecord, right: &ProposalRecord) -> bool {
    left.dependency_edges == right.dependency_edges
        && left.leaves.len() == right.leaves.len()
        && left.leaves.iter().zip(&right.leaves).all(|(one, other)| {
            one.identity == other.identity && one.title == other.title && one.body == other.body
        })
}

/// Compose the sentinel one proven partition authorizes.
fn completion_sentinel(
    repository: &str,
    epic: &str,
    input_text: &str,
    deps_text: &str,
    graph: &ProposalRecord,
) -> Result<CompletionSentinel, EpicRefusal> {
    Ok(CompletionSentinel {
        version: COMPLETION_SENTINEL_VERSION.to_owned(),
        repository: repository.to_owned(),
        epic: github_epic_ref(repository, epic)?,
        prepared_input_sha256: text_sha256(input_text),
        prepared_deps_sha256: text_sha256(deps_text),
        prepared_graph_sha256: prepared_graph_sha256(graph),
        graph_verified: GRAPH_VERIFIED_VALUE.to_owned(),
    })
}

/// Prove the live prepared artifacts still are the ones the record was built
/// from, and return the sentinel that proof authorizes.
///
/// A record with no prepared hashes never came from a parent partition, so it
/// can authorize no completion sentinel at all. Beyond the two hashes the shape
/// is recomputed from the live batch and compared, so an edit that happens to
/// preserve a hash still cannot pass.
///
/// A record persisted before the epic writer switch carries the legacy leaf
/// opening, so its shape is also compared against the batch rebuilt with that
/// opening. The sentinel always fingerprints the epic-form rebuild, which is
/// what the parent's [`expected_completion_sentinel`] recomputes.
///
/// # Errors
/// Returns [`STALE_PREPARED_PARTITION`] when the live artifacts disagree with
/// the record, or the batch refusal when they no longer parse as a partition.
pub fn completion_sentinel_for_record(
    record: &ProposalRecord,
    input_text: &str,
    deps_text: &str,
) -> Result<CompletionSentinel, EpicRefusal> {
    let snapshot = EpicSnapshot {
        repository: record.repository.clone(),
        number: record.epic.clone(),
        title: String::new(),
        body: record.common_context.clone(),
        state: String::from("OPEN"),
        updated_at: record.expected_updated_at.clone(),
        adopted_epic: false,
    };
    let (expected, _issue_input) = prepare_proposal_from_batch(&snapshot, input_text, deps_text)?;
    let same_shape = same_immutable_shape(record, &expected) || {
        let (legacy, _issue_input) = prepare_proposal_with_opening(
            &snapshot,
            input_text,
            deps_text,
            &umbrella_leaf_opening_text(&record.epic),
            false,
        )?;
        same_immutable_shape(record, &legacy)
    };
    if record.prepared_input_sha256.is_empty()
        || text_sha256(input_text) != record.prepared_input_sha256
        || text_sha256(deps_text) != record.prepared_deps_sha256
        || !same_shape
    {
        return Err(STALE_PREPARED_PARTITION);
    }
    completion_sentinel(
        &record.repository,
        &record.epic,
        input_text,
        deps_text,
        &expected,
    )
}

/// Return the sentinel one repository, epic, and live partition must carry.
///
/// The parent holds no proposal record — it holds the batch it approved — so
/// the expected shape is rebuilt from that batch alone and compared row by row
/// against the sentinel the child published.
///
/// # Errors
/// Returns the batch refusal when the live artifacts are not one partition,
/// and [`INVALID_EPIC_REF`] when the slug and number form no epic
/// reference.
pub fn expected_completion_sentinel(
    repository: &str,
    epic: &str,
    input_text: &str,
    deps_text: &str,
) -> Result<CompletionSentinel, EpicRefusal> {
    let snapshot = EpicSnapshot {
        repository: repository.to_owned(),
        number: epic.to_owned(),
        state: String::from("OPEN"),
        ..EpicSnapshot::default()
    };
    let (record, _issue_input) = prepare_proposal_from_batch(&snapshot, input_text, deps_text)?;
    completion_sentinel(repository, epic, input_text, deps_text, &record)
}

/// Refuse a record that carries more leaves than one epic may wire.
///
/// # Errors
/// Returns [`LEAF_CAP_EXCEEDED`] above the bound.
pub const fn check_leaf_cap(record: &ProposalRecord) -> Result<(), EpicRefusal> {
    if record.leaves.len() > MAX_EPIC_LEAVES {
        return Err(LEAF_CAP_EXCEEDED);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ADOPTED_EPIC_SOURCE, AMBIGUOUS_IN_FLIGHT_RECOVERY, BAD_STATE, CLOSED_INPUT,
        COMPLETION_SENTINEL_VERSION, CandidateIssue, CompletionSentinel, DependencyEdge,
        EpicSnapshot, EpicSourceKind, ExpectedLeaf, IDENTITY_MISMATCH, INCOMPATIBLE_EPIC,
        INCOMPATIBLE_INPUT, INCOMPATIBLE_MANAGED_PARTITION, INCOMPLETE_GRAPH_STATE,
        INVALID_COMPLETION_SENTINEL, INVALID_EPIC_REF, INVALID_FINAL_EPIC,
        INVALID_PREPARED_DEPENDENCIES, INVALID_PREPARED_PARTITION, INVALID_PROPOSAL_RECORD,
        LEAF_ALREADY_RESOLVED, LeafState, MANAGED_PARTITION_PREFIXES, MISSING_LEAF_OPENING,
        MISSING_LEAF_PREFIX, PREPARED_DEPENDENCY_CYCLE, PREPARED_PARTITION_TOO_LARGE,
        ProposalRecord, RemoteLeaf, ResolvedLeaf, STALE_PREPARED_PARTITION, UNKNOWN_LEAF_IDENTITY,
        classify_epic_source, completion_sentinel_for_record, epic_leaf_opening_text,
        expected_completion_sentinel, has_proposal_token, is_controlling_epic_title, leaf_identity,
        mark_leaf_in_flight, parse_drafted_proposal, parse_gitlab_proposal, parse_proposal,
        prepare_gitlab_proposal, prepare_proposal_from_batch, reconcile_in_flight,
        record_leaf_resolved, render_proposal, render_snapshot, strip_epic_title_prefix,
        umbrella_leaf_opening_text, validate_final_epic, verify_graph_state,
    };

    fn snapshot() -> EpicSnapshot {
        EpicSnapshot {
            repository: "owner/repo".to_owned(),
            number: "12".to_owned(),
            title: format!("{}Split this work", MANAGED_PARTITION_PREFIXES[0]),
            body: "Shared context.".to_owned(),
            state: "OPEN".to_owned(),
            updated_at: "2026-08-03T00:00:00Z".to_owned(),
            adopted_epic: false,
        }
    }

    fn record() -> ProposalRecord {
        let body = format!(
            "{}\n\nImplement the leaf.",
            umbrella_leaf_opening_text("12")
        );
        let title = "[LEAF OF 12] One".to_owned();
        ProposalRecord {
            epic: "12".to_owned(),
            repository: "owner/repo".to_owned(),
            expected_updated_at: "2026-07-26T00:00:00Z".to_owned(),
            common_context: "context".to_owned(),
            leaves: vec![ExpectedLeaf {
                identity: leaf_identity(&title, &body),
                title,
                body,
                ..ExpectedLeaf::default()
            }],
            ..ProposalRecord::default()
        }
    }

    #[test]
    fn an_identity_hashes_the_trimmed_title_and_the_exact_body() {
        // Frozen against the Python `hashlib.sha256` of the same two strings.
        assert_eq!(
            leaf_identity("  [LEAF OF 12] One  ", "body"),
            leaf_identity("[LEAF OF 12] One", "body")
        );
        assert_eq!(
            leaf_identity("[LEAF OF 12] One", "body"),
            "33228dbe87493bf4af2a0100ad43621fb8b2305ab651a4475aea7699eae39e57"
        );
    }

    #[test]
    fn a_record_round_trips_through_its_rendered_bytes() {
        let rendered = render_proposal(&record());
        assert!(rendered.ends_with("\"version\":1}\n"));
        assert_eq!(parse_proposal(&rendered).expect("record parses"), record());
    }

    #[test]
    fn drafted_record_refusals_name_the_repairable_leaf_invariant() {
        let valid = record();
        assert_eq!(
            parse_drafted_proposal(&render_proposal(&valid)),
            Ok(valid.clone())
        );

        let identity = valid.leaves[0].identity.clone();
        assert_eq!(
            parse_drafted_proposal(&render_proposal(&valid).replace(&identity, &"a".repeat(64))),
            Err(IDENTITY_MISMATCH)
        );

        let mut missing_prefix = valid.clone();
        missing_prefix.leaves[0].title = "One".to_owned();
        missing_prefix.leaves[0].identity = leaf_identity(
            &missing_prefix.leaves[0].title,
            &missing_prefix.leaves[0].body,
        );
        assert_eq!(
            parse_drafted_proposal(&render_proposal(&missing_prefix)),
            Err(MISSING_LEAF_PREFIX)
        );

        let mut missing_opening = valid.clone();
        missing_opening.leaves[0].body = "Implement the leaf.".to_owned();
        missing_opening.leaves[0].identity = leaf_identity(
            &missing_opening.leaves[0].title,
            &missing_opening.leaves[0].body,
        );
        assert_eq!(
            parse_drafted_proposal(&render_proposal(&missing_opening)),
            Err(MISSING_LEAF_OPENING)
        );

        assert_eq!(
            parse_drafted_proposal(
                &render_proposal(&valid).replace("\"state\":\"pending\"", "\"state\":\"shipped\"")
            ),
            Err(BAD_STATE)
        );
        assert_eq!(
            parse_drafted_proposal(
                &render_proposal(&valid).replace("\"state\":\"pending\"", "\"state\":\"resolved\"")
            ),
            Err(BAD_STATE)
        );
    }

    #[test]
    fn controlling_epic_titles_ignore_lifecycle_prefixes() {
        assert!(is_controlling_epic_title("[UMBRELLA] Ship"));
        assert!(is_controlling_epic_title("[IMPLEMENTING] [UMBRELLA] Ship"));
        assert!(is_controlling_epic_title("[DONE] [CHIEF UMBRELLA] Program"));
        assert!(!is_controlling_epic_title("[LEAF OF 10] Work"));
        assert!(!is_controlling_epic_title(
            "[IMPLEMENTING] [LEAF OF 10] Work"
        ));
    }

    #[test]
    fn rendering_escapes_every_character_python_escaped() {
        let mut tampered = record();
        tampered.common_context = "caf\u{e9}\u{1f600}\t\u{7f}\"\\\u{8}".to_owned();
        assert!(
            render_proposal(&tampered).starts_with(
                "{\"common_context\":\"caf\\u00e9\\ud83d\\ude00\\t\\u007f\\\"\\\\\\b\","
            )
        );
        assert_eq!(
            render_snapshot(&snapshot()),
            format!(
                "{{\"body\": \"Shared context.\", \"number\": \"12\", \"repository\": \"owner/repo\", \"state\": \"OPEN\", \"title\": \"{}Split this work\", \"updated_at\": \"2026-08-03T00:00:00Z\"}}\n",
                MANAGED_PARTITION_PREFIXES[0]
            )
        );
        let adopted = EpicSnapshot {
            adopted_epic: true,
            ..snapshot()
        };
        assert_eq!(
            render_snapshot(&adopted),
            format!(
                "{{\"body\": \"Shared context.\", \"number\": \"12\", \"repository\": \"owner/repo\", \"source\": \"{}\", \"state\": \"OPEN\", \"title\": \"{}Split this work\", \"updated_at\": \"2026-08-03T00:00:00Z\"}}\n",
                ADOPTED_EPIC_SOURCE, MANAGED_PARTITION_PREFIXES[0]
            )
        );
    }

    #[test]
    fn the_record_writes_the_epic_key_and_still_reads_the_legacy_key() {
        let rendered = render_proposal(&record());
        assert!(rendered.contains(",\"epic\":\"12\",\"expected_updated_at\":"));
        assert!(!rendered.contains("\"umbrella\""));
        let legacy = rendered.replace("\"epic\":\"12\"", "\"umbrella\":\"12\"");
        assert_eq!(parse_proposal(&legacy), Ok(record()));
        let both = rendered.replace("\"epic\":\"12\"", "\"epic\":\"12\",\"umbrella\":\"12\"");
        assert_eq!(parse_proposal(&both), Err(INVALID_PROPOSAL_RECORD));
        let neither = rendered.replace("\"epic\":\"12\",", "");
        assert_eq!(parse_proposal(&neither), Err(INVALID_PROPOSAL_RECORD));
    }

    #[test]
    fn a_tampered_identity_number_or_edge_set_refuses() {
        let rendered = render_proposal(&record());
        let identity = record().leaves[0].identity.clone();
        assert_eq!(
            parse_proposal(&rendered.replace(&identity, &"a".repeat(64))),
            Err(INVALID_PROPOSAL_RECORD)
        );
        assert_eq!(
            parse_proposal(&rendered.replace("\"epic\":\"12\"", "\"epic\":\"0\"")),
            Err(INVALID_EPIC_REF)
        );
        assert_eq!(
            parse_proposal(&rendered.replace(
                "\"dependency_edges\":[]",
                &format!(
                    "\"dependency_edges\":[{{\"blocked\":\"{identity}\",\"blocker\":\"{identity}\"}}]"
                )
            )),
            Err(INVALID_PROPOSAL_RECORD)
        );
        assert_eq!(parse_proposal("[]"), Err(INVALID_PROPOSAL_RECORD));
        assert_eq!(parse_proposal("{"), Err(INVALID_PROPOSAL_RECORD));
        assert_eq!(
            parse_proposal(&rendered.replace("\"leaves\":[", "\"leaves\":[]").replacen(
                "],\"prepared_deps_sha256\"",
                ",\"prepared_deps_sha256\"",
                1
            )),
            Err(INVALID_PROPOSAL_RECORD)
        );
    }

    #[test]
    fn a_resolved_leaf_must_carry_a_number_and_a_url() {
        let rendered = render_proposal(&record());
        assert_eq!(
            parse_proposal(&rendered.replace("\"state\":\"pending\"", "\"state\":\"resolved\"")),
            Err(INVALID_PROPOSAL_RECORD)
        );
        assert_eq!(
            parse_proposal(&rendered.replace("\"state\":\"pending\"", "\"state\":\"shipped\"")),
            Err(INVALID_PROPOSAL_RECORD)
        );
    }

    #[test]
    fn a_leaf_moves_from_pending_through_flight_to_one_issue() {
        let identity = record().leaves[0].identity.clone();
        let marked = mark_leaf_in_flight(&record(), &identity).expect("marks in flight");
        assert_eq!(marked.leaves[0].state, LeafState::InFlight);
        assert_eq!(
            mark_leaf_in_flight(&record(), "absent"),
            Err(UNKNOWN_LEAF_IDENTITY)
        );
        let resolved = record_leaf_resolved(
            &marked,
            &ResolvedLeaf {
                identity: identity.clone(),
                number: "34".to_owned(),
                url: "https://example.test/issues/34".to_owned(),
                issue_id: "99".to_owned(),
            },
        )
        .expect("records the resolution");
        assert_eq!(resolved.leaves[0].state, LeafState::Resolved);
        assert_eq!(resolved.leaves[0].number, "34");
        assert_eq!(
            mark_leaf_in_flight(&resolved, &identity),
            Err(LEAF_ALREADY_RESOLVED)
        );
    }

    #[test]
    fn recovery_binds_only_one_exact_title_and_body_match() {
        let identity = record().leaves[0].identity.clone();
        let marked = mark_leaf_in_flight(&record(), &identity).expect("marks in flight");
        let leaf = marked.leaves[0].clone();
        let candidate = CandidateIssue {
            number: Some(34),
            url: "https://example.test/issues/34".to_owned(),
            title: leaf.title.clone(),
            body: leaf.body,
            issue_id: "99".to_owned(),
        };
        assert_eq!(
            reconcile_in_flight(&marked, &identity, std::slice::from_ref(&candidate))
                .expect("recovers")
                .number,
            "34"
        );
        assert_eq!(
            reconcile_in_flight(&marked, &identity, &[candidate.clone(), candidate.clone()]),
            Err(AMBIGUOUS_IN_FLIGHT_RECOVERY)
        );
        assert_eq!(
            reconcile_in_flight(&marked, &identity, &[]),
            Err(AMBIGUOUS_IN_FLIGHT_RECOVERY)
        );
        assert_eq!(
            reconcile_in_flight(&record(), &identity, std::slice::from_ref(&candidate)),
            Err(AMBIGUOUS_IN_FLIGHT_RECOVERY)
        );
        let numberless = CandidateIssue {
            number: None,
            ..candidate
        };
        assert_eq!(
            reconcile_in_flight(&marked, &identity, &[numberless]),
            Err(AMBIGUOUS_IN_FLIGHT_RECOVERY)
        );
    }

    #[test]
    fn a_prepared_batch_becomes_the_exact_leaf_titles_and_bodies() {
        let (record, issue_input) = prepare_proposal_from_batch(
            &snapshot(),
            "### [BUG] split-12-1 First\n\nFirst body.\n\n### [BUG] split-12-2 Second\n\nSecond body.\n",
            "1\t2\n",
        )
        .expect("prepares the partition");
        assert_eq!(
            record
                .leaves
                .iter()
                .map(|leaf| leaf.title.as_str())
                .collect::<Vec<&str>>(),
            [
                "[LEAF OF 12] [BUG] split-12-1 First",
                "[LEAF OF 12] [BUG] split-12-2 Second"
            ]
        );
        assert!(
            record
                .leaves
                .iter()
                .all(|leaf| leaf.body.starts_with(&epic_leaf_opening_text("12")))
        );
        assert_eq!(
            record.dependency_edges,
            [DependencyEdge {
                blocker: record.leaves[0].identity.clone(),
                blocked: record.leaves[1].identity.clone(),
            }]
        );
        assert_eq!(record.common_context, "Shared context.");
        assert_ne!(record.prepared_input_sha256, "");
        assert!(issue_input.starts_with("### [BUG] split-12-1 First\n"));

        let adopted = EpicSnapshot {
            title: String::from("[UMBRELLA] External split"),
            body: String::from("External context."),
            adopted_epic: true,
            ..snapshot()
        };
        let (record, _) = prepare_proposal_from_batch(
            &adopted,
            "### First\n\nFirst body.\n\n### Second\n\nSecond body.\n",
            "",
        )
        .expect("prepares an adopted epic");
        assert_eq!(record.common_context, "External context.");
    }

    #[test]
    fn an_approvals_lift_batch_ends_each_leaf_with_its_addition_and_ordinal() {
        use crate::implement_epic::{
            forge::{ForgeKind, Owed, Requirement},
            lift::{Addition, kept_note, markers_missing, text_for},
        };
        let batch = "### First\n\nFirst body.\n\n### Second\n\nSecond body.\n";
        assert_eq!(
            super::lift_drafted_batch(batch, &Addition::None, "run-1").as_deref(),
            Ok(batch)
        );
        let owed = vec![Owed::RulesetReviews {
            name: "main".to_owned(),
            reviews: 1,
        }];
        let section = text_for(ForgeKind::GitHub, "main", &Requirement::Lift(owed));
        let lift = Addition::parse(&section).expect("lift");
        let lifted = super::lift_drafted_batch(batch, &lift, "run-1").expect("lifted");
        let (record, issue_input) =
            prepare_proposal_from_batch(&snapshot(), &lifted, "").expect("composes");
        for (ordinal, leaf) in record.leaves.iter().enumerate() {
            let marker = format!("<!-- larch:filed-by epic run-1 {} -->", ordinal + 1);
            assert!(
                leaf.body
                    .ends_with(&format!("{}\n{marker}", section.trim_end()))
            );
            assert_eq!(markers_missing("o/r#1", &leaf.body), None);
            assert!(issue_input.contains(&leaf.body));
        }
        let gitlab = EpicSnapshot {
            number: "group/sub&5".to_owned(),
            ..snapshot()
        };
        let (record, _) = prepare_gitlab_proposal(&gitlab, &lifted, "").expect("GitLab composes");
        assert_eq!(markers_missing("g/p#1", &record.leaves[1].body), None);
        assert!(
            record.leaves[1]
                .body
                .ends_with("<!-- larch:filed-by epic run-1 2 -->")
        );
        let kept = Addition::parse(&kept_note("PR")).expect("kept");
        let noted = super::lift_drafted_batch(batch, &kept, "run-1").expect("noted");
        let (record, _) = prepare_proposal_from_batch(&snapshot(), &noted, "").expect("composes");
        assert!(
            record
                .leaves
                .iter()
                .all(|leaf| leaf.body.ends_with(kept_note("PR").trim_end()))
        );
        assert_eq!(
            super::lift_drafted_batch(batch, &lift, "a b"),
            Err(super::INVALID_APPROVALS_LIFT)
        );
    }

    #[test]
    fn a_prepared_batch_refuses_every_unusable_shape() {
        let valid = "### One\n\nFirst.\n\n### Two\n\nSecond.\n";
        for (deps, reason) in [
            ("1\t3\n", INVALID_PREPARED_DEPENDENCIES),
            (" 1\t2\n", INVALID_PREPARED_DEPENDENCIES),
            ("1\t2\r\n", INVALID_PREPARED_DEPENDENCIES),
            ("1\t2\n\n2\t1\n", INVALID_PREPARED_DEPENDENCIES),
            ("\u{661}\t\u{662}\n", INVALID_PREPARED_DEPENDENCIES),
            ("1\t2\n1\t2\n", INVALID_PREPARED_DEPENDENCIES),
            ("1\t1\n", INVALID_PREPARED_DEPENDENCIES),
            ("1\t2\n2\t1\n", PREPARED_DEPENDENCY_CYCLE),
        ] {
            assert_eq!(
                prepare_proposal_from_batch(&snapshot(), valid, deps),
                Err(reason),
                "deps {deps:?}"
            );
        }
        for input in [
            "### Same\n\nBody.\n\n### Same\n\nBody.\n",
            "### One\n\nOnly one item.\n",
            "### One\n\nFirst.\n\n### [LEAF OF 9] Two\n\nSecond.\n",
            "### One\n\n\n\n### Two\n\nSecond.\n",
            "### OOS_1: One\n\nFirst.\n\n### OOS_2: Two\n\nSecond.\n",
        ] {
            assert_eq!(
                prepare_proposal_from_batch(&snapshot(), input, ""),
                Err(INVALID_PREPARED_PARTITION),
                "input {input:?}"
            );
        }
        assert_eq!(
            prepare_proposal_from_batch(
                &snapshot(),
                &"x".repeat(super::MAX_PREPARED_INPUT_BYTES + 1),
                ""
            ),
            Err(PREPARED_PARTITION_TOO_LARGE)
        );
        assert_eq!(
            prepare_proposal_from_batch(
                &snapshot(),
                valid,
                &"x".repeat(super::MAX_PREPARED_DEPS_BYTES + 1)
            ),
            Err(PREPARED_PARTITION_TOO_LARGE)
        );
    }

    #[test]
    fn a_full_partition_fits_every_possible_edge_but_never_a_101st_leaf() {
        use std::fmt::Write as _;
        let mut batch = String::new();
        let mut deps = String::new();
        for n in 1..=100 {
            writeln!(batch, "### Leaf {n}\n\n{}", "body ".repeat(3_500)).expect("batch");
            for blocker in 1..n {
                writeln!(deps, "{blocker}\t{n}").expect("deps");
            }
        }
        let (mut record, _) =
            prepare_proposal_from_batch(&snapshot(), &batch, &deps).expect("full partition");
        assert_eq!(record.leaves.len(), 100);
        assert_eq!(record.dependency_edges.len(), 4_950);
        assert_eq!(super::check_leaf_cap(&record), Ok(()));
        assert_eq!(
            parse_proposal(&render_proposal(&record)),
            Ok(record.clone())
        );
        batch.push_str("### Extra\n\nOne too many.\n");
        assert_eq!(
            prepare_proposal_from_batch(&snapshot(), &batch, &deps),
            Err(INVALID_PREPARED_PARTITION)
        );
        let mut extra = record.leaves[0].clone();
        extra.title.push_str(" extra");
        extra.identity = leaf_identity(&extra.title, &extra.body);
        record.leaves.push(extra);
        assert_eq!(
            super::check_leaf_cap(&record),
            Err(super::LEAF_CAP_EXCEEDED)
        );
        assert_eq!(
            parse_proposal(&render_proposal(&record)),
            Err(INVALID_PROPOSAL_RECORD)
        );
    }

    /// The exact parent-approved batch every completion case is built from.
    const PREPARED_BATCH: &str = "### One\n\nFirst.\n\n### Two\n\nSecond.\n";

    /// One prepared record whose two leaves are already bound to issues.
    fn prepared_record() -> ProposalRecord {
        let (mut record, _issue_input) =
            prepare_proposal_from_batch(&snapshot(), PREPARED_BATCH, "1\t2\n")
                .expect("prepares the partition");
        for (index, leaf) in record.leaves.iter_mut().enumerate() {
            let number = 21 + index;
            leaf.state = LeafState::Resolved;
            leaf.number = number.to_string();
            leaf.url = format!("https://example.test/issues/{number}");
        }
        record
    }

    /// The live issues that exactly carry one record's recorded leaves.
    fn remote_rows(record: &ProposalRecord) -> Vec<RemoteLeaf> {
        record
            .leaves
            .iter()
            .map(|leaf| RemoteLeaf {
                number: leaf.number.clone(),
                title: leaf.title.clone(),
                body: leaf.body.clone(),
            })
            .collect()
    }

    #[test]
    fn a_final_epic_is_written_only_in_the_epic_form() {
        let body = "context\n<!-- larch:epic-proposal v1 -->\n";
        let legacy_body = "context\n<!-- larch:umbrella-proposal v1 -->\n";
        assert_eq!(validate_final_epic("[EPIC] Work", body, false), Ok(()));
        for (title, body, adopted) in [
            (
                format!("{}Work", MANAGED_PARTITION_PREFIXES[0]),
                body,
                false,
            ),
            ("[UMBRELLA] Work".to_owned(), body, false),
            ("[EPIC] ".to_owned(), body, false),
            ("[EPIC]Work".to_owned(), body, false),
            ("[EPIC] Work".to_owned(), legacy_body, false),
            ("[EPIC] Work".to_owned(), "context\n", false),
            ("[EPIC] Work".to_owned(), "larch:epic-proposal\n", false),
            ("Regular".to_owned(), body, true),
            ("[UMBRELLA] ".to_owned(), body, true),
            ("[UMBRELLA] Work".to_owned(), legacy_body, true),
        ] {
            assert_eq!(
                validate_final_epic(&title, body, adopted),
                Err(INVALID_FINAL_EPIC),
                "{title:?} {body:?} {adopted}"
            );
        }
        // Adoption keeps the exact existing title, legacy prefix included.
        for title in ["[UMBRELLA] Work", "[EPIC] Work"] {
            assert_eq!(validate_final_epic(title, body, true), Ok(()), "{title}");
        }
    }

    #[test]
    fn a_complete_graph_is_proved_one_recorded_leaf_at_a_time() {
        let record = prepared_record();
        let rows = remote_rows(&record);
        assert_eq!(verify_graph_state(&record, &rows), Ok(()));

        let mut pending = record.clone();
        pending.leaves[1].state = LeafState::InFlight;
        assert_eq!(
            verify_graph_state(&pending, &rows),
            Err(INCOMPLETE_GRAPH_STATE)
        );

        let mut renamed = record.clone();
        renamed.leaves[0].title = String::from("Plain title");
        assert_eq!(
            verify_graph_state(&renamed, &rows),
            Err(INCOMPLETE_GRAPH_STATE)
        );

        let mut drifted = rows.clone();
        drifted[0].body.push_str(" edited remotely");
        assert_eq!(
            verify_graph_state(&record, &drifted),
            Err(INCOMPLETE_GRAPH_STATE)
        );
        assert_eq!(
            verify_graph_state(&record, &rows[1..]),
            Err(INCOMPLETE_GRAPH_STATE)
        );
        let duplicated = [rows[0].clone(), rows[0].clone(), rows[1].clone()];
        assert_eq!(
            verify_graph_state(&record, &duplicated),
            Err(INCOMPLETE_GRAPH_STATE)
        );
    }

    #[test]
    fn a_sentinel_round_trips_and_refuses_every_other_row_shape() {
        let sentinel = completion_sentinel_for_record(&prepared_record(), PREPARED_BATCH, "1\t2\n")
            .expect("the live partition proves the record");
        let rendered = sentinel.render();
        assert!(rendered.starts_with(&format!(
            "EPIC_SENTINEL_VERSION={COMPLETION_SENTINEL_VERSION}\nREPOSITORY=owner/repo\nEPIC_REF=owner/repo#12\n"
        )));
        assert_eq!(COMPLETION_SENTINEL_VERSION, "3");
        assert!(rendered.ends_with("GRAPH_VERIFIED=true\n"));
        assert_eq!(CompletionSentinel::parse(&rendered), Ok(sentinel.clone()));
        // Frozen against Python's `json.dumps(..., sort_keys=True,
        // separators=(",", ":"))` of the same epic-form leaf and edge shape.
        assert_eq!(
            sentinel.prepared_graph_sha256,
            "389bd5ace4b11427e8ee9158018d9b53c991c552f03fbd08ce129cbc9ff4c76d"
        );

        // The epic row is a typed `owner/repo#N` reference in its one
        // canonical spelling; a bare number or any other shape is refused.
        for value in [
            "12",
            "#12",
            "owner/repo",
            "owner/repo#",
            "owner/repo#0",
            "owner/repo#-1",
            "owner/repo#x",
            " owner/repo#12",
            "owner/repo#12 ",
            "owner#12",
            "owner/repo/extra#12",
            "group/sub&12",
            "",
        ] {
            assert_eq!(
                CompletionSentinel::parse(
                    &rendered.replace("EPIC_REF=owner/repo#12\n", &format!("EPIC_REF={value}\n"))
                ),
                Err(INVALID_COMPLETION_SENTINEL),
                "value {value:?}"
            );
        }
        let other = rendered.replace("owner/repo#12", "other-owner/other.repo#345");
        assert_eq!(
            CompletionSentinel::parse(&other).map(|parsed| parsed.epic),
            Ok("other-owner/other.repo#345".to_owned())
        );

        for text in [
            rendered.replace("GRAPH_VERIFIED=true\n", ""),
            format!("{rendered}EXTRA=row\n"),
            format!("{rendered}REPOSITORY=owner/repo\n"),
            rendered.replace("REPOSITORY=owner/repo", "no-separator"),
            rendered.replace("REPOSITORY=owner/repo", "=owner/repo"),
            rendered.replace("REPOSITORY=owner/repo\n", "REPOSITORY=owner/repo\r\n"),
            format!("{rendered}\n"),
        ] {
            assert_eq!(
                CompletionSentinel::parse(&text),
                Err(INVALID_COMPLETION_SENTINEL),
                "text {text:?}"
            );
        }
    }

    #[test]
    fn only_the_exact_prepared_partition_authorizes_a_sentinel() {
        let record = prepared_record();
        let sentinel = completion_sentinel_for_record(&record, PREPARED_BATCH, "1\t2\n")
            .expect("the live partition proves the record");
        // The parent holds only the batch it approved, so its independently
        // rebuilt expectation must be the same seven rows byte for byte.
        assert_eq!(
            expected_completion_sentinel("owner/repo", "12", PREPARED_BATCH, "1\t2\n"),
            Ok(sentinel)
        );
        assert_eq!(
            completion_sentinel_for_record(
                &record,
                "### One\n\nEdited.\n\n### Two\n\nSecond.\n",
                "1\t2\n"
            ),
            Err(STALE_PREPARED_PARTITION)
        );
        assert_eq!(
            completion_sentinel_for_record(&record, PREPARED_BATCH, ""),
            Err(STALE_PREPARED_PARTITION)
        );
        let drafted = ProposalRecord {
            prepared_input_sha256: String::new(),
            prepared_deps_sha256: String::new(),
            ..record
        };
        assert_eq!(
            completion_sentinel_for_record(&drafted, PREPARED_BATCH, "1\t2\n"),
            Err(STALE_PREPARED_PARTITION)
        );
        assert_eq!(
            expected_completion_sentinel("owner/repo", "12", "### Only\n\nOne.\n", ""),
            Err(INVALID_PREPARED_PARTITION)
        );
        assert_eq!(
            expected_completion_sentinel("owner", "12", PREPARED_BATCH, "1\t2\n"),
            Err(INVALID_EPIC_REF)
        );
    }

    #[test]
    fn a_legacy_prepared_record_still_authorizes_the_epic_form_sentinel() {
        let epic = prepared_record();
        let legacy = in_legacy_form(&epic);
        assert_ne!(legacy, epic);
        let expected = expected_completion_sentinel("owner/repo", "12", PREPARED_BATCH, "1\t2\n");
        // A record persisted before the writer switch proves the same partition,
        // and its sentinel is the one the upgraded parent recomputes.
        assert_eq!(
            completion_sentinel_for_record(&legacy, PREPARED_BATCH, "1\t2\n"),
            expected
        );
        assert_eq!(
            completion_sentinel_for_record(&epic, PREPARED_BATCH, "1\t2\n"),
            expected
        );
        // A mixed record matches neither rebuild.
        let mut mixed = epic;
        mixed.leaves[0] = legacy.leaves[0].clone();
        mixed.dependency_edges[0]
            .blocker
            .clone_from(&mixed.leaves[0].identity);
        assert_eq!(
            completion_sentinel_for_record(&mixed, PREPARED_BATCH, "1\t2\n"),
            Err(STALE_PREPARED_PARTITION)
        );
        assert_eq!(
            completion_sentinel_for_record(
                &legacy,
                "### One\n\nEdited.\n\n### Two\n\nSecond.\n",
                "1\t2\n"
            ),
            Err(STALE_PREPARED_PARTITION)
        );
    }

    #[test]
    fn a_source_issue_is_accepted_only_on_its_declared_path() {
        assert_eq!(
            classify_epic_source("Regular", "body", "OPEN", false, false),
            Ok(EpicSourceKind::Convertible)
        );
        assert_eq!(
            classify_epic_source("Regular", "body", "CLOSED", false, false),
            Err(CLOSED_INPUT)
        );
        assert_eq!(
            classify_epic_source("[PR] Something", "body", "OPEN", false, false),
            Err(INCOMPATIBLE_INPUT)
        );
        let managed = format!("{}Work", MANAGED_PARTITION_PREFIXES[0]);
        assert_eq!(
            classify_epic_source(&managed, "<!-- larch:plan -->", "OPEN", false, false),
            Err(INCOMPATIBLE_INPUT)
        );
        assert_eq!(
            classify_epic_source(&managed, "<!-- larch:plan -->", "OPEN", true, false),
            Ok(EpicSourceKind::Convertible)
        );
        assert_eq!(
            classify_epic_source("Regular", "body", "OPEN", true, false),
            Err(INCOMPATIBLE_MANAGED_PARTITION)
        );
        assert_eq!(
            classify_epic_source("[UMBRELLA] Work", "body", "OPEN", false, false),
            Err(INCOMPATIBLE_EPIC)
        );
        assert_eq!(
            classify_epic_source("[UMBRELLA] Work", "body", "OPEN", false, true),
            Ok(EpicSourceKind::AdoptedEpic)
        );
        assert_eq!(
            classify_epic_source("[UMBRELLA]", "body", "OPEN", false, true),
            Err(INCOMPATIBLE_EPIC)
        );
        assert_eq!(
            classify_epic_source("[UMBRELLA] Work", "body", "OPEN", true, true),
            Err(INCOMPATIBLE_MANAGED_PARTITION)
        );
        assert_eq!(
            classify_epic_source(
                "[UMBRELLA] Work",
                "<!-- larch:umbrella-proposal -->",
                "open",
                true,
                false
            ),
            Ok(EpicSourceKind::Resumable)
        );
    }

    /// Rewrite every leaf of `record` into the new epic opening, re-deriving
    /// each identity and the edges that name it.
    fn in_epic_form(record: &ProposalRecord) -> ProposalRecord {
        rewrite_opening(
            record,
            &umbrella_leaf_opening_text(&record.epic),
            &epic_leaf_opening_text(&record.epic),
        )
    }

    /// Rewrite every leaf of `record` back into the legacy umbrella opening.
    fn in_legacy_form(record: &ProposalRecord) -> ProposalRecord {
        rewrite_opening(
            record,
            &epic_leaf_opening_text(&record.epic),
            &umbrella_leaf_opening_text(&record.epic),
        )
    }

    /// Replace one leaf opening with another, re-deriving every identity and
    /// the edges that name it.
    fn rewrite_opening(record: &ProposalRecord, from: &str, to: &str) -> ProposalRecord {
        let mut rewritten = record.clone();
        for leaf in &mut rewritten.leaves {
            let previous = leaf.identity.clone();
            leaf.body = leaf.body.replacen(from, to, 1);
            leaf.identity = leaf_identity(&leaf.title, &leaf.body);
            for edge in &mut rewritten.dependency_edges {
                for end in [&mut edge.blocker, &mut edge.blocked] {
                    if *end == previous {
                        end.clone_from(&leaf.identity);
                    }
                }
            }
        }
        rewritten
    }

    #[test]
    fn an_epic_title_is_never_a_convertible_source() {
        for title in ["[EPIC] Work", "[EPIC]", "[EPIC]Work", "[EPIC]  "] {
            for body in [
                "body",
                "<!-- larch:plan -->",
                "<!-- larch:umbrella-proposal v1 -->",
                "<!-- larch:epic-proposal v1 -->",
            ] {
                for (managed, safe) in [(false, false), (false, true), (true, false), (true, true)]
                {
                    assert_ne!(
                        classify_epic_source(title, body, "OPEN", managed, safe),
                        Ok(EpicSourceKind::Convertible),
                        "{title:?} {body:?} {managed} {safe}"
                    );
                }
            }
        }
    }

    #[test]
    fn legacy_and_epic_sources_classify_identically() {
        let bodies = [
            "body",
            "<!-- larch:plan -->",
            "<!-- larch:umbrella-proposal v1 -->",
            "<!-- larch:epic-proposal v1 -->",
        ];
        for body in bodies {
            for (managed, safe) in [(false, false), (false, true), (true, false), (true, true)] {
                for state in ["OPEN", "CLOSED"] {
                    assert_eq!(
                        classify_epic_source("[EPIC] Work", body, state, managed, safe),
                        classify_epic_source("[UMBRELLA] Work", body, state, managed, safe),
                        "{body:?} {managed} {safe} {state}"
                    );
                }
            }
        }
        assert_eq!(
            classify_epic_source(
                "[EPIC] Work",
                "<!-- larch:umbrella-proposal v1 -->",
                "OPEN",
                false,
                false
            ),
            Ok(EpicSourceKind::Resumable)
        );
        assert_eq!(
            classify_epic_source("[EPIC] Work", "body", "OPEN", false, true),
            Ok(EpicSourceKind::AdoptedEpic)
        );
    }

    #[test]
    fn epic_titles_and_markers_are_read_like_their_legacy_forms() {
        for title in [
            "[EPIC] Ship",
            "[IMPLEMENTING] [EPIC] Ship",
            "[DONE] [EPIC] Ship",
            "[CHIEF EPIC] Program",
            "[DONE] [CHIEF EPIC] Program",
        ] {
            assert!(is_controlling_epic_title(title), "{title}");
        }
        assert!(!is_controlling_epic_title("[EPICS] Ship"));
        for body in [
            "context\n<!-- larch:umbrella-proposal v1 -->\n",
            "context\n<!-- larch:epic-proposal v1 -->\n",
        ] {
            assert!(has_proposal_token(body));
        }
        assert_eq!(strip_epic_title_prefix("[EPIC] Work"), Some("Work"));
        assert_eq!(strip_epic_title_prefix("[UMBRELLA] Work"), Some("Work"));
        assert_eq!(strip_epic_title_prefix("[EPIC]Work"), None);
    }

    #[test]
    fn epic_leaf_openings_draft_resume_and_verify_like_legacy_ones() {
        let legacy = record();
        let epic = in_epic_form(&legacy);
        assert_ne!(epic, legacy);
        assert_eq!(
            parse_drafted_proposal(&render_proposal(&epic)),
            Ok(epic.clone())
        );

        let mut foreign = legacy;
        foreign.leaves[0].body = format!("{}\n\nWork.", epic_leaf_opening_text("13"));
        foreign.leaves[0].identity =
            leaf_identity(&foreign.leaves[0].title, &foreign.leaves[0].body);
        assert_eq!(
            parse_drafted_proposal(&render_proposal(&foreign)),
            Err(MISSING_LEAF_OPENING)
        );

        let identity = epic.leaves[0].identity.clone();
        let marked = mark_leaf_in_flight(&epic, &identity).expect("marks in flight");
        let candidate = CandidateIssue {
            number: Some(34),
            url: "https://example.test/issues/34".to_owned(),
            title: marked.leaves[0].title.clone(),
            body: marked.leaves[0].body.clone(),
            issue_id: "99".to_owned(),
        };
        assert_eq!(
            reconcile_in_flight(&marked, &identity, &[candidate])
                .expect("recovers")
                .number,
            "34"
        );

        // A mixed graph: one leaf keeps the legacy opening, one takes the new one.
        let prepared = prepared_record();
        let legacy_prepared = in_legacy_form(&prepared);
        let mut mixed = prepared.clone();
        mixed.leaves[0] = legacy_prepared.leaves[0].clone();
        mixed.dependency_edges = vec![DependencyEdge {
            blocker: mixed.leaves[0].identity.clone(),
            blocked: mixed.leaves[1].identity.clone(),
        }];
        for graph in [&prepared, &legacy_prepared, &mixed] {
            assert_eq!(verify_graph_state(graph, &remote_rows(graph)), Ok(()));
        }
    }

    #[test]
    fn a_gitlab_epic_records_leaves_that_name_its_group_reference() {
        let gitlab = EpicSnapshot {
            repository: String::from("group/sub/project"),
            number: String::from("group/sub&5"),
            ..snapshot()
        };
        let (record, issue_input) = prepare_gitlab_proposal(
            &gitlab,
            "### First\n\nRun /close here.\n/close\n\n### Second\n\nSecond body.\n",
            "1\t2\n",
        )
        .expect("prepares a GitLab epic");
        assert_eq!(record.leaves[0].title, "[LEAF OF group/sub&5] First");
        assert_eq!(
            record.leaves[0].body,
            "This is a leaf of epic group/sub&5. Read the epic in full before acting.\n\n\
             Run /close here.\n\\/close"
        );
        assert!(issue_input.contains("\\/close"));
        assert_eq!(record.epic, "group/sub&5");
        let text = render_proposal(&record);
        assert_eq!(parse_gitlab_proposal(&text), Ok(record.clone()));
        assert_eq!(parse_proposal(&text), Err(INVALID_EPIC_REF));
        assert_eq!(
            parse_gitlab_proposal(&render_proposal(&prepared_record())),
            Err(INVALID_EPIC_REF)
        );
        let resolved = record_leaf_resolved(
            &mark_leaf_in_flight(&record, &record.leaves[0].identity).expect("in flight"),
            &ResolvedLeaf {
                identity: record.leaves[0].identity.clone(),
                number: String::from("7"),
                url: String::from("https://gitlab.example.com/group/sub/project/-/issues/7"),
                issue_id: String::new(),
            },
        )
        .expect("resolved");
        assert_eq!(resolved.leaves[0].state, LeafState::Resolved);
        for epic in ["5", "group#5", "group&05", "group&0", ""] {
            let snapshot = EpicSnapshot {
                number: epic.to_owned(),
                ..gitlab.clone()
            };
            assert_eq!(
                prepare_gitlab_proposal(&snapshot, "### A\n\nA.\n\n### B\n\nB.\n", ""),
                Err(INVALID_EPIC_REF),
                "{epic}"
            );
        }
        assert_eq!(
            epic_leaf_opening_text("12"),
            "This is a leaf of epic #12. Read the epic in full before acting."
        );
        assert_eq!(
            umbrella_leaf_opening_text("g&3"),
            "This is a leaf of umbrella g&3. Read the umbrella in full before acting."
        );
    }
}
