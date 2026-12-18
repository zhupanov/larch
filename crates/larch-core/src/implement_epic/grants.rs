//! Protocol 2's standing grant (#9203): the operator's word that settles
//! every lift question about an agreed step's PR in the projects it names,
//! for the loop under way, until a hold or the loop's end.
//!
//! The loop directory's `grants.tsv` holds each grant, and `granted.tsv`
//! each lift a settle took on one. Every function here is pure; the CLI
//! owns the files and the ledger lock.

use super::ledger::{BROKEN, LedgerRow, broke_before, cell_text};
use std::fmt::Write as _;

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

    /// The grant's projects.
    #[must_use]
    pub fn project_list(&self) -> Vec<&str> {
        split_projects(&self.projects)
    }

    /// Whether the grant lists `project`, case ignored.
    #[must_use]
    pub fn lists(&self, project: &str) -> bool {
        self.project_list()
            .iter()
            .any(|listed| listed.eq_ignore_ascii_case(project))
    }

    /// Whether the grant settles a lift question of the loop `loop_id`
    /// about a PR of `project`: open, of that loop, and listing it.
    #[must_use]
    pub fn covers(&self, loop_id: &str, project: &str) -> bool {
        self.open() && self.loop_id == loop_id && self.lists(project)
    }
}

/// The projects of `text`, comma-separated, each trimmed; empty ones dropped.
#[must_use]
pub fn split_projects(text: &str) -> Vec<&str> {
    text.split(',')
        .map(str::trim)
        .filter(|project| !project.is_empty())
        .collect()
}

/// Render `grants.tsv`.
#[must_use]
pub fn render_grants(rows: &[Grant]) -> String {
    let mut text = format!("{GRANTS_HEADER}\n");
    for row in rows {
        let cells = [
            &row.grant,
            &row.loop_id,
            &row.projects,
            &row.given,
            &row.ended,
            &row.words,
            &row.by,
        ];
        let cells: Vec<String> = cells.iter().map(|cell| cell_text(cell)).collect();
        let _ = writeln!(text, "{}", cells.join("\t"));
    }
    text
}

/// Read `grants.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header, a row of another width, or a malformed id.
pub fn parse_grants(text: &str) -> Result<Vec<Grant>, String> {
    rows(text, GRANTS, GRANTS_HEADER)?
        .into_iter()
        .map(|cells| match &cells[..] {
            [grant, loop_id, projects, given, ended, words, by]
                if grant_number(grant).is_some() =>
            {
                Ok(Grant {
                    grant: grant.clone(),
                    loop_id: loop_id.clone(),
                    projects: projects.clone(),
                    given: given.clone(),
                    ended: ended.clone(),
                    words: words.clone(),
                    by: by.clone(),
                })
            }
            _ => Err(format!(
                "{GRANTS}: `{}` is not a grant row",
                cells.join("\t")
            )),
        })
        .collect()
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
    let mut text = format!("{GRANTED_HEADER}\n");
    for row in rows {
        let cells = [&row.grant, &row.run, &row.reference, &row.pr, &row.head];
        let cells: Vec<String> = cells.iter().map(|cell| cell_text(cell)).collect();
        let _ = writeln!(text, "{}", cells.join("\t"));
    }
    text
}

/// Read `granted.tsv`; empty text holds no row.
///
/// # Errors
/// Refuses another header or a row of another width.
pub fn parse_granted(text: &str) -> Result<Vec<Granted>, String> {
    rows(text, GRANTED, GRANTED_HEADER)?
        .into_iter()
        .map(|cells| match &cells[..] {
            [grant, run, reference, pr, head] if grant_number(grant).is_some() => Ok(Granted {
                grant: grant.clone(),
                run: run.clone(),
                reference: reference.clone(),
                pr: pr.clone(),
                head: head.clone(),
            }),
            _ => Err(format!(
                "{GRANTED}: `{}` is not a granted row",
                cells.join("\t")
            )),
        })
        .collect()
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
pub fn next_grant(rows: &[Grant]) -> String {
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

/// Whether the operator's `words` name `project`, one of the grant's
/// `projects`: case ignored, as a whole token, either its full path or its
/// last part when no other project of the grant has that last part.
#[must_use]
pub fn names(words: &str, project: &str, projects: &[&str]) -> bool {
    let text = words.to_ascii_lowercase();
    let full = project.to_ascii_lowercase();
    if has_token(&text, &full) {
        return true;
    }
    let last = last_part(&full);
    let sharing = projects
        .iter()
        .filter(|other| last_part(&other.to_ascii_lowercase()) == last)
        .count();
    sharing == 1 && has_token(&text, last)
}

fn last_part(project: &str) -> &str {
    project.rsplit('/').next().unwrap_or(project)
}

/// Whether `token` occurs in `text` bounded on both sides by the start, the
/// end, a space, or punctuation other than `/`, `-`, `_` and `.`.
fn has_token(text: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    text.char_indices().any(|(at, _)| {
        text[at..].starts_with(token)
            && text[..at].chars().next_back().is_none_or(bounds)
            && text[at + token.len()..].chars().next().is_none_or(bounds)
    })
}

fn bounds(character: char) -> bool {
    character.is_whitespace()
        || (!character.is_alphanumeric() && !matches!(character, '/' | '-' | '_' | '.'))
}

/// Why `loop-grant` refuses the `projects` and `words` it was given on a
/// forge that is GitLab when `gitlab`; `None` when the grant may be given.
#[must_use]
pub fn grant_refusal(projects: &str, words: &str, gitlab: bool) -> Option<String> {
    if words.trim().is_empty() {
        return Some("a grant needs the operator's words".to_owned());
    }
    let list = split_projects(projects);
    if list.is_empty() {
        return Some("a grant needs at least one project".to_owned());
    }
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
    list.iter()
        .find(|project| !names(words, project, &list))
        .map(|project| format!("the operator's words don't name {project}"))
}

/// Whether the loop of the ledger `rows` has ended.
///
/// It has when its last session's verdict is `done`, `limit`, `denied` or
/// `tripwire`, a second `broken` in a row, or `blocked` with no question
/// kept for the operator (`asked`). An empty ledger has no loop under way.
#[must_use]
pub fn loop_ended(rows: &[LedgerRow], asked: bool) -> bool {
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
pub fn end_grants(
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

/// The `answers.md` entry of a grant given between sessions.
#[must_use]
pub fn grant_entry(grant: &str, projects: &str, words: &str) -> String {
    format!("#### grant {grant}\n\nProjects: {projects}\n\nWords: {words}\n\n")
}

/// The `answers.md` entry of a hold given between sessions.
#[must_use]
pub fn hold_entry(words: &str) -> String {
    format!("#### hold\n\nWords: {words}\n\n")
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

fn rows(text: &str, name: &str, header: &str) -> Result<Vec<Vec<String>>, String> {
    let mut lines = text.lines();
    match lines.next() {
        None => return Ok(Vec::new()),
        Some(line) if line == header => {}
        Some(other) => return Err(format!("{name}: `{other}` is not its header")),
    }
    Ok(lines
        .filter(|line| !line.is_empty())
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect())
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

    /// Acceptance 1 and 2: the naming rule.
    #[test]
    fn words_name_a_project_by_its_path_or_unique_last_part() {
        let one = ["acme/widgets"];
        assert!(names("just lift acme/widgets", "acme/widgets", &one));
        assert!(names("Lift WIDGETS, please", "acme/widgets", &one));
        assert!(names("(widgets)", "acme/widgets", &one));
        assert!(!names("lift widgets-api", "acme/widgets", &one));
        assert!(!names("lift widgets_x and widgets.", "acme/widgets", &one));
        assert!(!names("lift mywidgets", "acme/widgets", &one));
        assert!(!names("lift other/widgets", "acme/widgets", &one));
        let two = ["acme/api", "other/api"];
        assert!(!names("lift api", "acme/api", &two));
        assert!(!names("lift api", "other/api", &two));
        assert!(names("lift acme/api", "acme/api", &two));
        assert!(!names("lift acme/api", "other/api", &two));
        let deep = ["grp/sub/widgets"];
        assert!(names("lift widgets", "grp/sub/widgets", &deep));
        assert!(!names("lift sub", "grp/sub/widgets", &deep));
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

    #[test]
    fn a_grant_is_refused_unless_its_words_name_each_project() {
        assert_eq!(
            grant_refusal("acme/widgets", "lift acme/widgets", false),
            None
        );
        assert!(grant_refusal("acme/widgets", "  ", false).is_some());
        assert!(grant_refusal("acme/widgets", "lift widgets-api", false).is_some());
        assert!(grant_refusal("acme", "lift acme", false).is_some());
        assert!(grant_refusal("acme/api,other/api", "lift api", false).is_some());
        assert!(grant_refusal("acme/w,acme/w", "lift acme/w", false).is_some());
        assert!(grant_refusal("g/s/w", "lift w", false).is_some());
        assert_eq!(grant_refusal("g/s/w", "lift w", true), None);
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
        assert!(loop_ended(&[], false));
        for verdict in ["-", "next"] {
            assert!(!loop_ended(&[row(verdict)], false), "{verdict}");
        }
        for verdict in ["done", "limit", "denied", "tripwire"] {
            assert!(loop_ended(&[row(verdict)], true), "{verdict}");
        }
        assert!(!loop_ended(&[row("blocked")], true));
        assert!(loop_ended(&[row("blocked")], false));
        assert!(!loop_ended(&[row(BROKEN)], false));
        assert!(loop_ended(&[row(BROKEN), row(BROKEN)], false));
    }
}
