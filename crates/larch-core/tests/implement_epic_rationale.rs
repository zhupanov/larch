//! `docs/implement-epic-rationale.md` gives the reason for each rule the
//! `/implement-epic` briefs state without one (#9212, rule 8). Each reason
//! has its own section and is stated without pointing anywhere else.

const PAGE: &str = include_str!("../../../docs/implement-epic-rationale.md");

/// The reasons rule 8 of #9212 lists, one section each.
const REASONS: [&str; 14] = [
    "Why the owner writes its own code",
    "Why a panel of other vendors",
    "Why one session a member a step",
    "Why only contested items are discussed",
    "Why the caps of 2 and 3",
    "Why one check after agreement",
    "Why decisions are taken alone and none escalated",
    "Why the fixer and successor limits",
    "Why one wait a message",
    "Why nothing is left running",
    "Why the session agent never stops an owner",
    "Why round files are trusted from the run's account alone",
    "Why a lift needs the operator's recorded word",
    "Why a protocol is pinned per loop",
];

/// Each `## ` section of the page: its heading and its text.
fn sections(page: &str) -> Vec<(&str, String)> {
    let mut sections: Vec<(&str, String)> = Vec::new();
    for line in page.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            sections.push((heading.trim(), String::new()));
        } else if let Some((_, text)) = sections.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    sections
}

#[test]
fn every_reason_has_its_own_section() {
    let headings: Vec<&str> = sections(PAGE).iter().map(|(heading, _)| *heading).collect();
    assert_eq!(headings, REASONS);
}

#[test]
fn every_reason_stands_alone() {
    for (heading, text) in sections(PAGE) {
        assert!(!text.trim().is_empty(), "{heading}: no reason given");
        let lower = text.to_lowercase();
        for pointer in ["](", "<http", "§", "see ", "#9", ".md"] {
            assert!(
                !lower.contains(pointer),
                "{heading}: points elsewhere with {pointer:?}"
            );
        }
    }
}
