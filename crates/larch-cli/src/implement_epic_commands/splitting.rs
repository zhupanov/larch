//! `split-start` under protocol 2 (#9165): an owner's split of its step at
//! the start, checked whole, then posted, filed and recorded once each, so a
//! run stopped anywhere can run again.

use super::{
    Outcome, Run, StepOnlyArgs, Verb,
    binding::with_forge,
    checkpoint::marked_by_run,
    finding::{a_child, adopt},
    read_optional_file, write_atomic,
};
use larch_core::implement_epic::{
    forge::RunForge,
    found::{AGAINST_NONE, filed_row},
    split::{self, Part, Row},
    table::project_of,
    utc_now,
};
use std::path::Path;

/// The owner's split in the step directory.
const SPLIT_FILE: &str = "split.md";
/// The parts filed so far, one row each, written right after each filing.
const ROWS_FILE: &str = "split.tsv";

/// What the checks before anything is written read and settled.
struct Checked {
    /// `split.md` as the owner wrote it.
    text: String,
    parts: Vec<Part>,
    /// `part-<i>.md` for parts 2 up.
    bodies: Vec<String>,
    rows: Vec<Row>,
    /// The step's issue.
    issue: String,
}

/// `larch implement-epic split-start --run <run> --step <step>`.
///
/// # Errors
/// Fails on a forge error or a file it cannot write once something is
/// posted or filed; running it again goes on from there.
pub fn split_start(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Ok(refused(
            "split-start is protocol 2's: this run is protocol 1",
        ));
    }
    let name = args.step.as_str();
    let dir = run.step_dir(name)?;
    let checked = match check(&run, &dir, name) {
        Ok(checked) => checked,
        Err(why) => return Ok(refused(&why)),
    };
    with_forge(&run.epic(), async |forge, _| {
        record(forge, &run, &dir, name, checked).await
    })
}

/// `split refused <why>`, exit 1.
fn refused(why: &str) -> Outcome {
    Outcome::with_code(
        vec![format!("split refused {}", why.replace(['\r', '\n'], " "))],
        1,
    )
}

/// Read the owner's files and `split.tsv`, and check the whole split
/// against the table.
fn check(run: &Run, dir: &Path, name: &str) -> Result<Checked, String> {
    let text = read_optional_file(&dir.join(SPLIT_FILE))?;
    if text.is_empty() {
        return Err(format!("{SPLIT_FILE} is missing or empty"));
    }
    let parts = split::parse(&text)?;
    let read: Vec<Option<String>> = parts
        .iter()
        .skip(1)
        .map(|part| {
            read_optional_file(&dir.join(format!("part-{}.md", part.number)))
                .map(|body| (!body.is_empty()).then_some(body))
        })
        .collect::<Result<_, _>>()?;
    let rows = split::parse_rows(&read_optional_file(&dir.join(ROWS_FILE))?)?;
    let table = run.table()?;
    let plan = split::plan(&table, name, &parts, &read, &rows)?;
    Ok(Checked {
        text,
        parts,
        bodies: read.into_iter().flatten().collect(),
        rows,
        issue: plan.issue,
    })
}

/// Post the split, file each part once, and change the table.
async fn record(forge: &dyn RunForge, run: &Run, dir: &Path, name: &str, checked: Checked) -> Verb {
    if let Some(why) = retitled(forge, &checked).await? {
        return Ok(refused(&why));
    }
    let issue = checked.issue.as_str();
    let project = project_of(issue)
        .ok_or_else(|| format!("`{issue}` is no issue"))?
        .to_owned();
    let mut lines = vec![post(forge, issue, name, &checked.text).await?];
    let mut rows = checked.rows.clone();
    let mut issues = Vec::new();
    for (part, body) in checked.parts.iter().skip(1).zip(&checked.bodies) {
        let step = split::part_step(name, part.number);
        let kept = rows
            .iter()
            .find(|row| row.part == part.number)
            .map(|row| row.issue.clone());
        let (filed, how) = if let Some(filed) = kept {
            (filed, "kept")
        } else {
            let marker = split::part_marker(name, part.number);
            let (filed, how) = match marked_issue(forge, &project, &part.title, &marker).await? {
                Some(found) => (found, "found"),
                None => (
                    forge
                        .create_issue(&project, &part.title, &split::marked(body, &marker), &[])
                        .await
                        .map_err(|error| error.to_string())?,
                    "filed",
                ),
            };
            rows.push(Row {
                part: part.number,
                issue: filed.clone(),
                step: step.clone(),
            });
            write_atomic(&dir.join(ROWS_FILE), &split::render_rows(&rows))?;
            (filed, how)
        };
        lines.push(format!("part {} {filed} {step} {how}", part.number));
        lines.extend(found_and_adopted(forge, run, name, &filed, how == "filed").await?);
        issues.push(Some(filed));
    }
    let mut table = run.table()?;
    lines.extend(split::change_table(
        &mut table,
        name,
        &checked.parts,
        &issues,
    )?);
    run.save_table(&table)?;
    lines.push(format!("noted {name}"));
    lines.push(format!("split {name} {} parts", checked.parts.len()));
    Ok(Outcome::ok(lines))
}

/// A refusal naming the first part whose title differs from its
/// `split.tsv` row's issue: the split was rewritten since that row.
async fn retitled(forge: &dyn RunForge, checked: &Checked) -> Result<Option<String>, String> {
    for row in &checked.rows {
        let Some(part) = checked.parts.iter().find(|part| part.number == row.part) else {
            continue;
        };
        let read = forge
            .read_issue(&row.issue)
            .await
            .map_err(|error| format!("{}: {error}", row.issue))?;
        if split::bare_title(&read.title) != part.title {
            return Ok(Some(format!(
                "part {}'s title differs from its {ROWS_FILE} row: {} is titled `{}`",
                row.part, row.issue, read.title
            )));
        }
    }
    Ok(None)
}

/// Post `split.md` on the step's issue under its marker, unless a comment of
/// the run's account carries the marker.
async fn post(forge: &dyn RunForge, issue: &str, name: &str, text: &str) -> Result<String, String> {
    let marker = split::split_marker(name);
    if marked_by_run(forge, issue, &marker)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(format!("posted already {issue}"));
    }
    forge
        .post_comment(issue, &split::marked(text, &marker))
        .await
        .map_err(|error| error.to_string())?;
    Ok(format!("posted {issue}"))
}

/// The open issue of `project` titled `title` whose body carries `marker`:
/// a part the forge filed before a stop kept it out of `split.tsv`.
async fn marked_issue(
    forge: &dyn RunForge,
    project: &str,
    title: &str,
    marker: &str,
) -> Result<Option<String>, String> {
    let Some(found) = forge
        .find_open_issue(project, title)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let read = forge
        .read_issue(&found)
        .await
        .map_err(|error| format!("{found}: {error}"))?;
    Ok((read.open && split::carries(&read.body, marker)).then_some(found))
}

/// The part's found row, written once, and its adoption as a child of the
/// epic through the finding path. A part filed before this run is adopted
/// only when it is no child yet.
async fn found_and_adopted(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
    issue: &str,
    new: bool,
) -> Result<Option<String>, String> {
    let mut found = run.found()?;
    if !found.iter().any(|row| row.issue == issue) {
        let date = utc_now().chars().take(10).collect::<String>();
        found.push(filed_row(issue, name, AGAINST_NONE, &date));
        run.save_found(&found)?;
    }
    if !new && a_child(forge, &run.epic(), issue).await.unwrap_or(false) {
        return Ok(None);
    }
    Ok(adopt(forge, run, issue, name)
        .await?
        .map(|line| line.replace('\t', " ")))
}
