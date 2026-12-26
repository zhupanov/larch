//! `split-start` under protocol 2 (#9165): an owner's split of its step at
//! the start, checked whole, then posted, filed and recorded once each, so a
//! run stopped anywhere can run again.

use super::{
    Outcome, Run, StepOnlyArgs, Verb,
    binding::with_forge,
    checkpoint::marked_by_run,
    finding::{a_child, adopt},
    read_optional_file,
    recording::StateLock,
    write_atomic,
};
use larch_core::implement_epic::{
    forge::{AccessTier, Issue, Parent, RunForge},
    found::{AGAINST_NONE, filed_row},
    split::{self, Claim, Part, PartId, Row},
    table::project_of,
    utc_now,
};
use larch_core::redact_issue_text_outbound;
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
    stopped("refused", why)
}

/// `split <word> <why>`, exit 1.
fn stopped(word: &str, why: &str) -> Outcome {
    Outcome::with_code(
        vec![format!("split {word} {}", why.replace(['\r', '\n'], " "))],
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
    let issue = checked.issue.as_str();
    let project = project_of(issue)
        .ok_or_else(|| format!("`{issue}` is no issue"))?
        .to_owned();
    let epic = run.epic();
    let settled = match settle(forge, &epic, name, &project, &checked).await {
        Ok(settled) => settled,
        Err(Halt::Refused(why)) => return Ok(refused(&why)),
        Err(Halt::Unsettled(why)) => return Ok(stopped("unsettled", &why)),
        Err(Halt::Failed(why)) => return Err(why),
    };
    let mut lines = vec![post(forge, issue, name, &checked.text).await?];
    let mut rows = checked.rows.clone();
    let mut issues = Vec::new();
    let parts = checked.parts.iter().skip(1).zip(&checked.bodies);
    for ((part, body), settled) in parts.zip(settled) {
        let step = split::part_step(name, part.number);
        let (filed, how) = if let Some(settled) = settled {
            settled
        } else {
            let id = PartId {
                epic: &epic,
                source: issue,
                step: name,
                part: part.number,
            };
            let filed = forge
                .create_issue(
                    &project,
                    &part.title,
                    &split::marked(body, &id.marker()),
                    &[],
                )
                .await
                .map_err(|error| error.to_string())?;
            (filed, "filed")
        };
        if how != "kept" {
            rows.push(Row {
                part: part.number,
                issue: filed.clone(),
                step: step.clone(),
            });
            write_atomic(&dir.join(ROWS_FILE), &split::render_rows(&rows))?;
        }
        lines.push(format!("part {} {filed} {step} {how}", part.number));
        lines.extend(found_and_adopted(forge, run, name, &filed, how == "filed").await?);
        issues.push(Some(filed));
    }
    let _lock = StateLock::take(run, name)?;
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

/// What the forge says of each part before anything is written: its issue
/// and `kept` or `found`, or `None` for a part to file.
type Settled = Vec<Option<(String, &'static str)>>;

/// Why a split stops with nothing posted, filed or changed.
enum Halt {
    /// The owner's files are at fault: a successor writes them again.
    Refused(String),
    /// Which issue is a part, or whose, is not certain: a person settles it.
    Unsettled(String),
    /// A forge or file error: running it again goes on.
    Failed(String),
}

impl From<String> for Halt {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

/// Settle every part's issue, its `split.tsv` rows first, then the parts an
/// interrupted run filed, sought among all open issues of the project.
async fn settle(
    forge: &dyn RunForge,
    epic: &str,
    name: &str,
    project: &str,
    checked: &Checked,
) -> Result<Settled, Halt> {
    let id = |part: u32| PartId {
        epic,
        source: &checked.issue,
        step: name,
        part,
    };
    for part in checked.parts.iter().skip(1) {
        let issues: Vec<&str> = checked
            .rows
            .iter()
            .filter(|row| row.part == part.number)
            .map(|row| row.issue.as_str())
            .collect();
        match issues.as_slice() {
            [] => {}
            [issue] => saved(forge, &id(part.number), project, part, issue).await?,
            more => {
                return Err(Halt::Unsettled(format!(
                    "part {}: {ROWS_FILE} has {} rows of it, {}: remove the wrong ones",
                    part.number,
                    more.len(),
                    more.join(", ")
                )));
            }
        }
    }
    let row = |part: &Part| checked.rows.iter().find(|row| row.part == part.number);
    let open = if checked.parts.iter().skip(1).all(|part| row(part).is_some()) {
        Vec::new()
    } else {
        forge
            .open_issues(project)
            .await
            .map_err(|error| format!("the open issues of {project}: {error}"))?
    };
    let mut settled = Settled::new();
    for part in checked.parts.iter().skip(1) {
        settled.push(match row(part) {
            Some(row) => Some((row.issue.clone(), "kept")),
            None => recovered(forge, &id(part.number), project, part, &open)
                .await?
                .map(|issue| (issue, "found")),
        });
    }
    Ok(settled)
}

/// Check that a `split.tsv` row's issue, open or closed, is this part.
async fn saved(
    forge: &dyn RunForge,
    id: &PartId<'_>,
    project: &str,
    part: &Part,
    issue: &str,
) -> Result<(), Halt> {
    let read = read(forge, issue).await?;
    let why = if !split::in_project(&read, project) {
        Some("it is of another project")
    } else if outsider(forge, project, &read).await? {
        Some("an account that can't write to the project filed it")
    } else {
        doubt(forge, id, &read, id.judge(&read.body)).await?
    };
    if let Some(why) = why {
        return Err(Halt::Unsettled(format!(
            "part {}: its {ROWS_FILE} row names {issue}: {why}; {}, or remove the row",
            id.part,
            remedy(id)
        )));
    }
    titled(&read, part, &format!("its {ROWS_FILE} row"))
}

/// The open issue an interrupted run filed for this part, if any: the only
/// one that may be it, and certainly it. A title decides nothing.
async fn recovered(
    forge: &dyn RunForge,
    id: &PartId<'_>,
    project: &str,
    part: &Part,
    open: &[Issue],
) -> Result<Option<String>, Halt> {
    let mut candidates = Vec::new();
    for issue in open {
        let claim = id.judge(&issue.body);
        if claim == Claim::Other || outsider(forge, project, issue).await? {
            continue;
        }
        candidates.push((issue, doubt(forge, id, issue, claim).await?));
    }
    match candidates.as_slice() {
        [] => Ok(None),
        [(issue, None)] => {
            let reference = issue.reference.as_str();
            let now = read(forge, reference).await?;
            if !now.open || !split::in_project(&now, project) || now.body != issue.body {
                return Err(Halt::Failed(format!(
                    "{reference} changed while part {} was sought: run split-start again",
                    id.part
                )));
            }
            titled(&now, part, "the issue filed for it")?;
            Ok(Some(reference.to_owned()))
        }
        several => {
            let named: Vec<String> = several
                .iter()
                .map(|(issue, why)| {
                    let why = why.unwrap_or("its marker and its first line name this part");
                    format!("{} ({why})", issue.reference)
                })
                .collect();
            Err(Halt::Unsettled(format!(
                "part {}: {} may be it; {}; give another epic's part, as its only marker line, one that names that epic and the issue it split, `{}`; close only a stray duplicate",
                id.part,
                named.join(", "),
                remedy(id),
                PartId {
                    epic: "<its epic>",
                    source: "<its split issue>",
                    ..*id
                }
                .marker()
            )))
        }
    }
}

/// Why `issue`, of `claim`, is not certainly the part; `None` when it is.
async fn doubt(
    forge: &dyn RunForge,
    id: &PartId<'_>,
    issue: &Issue,
    claim: Claim,
) -> Result<Option<&'static str>, String> {
    Ok(match claim {
        // A part whose child link failed has no parent, and stays the part.
        Claim::Ours => (parent(forge, &issue.reference, id.epic).await? == Parent::Other)
            .then_some("its marker names this epic, and it is another epic's child"),
        Claim::Unclear(why) => Some(why),
        Claim::Other => Some("its marker or its first line names another part, or none"),
        Claim::Old => {
            let part = parent(forge, &issue.reference, id.epic).await?;
            split::old_part(part, parent(forge, id.source, id.epic).await?)
        }
    })
}

async fn parent(forge: &dyn RunForge, issue: &str, epic: &str) -> Result<Parent, String> {
    forge
        .parent_of(issue, epic)
        .await
        .map_err(|error| format!("{issue}'s parent: {error}"))
}

/// Whether someone who can't write to the project filed `issue`: the run
/// files its own parts, so no such issue is one, whatever its body says.
async fn outsider(forge: &dyn RunForge, project: &str, issue: &Issue) -> Result<bool, String> {
    let Some(author) = &issue.author else {
        return Ok(true);
    };
    let account = forge
        .current_user()
        .await
        .map_err(|error| error.to_string())?;
    if author.id == account.id {
        return Ok(false);
    }
    forge
        .access_level(project, author)
        .await
        .map(|tier| tier < AccessTier::Write)
        .map_err(|error| format!("{}'s access to {project}: {error}", author.login))
}

/// What a person does to an issue for `split-start` to take it as the part.
fn remedy(id: &PartId<'_>) -> String {
    format!(
        "to make an issue this part, give its body the first line of part-{}.md and `{}` as its only marker line, and leave it no parent but this epic",
        id.part,
        id.marker()
    )
}

async fn read(forge: &dyn RunForge, issue: &str) -> Result<Issue, String> {
    forge
        .read_issue(issue)
        .await
        .map_err(|error| format!("{issue}: {error}"))
}

/// Refuse a part whose issue has another title: the split was rewritten
/// since it was filed.
fn titled(issue: &Issue, part: &Part, source: &str) -> Result<(), Halt> {
    let title = split::bare_title(&issue.title);
    // The forge holds the title as it was sent, its secrets redacted.
    if title == part.title
        || redact_issue_text_outbound(&part.title).is_ok_and(|sent| sent == title)
    {
        return Ok(());
    }
    Err(Halt::Refused(format!(
        "part {}'s title differs from {source}: {} is titled `{}`",
        part.number, issue.reference, issue.title
    )))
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
