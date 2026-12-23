//! *Anomalies*: what the session agents logged, the issue each was filed as,
//! and that issue's state when `read` asked.

use super::{
    helpers::UNKNOWN,
    listed,
    page::{Cell, Column, Page, TableRow},
    run::{Run, cell},
    sentences,
};
use crate::{
    audit_epic_run::read::{
        SESSIONS_FILE,
        anomalies::{filed_cells, filed_issue, free_words},
        evidence::{anomaly_id, block_id},
    },
    implement_epic::records::parse_anomalies,
};

const FILE: &str = "anomalies.tsv";
const BLOCK: &str = "anomalies";

const LIST: &str = "*Issue*: - for one that was not filed, whose reason is *Why*, and ? where the record names no issue. *State* is the issue's when the epic was read. A negative number is what a session wrote before its first numbered entry; `read` asks for the issues of numbered entries alone, so the state of one named there is unknown.";
const BY_STATE: &str = "A row of - is a session with no readable anomalies comment: it logged none, or ran before the record. A session with anomalies whose costs no checkpoint recorded stands last.";

/// One anomaly of a session.
struct Entry<'a> {
    session: &'a str,
    /// `A<n>`, or `-<n>` for free words.
    name: String,
    issue: String,
    state: String,
    why: String,
    what: String,
    evidence: String,
}

/// Write the section.
pub fn write(run: &Run, page: &mut Page<'_>) {
    page.heading(2, "Anomalies");
    if run.rows(SESSIONS_FILE).is_empty() {
        page.text(sentences::NO_SESSIONS);
        return;
    }
    let sessions = run.sessions();
    let entries: Vec<Entry<'_>> = sessions
        .iter()
        .flat_map(|session| entries(run, session))
        .collect();
    if run.table(FILE).is_some() {
        list(run, &sessions, &entries, page);
    } else {
        page.text(sentences::NO_ANOMALIES_TABLE);
    }
    by_state(run, &sessions, &entries, page);
}

/// The state `read` wrote, GitLab's word for an open issue as `open`.
#[must_use]
pub fn state(read: &str) -> &str {
    if read == "opened" { "open" } else { read }
}

/// The entries of `session`, its free words first.
fn entries<'a>(run: &Run, session: &'a str) -> Vec<Entry<'a>> {
    let text = run.anomalies_text(session).unwrap_or_default();
    let numbered = parse_anomalies(text).0;
    let mut entries: Vec<Entry<'a>> = free_words(text)
        .into_iter()
        .map(|words| {
            let [issue, state, why] = filed_cells(&words, "unknown");
            Entry {
                session,
                issue: filed_issue(&words).map_or(issue, |issue| issue.written),
                state,
                why,
                name: words.entry,
                what: words.what,
                evidence: block_id(BLOCK, session),
            }
        })
        .collect();
    let rows = run.rows(FILE).iter();
    entries.extend(
        rows.filter(|row| cell(row, "session") == session)
            .map(|row| {
                let name = cell(row, "anomaly");
                let written = numbered
                    .iter()
                    .find(|entry| entry.entry == name)
                    .and_then(filed_issue)
                    .map(|issue| issue.written);
                Entry {
                    session,
                    name: name.to_owned(),
                    issue: written.unwrap_or_else(|| cell(row, "filed").to_owned()),
                    state: state(cell(row, "state")).to_owned(),
                    why: cell(row, "why").to_owned(),
                    what: cell(row, "what").to_owned(),
                    evidence: anomaly_id(session, name),
                }
            }),
    );
    entries
}

fn list(run: &Run, sessions: &[String], entries: &[Entry<'_>], page: &mut Page<'_>) {
    let unread: Vec<String> = run
        .epic_sessions
        .iter()
        .filter(|session| run.is_unreadable(session, Some(BLOCK)))
        .cloned()
        .collect();
    let logged = |session: &String| run.has_evidence(&block_id(BLOCK, session));
    let covered: Vec<String> = unread
        .iter()
        .filter(|session| sessions.contains(session))
        .cloned()
        .collect();
    if !entries.is_empty() {
        let or_unknown = |text: &str| Cell::text(if text.is_empty() { UNKNOWN } else { text });
        let rows: Vec<TableRow> = entries
            .iter()
            .map(|entry| TableRow {
                cells: vec![
                    Cell::code(entry.session),
                    Cell::text(&entry.name),
                    Cell::text(&entry.issue),
                    Cell::text(&entry.state),
                    or_unknown(&entry.why),
                    or_unknown(&entry.what),
                ],
                evidence: vec![entry.evidence.clone()],
            })
            .collect();
        page.table(
            &[
                Column::key("Session"),
                Column::key("Anomaly"),
                Column::new("Issue"),
                Column::new("State"),
                Column::new("Why"),
                Column::new("What"),
            ],
            &rows,
        );
        page.text(LIST);
    } else if unread.is_empty() && !run.epic_sessions.iter().any(logged) {
        page.text(sentences::NO_ANOMALIES);
    } else if covered.is_empty() {
        page.text(sentences::NO_COVERED_ANOMALY);
    }
    if !covered.is_empty() {
        page.text(&sentences::anomalies_unread(&listed(&covered, "")));
    }
}

fn by_state(run: &Run, sessions: &[String], entries: &[Entry<'_>], page: &mut Page<'_>) {
    page.heading(3, "By state");
    let read = run.table(FILE).is_some();
    let logged = |session: &str| run.has_evidence(&block_id(BLOCK, session));
    let (last, first): (Vec<&String>, Vec<&String>) = sessions
        .iter()
        .partition(|session| logged(session) && !run.has_evidence(&block_id("costs", session)));
    let rows: Vec<TableRow> = first
        .into_iter()
        .chain(last)
        .map(|session| {
            let own = || entries.iter().filter(|entry| entry.session == session);
            let state = |state: &str| own().filter(|entry| entry.state == state).count();
            let issue = |issue: &str| own().filter(|entry| entry.issue == issue).count();
            let counts = [
                own().count(),
                state("closed"),
                state("open"),
                state("unknown"),
                issue("-"),
                issue("?"),
            ];
            let mut cells = vec![Cell::code(session)];
            cells.extend(counts.map(|count| {
                Cell::text(if read && logged(session) {
                    count.to_string()
                } else {
                    UNKNOWN.to_owned()
                })
            }));
            TableRow {
                cells,
                evidence: run.shown_by([BLOCK, "costs", "timeline"], session),
            }
        })
        .collect();
    page.table(
        &[
            Column::own_session("Session"),
            Column::new("Anomalies"),
            Column::new("Closed"),
            Column::new("Open"),
            Column::new("Unknown"),
            Column::new("Not filed"),
            Column::new("No issue named"),
        ],
        &rows,
    );
    if read {
        page.text(BY_STATE);
    }
}
