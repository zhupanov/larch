//! Protocol 2's standing grant (#9203): the operator's word that settles
//! every lift question about an agreed step's PR in the projects it names,
//! for the loop under way, until a hold or the loop's end.
//!
//! Their words are the instruction `lift approvals for <projects>` and no
//! others (#9523).
//!
//! The loop directory's `grants.tsv` holds each grant, and `granted.tsv`
//! each lift a settle took on one. Every function here is pure; the CLI
//! owns the files and the ledger lock.

use super::ledger::{BROKEN, LedgerRow, broke_before, cell_text};
use super::operator_answers::{all_given, at_head, parsed, render};

/// Every grant of the loop directory.
pub const GRANTS: &str = "grants.tsv";
pub const GRANTS_HEADER: &str = "grant\tloop\tprojects\tgiven\tended\twords\tby";
/// Every lift a settle took on a grant.
pub const GRANTED: &str = "granted.tsv";
pub const GRANTED_HEADER: &str = "grant\trun\tref\tpr\thead";

/// One row of `grants.tsv`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Grant {
    /// `g<k>`.
    pub grant: String,
    /// The loop's id when it was given.
    pub loop_id: String,
    /// The projects, comma-separated.
    pub projects: String,
    /// The UTC time it was given.
    pub given: String,
    /// `-` while open; else when and why it ended.
    pub ended: String,
    /// The operator's words, verbatim on one line.
    pub words: String,
    /// `-` while open; else what ended it.
    pub by: String,
}

impl Grant {
    #[must_use]
    pub fn open(&self) -> bool {
        self.ended == "-"
    }

    /// Whether the grant lists `project`, case ignored.
    #[must_use]
    pub fn lists(&self, project: &str) -> bool {
        split_projects(&self.projects)
            .iter()
            .any(|listed| listed.eq_ignore_ascii_case(project))
    }

    /// Whether the grant settles a lift question of the loop `loop_id`
    /// about a PR of `project`: open, of that loop, and listing it. Whether
    /// its words give that scope is [`Grant::explicit`]'s.
    pub(super) fn covers(&self, loop_id: &str, project: &str) -> bool {
        self.open() && self.loop_id == loop_id && self.lists(project)
    }

    /// Whether the grant's recorded words are the instruction for exactly
    /// its projects. An earlier grant (before #9523) in other words stays on
    /// record and lifts nothing more until the operator gives a new one.
    pub(super) fn explicit(&self) -> bool {
        instructed(&self.words).is_some_and(|named| named.join(",") == self.projects)
    }
}

/// The projects of `text`, comma-separated, each trimmed.
#[must_use]
pub fn split_projects(text: &str) -> Vec<&str> {
    text.split(',').map(str::trim).collect()
}

/// The list the instruction `lift approvals for <projects>` names, or `None`
/// for any other words: the fixed words in any case, white space ignored.
/// An exclusion or a qualification stays in the list, where it is no path.
fn instructed(words: &str) -> Option<Vec<&str>> {
    let mut rest = words.trim();
    for fixed in ["lift", "approvals", "for"] {
        let (word, after) = rest.split_once(char::is_whitespace)?;
        if !word.eq_ignore_ascii_case(fixed) {
            return None;
        }
        rest = after.trim_start();
    }
    Some(split_projects(rest))
}

/// Render `grants.tsv`.
#[must_use]
pub fn render_grants(rows: &[Grant]) -> String {
    render(
        GRANTS_HEADER,
        rows.iter().map(|row| {
            vec![
                &row.grant,
                &row.loop_id,
                &row.projects,
                &row.given,
                &row.ended,
                &row.words,
                &row.by,
            ]
        }),
    )
}

/// Read `grants.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header, a row of another width, a malformed id, an empty
/// cell, or a project that is no path. Words other than the instruction are
/// read: an earlier grant may hold them (#9523).
pub fn parse_grants(text: &str) -> Result<Vec<Grant>, String> {
    parsed(text, GRANTS, GRANTS_HEADER, |cells| match cells {
        [grant, loop_id, projects, given, ended, words, by]
            if grant_number(grant).is_some()
                && all_given(&[loop_id, given, ended, words, by])
                && split_projects(projects)
                    .iter()
                    .all(|project| valid_project(project, true)) =>
        {
            Some(Grant {
                grant: grant.clone(),
                loop_id: loop_id.clone(),
                projects: projects.clone(),
                given: given.clone(),
                ended: ended.clone(),
                words: words.clone(),
                by: by.clone(),
            })
        }
        _ => None,
    })
}

/// One row of `granted.tsv`: the lift a settle of `reference`, asked in
/// `run`, took on `grant` for `pr` at `head`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Granted {
    pub grant: String,
    pub run: String,
    pub reference: String,
    pub pr: String,
    pub head: String,
}

/// Render `granted.tsv`.
#[must_use]
pub fn render_granted(rows: &[Granted]) -> String {
    render(
        GRANTED_HEADER,
        rows.iter()
            .map(|row| vec![&row.grant, &row.run, &row.reference, &row.pr, &row.head]),
    )
}

/// Read `granted.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header, a row of another width, a malformed id, an empty
/// cell, or a row of no PR at a full head.
pub fn parse_granted(text: &str) -> Result<Vec<Granted>, String> {
    parsed(text, GRANTED, GRANTED_HEADER, |cells| match cells {
        [grant, run, reference, pr, head]
            if grant_number(grant).is_some()
                && all_given(&[run, reference])
                && at_head(pr, head) =>
        {
            Some(Granted {
                grant: grant.clone(),
                run: run.clone(),
                reference: reference.clone(),
                pr: pr.clone(),
                head: head.clone(),
            })
        }
        _ => None,
    })
}

/// `<k>` of a grant id `g<k>`.
#[must_use]
pub fn grant_number(grant: &str) -> Option<u32> {
    let digits = grant.strip_prefix('g')?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|number| *number > 0)
}

/// The next grant id: one more than any in `rows`.
#[must_use]
pub(super) fn next_grant(rows: &[Grant]) -> String {
    let last = rows
        .iter()
        .filter_map(|row| grant_number(&row.grant))
        .max()
        .unwrap_or(0);
    format!("g{}", last + 1)
}

/// Whether `project` is in its forge's path form: `owner/repo` on GitHub,
/// `group[/subgroup...]/project` on GitLab.
#[must_use]
pub fn valid_project(project: &str, gitlab: bool) -> bool {
    let segments: Vec<&str> = project.split('/').collect();
    let count_ok = if gitlab {
        segments.len() >= 2
    } else {
        segments.len() == 2
    };
    count_ok && segments.iter().all(|segment| super::is_token(segment))
}

/// Why `loop-grant` refuses the `projects` and `words` it was given on a
/// forge that is GitLab when `gitlab`; `None` when the grant may be given.
#[must_use]
pub fn grant_refusal(projects: &str, words: &str, gitlab: bool) -> Option<String> {
    if words.trim().is_empty() {
        return Some("a grant needs the operator's words".to_owned());
    }
    let list = split_projects(projects);
    let form = if gitlab {
        "group[/subgroup...]/project"
    } else {
        "owner/repo"
    };
    if let Some(bad) = list.iter().find(|project| !valid_project(project, gitlab)) {
        return Some(format!("`{bad}` is not a project path ({form})"));
    }
    for (index, project) in list.iter().enumerate() {
        if list[..index]
            .iter()
            .any(|earlier| earlier.eq_ignore_ascii_case(project))
        {
            return Some(format!("`{project}` is named twice"));
        }
    }
    (instructed(words).as_ref() != Some(&list)).then(|| {
        "the operator's words are not `lift approvals for <projects>` with exactly these projects: ask the operator to type that instruction, with each full project path, comma-separated, and no other words".to_owned()
    })
}

/// Whether the loop of the ledger `rows` has ended.
///
/// It has when its last session's verdict is `done`, `limit`, `denied` or
/// `tripwire`, a second `broken` in a row, or `blocked` with no question
/// kept for the operator (`asked`), or whatever the verdict when its end
/// `stopped` the loop (#9795). An empty ledger has no loop under way.
#[must_use]
pub fn loop_ended(rows: &[LedgerRow], asked: bool, stopped: bool) -> bool {
    if stopped {
        return true;
    }
    let Some(last) = rows.last() else {
        return true;
    };
    match last.verdict.as_str() {
        "-" | "next" => false,
        BROKEN => broke_before(rows, rows.len() - 1),
        "blocked" => !asked,
        _ => true,
    }
}

/// End every open grant of `rows` that `pick` chooses, with `ended` and
/// `by`; the ids it ended, in order.
pub(super) fn end_grants(
    rows: &mut [Grant],
    pick: impl Fn(&Grant) -> bool,
    ended: &str,
    by: &str,
) -> Vec<String> {
    let mut done = Vec::new();
    for row in rows.iter_mut().filter(|row| row.open() && pick(row)) {
        cell_text(ended).clone_into(&mut row.ended);
        cell_text(by).clone_into(&mut row.by);
        done.push(row.grant.clone());
    }
    done
}

/// The `by` cell of grants a hold answer ended: `<ref> <run> <PR> <n>`.
#[must_use]
pub fn answer_by(reference: &str, run: &str, pr: &str, n: usize) -> String {
    format!("{reference} {run} {pr} {n}")
}

/// The `ended` cell of a hold: `<time> hold: <words>`.
#[must_use]
pub fn hold_ended(now: &str, words: &str) -> String {
    format!("{now} hold: {words}")
}

/// The `ended` cell at the loop's end: `<time> loop ended: <verdict>`.
#[must_use]
pub fn loop_ended_cell(now: &str, verdict: &str) -> String {
    format!("{now} loop ended: {verdict}")
}

/// The `by` cell of grants that the hold of `input` ended.
#[must_use]
pub fn hold_by(input: &str) -> String {
    format!("{HOLD_BY}{input}")
}

const HOLD_BY: &str = "loop-hold ";

/// The input and the words of the hold that ended `grant`; `None` when
/// something else did.
pub(super) fn held(grant: &Grant) -> Option<(&str, &str)> {
    let (_, words) = grant.ended.split_once(" hold: ")?;
    Some((grant.by.strip_prefix(HOLD_BY)?, words))
}

/// The `answers.md` entry of a grant given between sessions.
#[must_use]
pub fn grant_entry(grant: &str, projects: &str, words: &str) -> String {
    format!("#### grant {grant}\n\nProjects: {projects}\n\nWords: {words}\n\n")
}

/// The `answers.md` entry of the hold of `input` given between sessions.
#[must_use]
pub fn hold_entry(input: &str, words: &str) -> String {
    format!("{}Words: {words}\n\n", hold_head(input))
}

/// The start of the hold of `input`'s entry, which no other entry has.
#[must_use]
pub fn hold_head(input: &str) -> String {
    format!("#### hold\n\nInput: {input}\n\n")
}

/// Why the earlier grant `id`, in other words than the instruction, lifts
/// nothing more. It quotes none of them.
pub(super) fn unconfirmed(id: &str) -> String {
    format!(
        "the standing grant {id} was given in words other than `lift approvals for <projects>`, so the operator must give it again in those"
    )
}

/// The answer a lift taken on `grant` logs: `by the operator's standing
/// grant <g>: <words>`.
#[must_use]
pub fn granted_answer(grant: &Grant) -> String {
    format!(
        "by the operator's standing grant {}: {}",
        grant.grant, grant.words
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(id: &str, projects: &str) -> Grant {
        Grant {
            grant: id.to_owned(),
            loop_id: "L".to_owned(),
            projects: projects.to_owned(),
            given: "t".to_owned(),
            ended: "-".to_owned(),
            words: "lift them".to_owned(),
            by: "-".to_owned(),
        }
    }

    #[test]
    fn projects_take_their_forges_path_form() {
        assert!(valid_project("acme/widgets", false));
        assert!(!valid_project("acme/sub/widgets", false));
        assert!(valid_project("acme/sub/widgets", true));
        for bad in [
            "widgets",
            "acme/",
            "/widgets",
            "acme//w",
            "acme/wid gets",
            "",
        ] {
            assert!(!valid_project(bad, false), "{bad}");
            assert!(!valid_project(bad, true), "{bad}");
        }
    }

    /// #9523: the instruction with exactly the supplied projects, or nothing.
    #[test]
    fn a_grant_takes_only_the_instruction_for_exactly_its_projects() {
        for (projects, words, gitlab) in [
            ("acme/a", "lift approvals for acme/a", false),
            (
                "acme/a,acme/b",
                " LIFT  Approvals\nfor acme/a , acme/b ",
                false,
            ),
            ("g/s/w", "lift approvals for g/s/w", true),
        ] {
            assert_eq!(grant_refusal(projects, words, gitlab), None, "{words}");
        }
        for (projects, words, gitlab) in [
            ("acme/a", "  ", false),
            ("acme/a", "lift approvals for", false),
            ("acme/a", "lift acme/a", false),
            ("acme/a", "please lift approvals for acme/a", false),
            ("acme/a", "lift approvals for a", false),
            ("a", "lift approvals for a", false),
            ("acme/a", "lift approvals for ACME/a", false),
            ("acme/a", "lift approvals for acme/a please", false),
            (
                "acme/a",
                "lift approvals for acme/a, never for acme/b",
                false,
            ),
            (
                "acme/a,acme/b",
                "lift approvals for acme/a, never for acme/b",
                false,
            ),
            (
                "acme/a, never for acme/b",
                "lift approvals for acme/a, never for acme/b",
                false,
            ),
            ("acme/a,acme/b", "lift approvals for acme/a", false),
            ("acme/a", "lift approvals for acme/a,acme/b", false),
            ("acme/a,", "lift approvals for acme/a,", false),
            ("acme/a,acme/a", "lift approvals for acme/a,acme/a", false),
            ("", "lift approvals for ", false),
            ("g/s/w", "lift approvals for g/s/w", false),
        ] {
            assert!(
                grant_refusal(projects, words, gitlab).is_some(),
                "{projects}: {words}"
            );
        }
    }

    #[test]
    fn grants_round_trip_and_cover_their_loop_and_projects() {
        let mut rows = vec![grant("g1", "acme/a,acme/b"), grant("g2", "x/y")];
        rows[1].words = "with\ta tab".to_owned();
        let text = render_grants(&rows);
        let read = parse_grants(&text).expect("grants");
        assert_eq!(read[1].words, "with a tab");
        assert_eq!(next_grant(&read), "g3");
        assert_eq!(next_grant(&[]), "g1");
        assert!(read[0].covers("L", "ACME/b"));
        assert!(!read[0].covers("M", "acme/b"));
        assert!(!read[0].covers("L", "acme/c"));
        assert!(parse_grants("grant\tloop\n").is_err());
        assert!(parse_grants(&format!("{GRANTS_HEADER}\nx\tL\tp\tt\t-\tw\t-\n")).is_err());
        let granted = vec![Granted {
            grant: "g1".to_owned(),
            run: "/r".to_owned(),
            reference: "q1".to_owned(),
            pr: "acme/a#5".to_owned(),
            head: "a".repeat(40),
        }];
        assert_eq!(parse_granted(&render_granted(&granted)), Ok(granted));
        assert!(parse_granted(&format!("{GRANTED_HEADER}\ng1\t/r\n")).is_err());
    }

    #[test]
    fn ending_grants_reports_each_one_once() {
        let mut rows = vec![grant("g1", "acme/a"), grant("g2", "acme/b")];
        let ended = end_grants(
            &mut rows,
            |row| row.lists("acme/a"),
            "t hold: no",
            "q1 /r p 1",
        );
        assert_eq!(ended, ["g1"]);
        assert_eq!(rows[0].by, "q1 /r p 1");
        assert_eq!(
            end_grants(&mut rows, |row| row.lists("acme/a"), "x", "y"),
            Vec::<String>::new()
        );
        assert_eq!(end_grants(&mut rows, |_| true, "x", "y"), ["g2"]);
    }

    #[test]
    fn a_loop_ends_at_a_stop_and_not_at_a_next_or_an_ask() {
        let row = |verdict: &str| LedgerRow {
            session: 1,
            loop_id: "L".to_owned(),
            verdict: verdict.to_owned(),
            ..LedgerRow::default()
        };
        assert!(loop_ended(&[], false, false));
        for verdict in ["-", "next"] {
            assert!(!loop_ended(&[row(verdict)], false, false), "{verdict}");
            assert!(loop_ended(&[row(verdict)], true, true), "{verdict}");
        }
        for verdict in ["done", "limit", "denied", "tripwire"] {
            assert!(loop_ended(&[row(verdict)], true, false), "{verdict}");
        }
        assert!(!loop_ended(&[row("blocked")], true, false));
        assert!(loop_ended(&[row("blocked")], false, false));
        assert!(!loop_ended(&[row(BROKEN)], false, false));
        assert!(loop_ended(&[row(BROKEN), row(BROKEN)], false, false));
    }
}
