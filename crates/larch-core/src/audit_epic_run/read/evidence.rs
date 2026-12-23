//! The ids a figure or a proposal cites, in the words of the markers, so a
//! reader can find the comment.

use std::fmt::Write as _;

/// `evidence.tsv`'s header.
pub const EVIDENCE_HEADER: &str = "id\tsession\tcomments\n";

/// The citation id of one session block: `<name>:<key>`, the marker's own words.
#[must_use]
pub fn block_id(name: &str, key: &str) -> String {
    format!("{name}:{key}")
}

/// The citation id of one anomaly entry: `anomalies:<key>#A<n>`.
#[must_use]
pub fn anomaly_id(key: &str, entry: &str) -> String {
    format!("anomalies:{key}#{entry}")
}

/// The citation id of a round file `rounds` copied: `round:<step>:<file>`.
#[must_use]
pub fn round_id(step: &str, file: &str) -> String {
    format!("round:{step}:{file}")
}

/// One citable piece of evidence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    pub id: String,
    /// The session key it belongs to, or `-` for the epic body.
    pub session: String,
    /// The forge ids of the comments it comes from.
    pub comments: Vec<String>,
}

/// Render the evidence file: `id`, `session`, and comma-joined comment ids.
#[must_use]
pub fn render_evidence(items: &[Evidence]) -> String {
    let mut text = EVIDENCE_HEADER.to_owned();
    for item in items {
        let comments = if item.comments.is_empty() {
            "-".to_owned()
        } else {
            item.comments.join(",")
        };
        let _ = writeln!(text, "{}\t{}\t{comments}", item.id, item.session);
    }
    text
}
