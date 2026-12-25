//! The epic description's public form (#9784): made whole, before a
//! checkpoint or a rule folds, sizes, splits or hashes the body, so what the
//! forge keeps is what the body's part list says.
//!
//! Free text may lose a secret or a local path. The `state` block is the
//! epic's record, so a change to its grammar or to a field that names
//! something is refused, by the row and the field and never by their text.

use super::{BODY_BLOCKS, check_pairs, read_block};
use crate::redact_issue_description_outbound;

/// The state block's columns people write prose in: only these may change.
const PROSE: [(&str, &str); 2] = [("state.tsv", "note"), ("waiting.tsv", "why")];

const LEFT: &str = "the epic is left as it is";

/// The public form of an unfolded epic description, which an adapter's own
/// redaction leaves as it is.
///
/// # Errors
/// Refuses a body that can't be made public, and one whose record its public
/// form would change, naming the row and the field to change.
pub fn public_body(body: &str) -> Result<String, String> {
    let state = read_block(body, "state");
    let public = redact_issue_description_outbound(body).map_err(|error| {
        let place = state.as_deref().and_then(|state| {
            state_faults(state, |line| redact_issue_description_outbound(line).ok())
        });
        place.unwrap_or_else(|| {
            format!("the epic's description holds text that can't be made public ({error}), outside its state tables: take the private text out: {LEFT}")
        })
    })?;
    if public == body {
        return Ok(public);
    }
    let broken = || {
        format!(
            "redaction would break the description's blocks: take the private text out of the text around them: {LEFT}"
        )
    };
    check_pairs(&public).map_err(|_| broken())?;
    for name in BODY_BLOCKS {
        if read_block(body, name).is_some() != read_block(&public, name).is_some() {
            return Err(broken());
        }
    }
    let (Some(state), Some(kept)) = (state, read_block(&public, "state")) else {
        return Ok(public);
    };
    if state.lines().count() != kept.lines().count() {
        return Err(broken());
    }
    let mut kept = kept.lines();
    state_faults(&state, |_| kept.next().map(str::to_owned)).map_or(Ok(public), Err)
}

/// The first field of the state block that `public`, asked for each line in
/// order, changes and may not, or can't make public.
fn state_faults(state: &str, mut public: impl FnMut(&str) -> Option<String>) -> Option<String> {
    let mut table: Option<(&str, String)> = None;
    let mut columns: Vec<&str> = Vec::new();
    let mut row = 0;
    // A migration's line there names every step, so a row's own field is told
    // first.
    let mut before = None;
    for line in state.lines() {
        let kept = public(line);
        let ticks = line.len() - line.trim_start_matches('`').len();
        if ticks >= 3 {
            table = match table {
                Some((_, fence)) if line.trim_end() == fence => None,
                Some(open) => Some(open),
                None => Some((line[ticks..].trim(), "`".repeat(ticks))),
            };
            columns.clear();
            row = 0;
            continue;
        }
        let Some((name, _)) = &table else {
            if kept.as_deref() != Some(line) {
                before.get_or_insert_with(|| format!(
                    "redaction would change a line before the state block's tables: take the private text out of it: {LEFT}"
                ));
            }
            continue;
        };
        if columns.is_empty() {
            columns = line.split('\t').collect();
            continue;
        }
        row += 1;
        if kept.as_deref() == Some(line) {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        let kept: Vec<&str> = kept.as_deref().unwrap_or("").split('\t').collect();
        let held =
            |cell: &str| redact_issue_description_outbound(cell).is_ok_and(|text| text == cell);
        // A row that kept its cells is compared by them, any other cell by cell.
        let whole = kept.len() == cells.len();
        let fault = cells.iter().enumerate().find_map(|(index, cell)| {
            let column = columns.get(index).copied().unwrap_or("-");
            let prose = PROSE.contains(&(*name, column)) && !cell.starts_with("skill:");
            let fine = if whole {
                prose || kept[index] == *cell
            } else {
                held(cell)
            };
            (!fine).then(|| format!("field `{column}`"))
        });
        let fault = fault.or_else(|| (!whole).then(|| "the fields".to_owned()));
        if let Some(fault) = fault {
            // The row's own name, where that is public as it is.
            let step = cells
                .first()
                .filter(|first| held(first))
                .map_or_else(String::new, |first| format!(" (`{first}`)"));
            return Some(format!(
                "redaction would change {fault} of row {row}{step} of {name}: give it a public value there, then run it again: {LEFT}"
            ));
        }
    }
    before
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> String {
        format!("ghp_{}", "a".repeat(24))
    }

    /// A private key's mark, built here so that no scanner reads one.
    fn pem(mark: &str) -> String {
        format!("-----{mark} RSA PRIVATE KEY-----")
    }

    /// A body whose state table holds one row: `step`, `issue` and `note`.
    fn body(step: &str, issue: &str, note: &str) -> String {
        format!(
            "Goal.\n\n<!-- implement-epic:state:begin -->\nProtocol: 2\n\n```state.tsv\nstep\tissue\tnote\ns0\to/r#1\t-\n{step}\t{issue}\t{note}\n```\n<!-- implement-epic:state:end -->\n"
        )
    }

    #[test]
    fn free_text_is_made_public_and_the_public_form_is_its_own() {
        let text = body(
            "s1",
            "o/r#2",
            &format!("see /Users/me/repo:/Users/me/other: {}", token()),
        );
        assert!(super::super::read_block(&text, "state").is_some());
        let public = public_body(&text).expect("public");
        assert!(
            !public.contains("/Users/") && !public.contains(&token()),
            "{public}"
        );
        assert!(public.contains("s1\to/r#2\tsee "), "{public}");
        assert_eq!(public_body(&public).as_ref(), Ok(&public));
        assert_eq!(
            crate::redact_issue_text_outbound(&public).as_ref(),
            Ok(&public)
        );
        // Each needs a second pass: the first puts a boundary before a path.
        for path in [
            "=/Users/me/a:/Users/me/b:",
            "/Users/me/repo/tmp/claude-design-abc",
            &format!("{}/Users/me/repo/x", token()),
        ] {
            let once = redact_issue_description_outbound(path).expect("public");
            assert_eq!(redact_issue_description_outbound(&once), Ok(once.clone()));
            assert!(!once.contains("/Users/"), "{once}");
        }
    }

    #[test]
    fn a_changed_identifier_is_refused_by_its_row_and_field_only() {
        let pem = pem("BEGIN");
        for (text, named) in [
            (
                body("s1", &token(), "-"),
                "`issue` of row 2 (`s1`) of state.tsv",
            ),
            (body(&token(), "o/r#2", "-"), "`step` of row 2 of state.tsv"),
            (
                body("s1", "o/r#2", &format!("skill: release {}", token())),
                "`note` of row 2 (`s1`) of state.tsv",
            ),
            (
                body("s1", "o/r#2", &format!("the key {pem}")),
                "`note` of row 2 (`s1`) of state.tsv",
            ),
        ] {
            let why = public_body(&text).expect_err("refused");
            assert!(why.contains(named), "{why}");
            assert!(!why.contains("ghp_") && !why.contains("BEGIN"), "{why}");
        }
    }

    #[test]
    fn redaction_that_would_take_a_block_away_is_refused() {
        let text = format!(
            "{}\n{}{}\n",
            pem("BEGIN"),
            body("s1", "o/r#2", "-"),
            pem("END")
        );
        let why = public_body(&text).expect_err("refused");
        assert!(
            why.contains("would break the description's blocks"),
            "{why}"
        );
    }
}
