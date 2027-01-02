//! The confirmed findings of an epic's final review, filed as children of the
//! epic that repair them (#9566).
//!
//! Which step repairs a finding stands in the step's note, which is part of the
//! epic's state. So everything here can be done again after a stop: a finding
//! that a step names is done, and each write outside is looked for before it is
//! made. The driver's groups are kept before the first filing, in a folder that the
//! loop's sessions on this machine share.
//! On another machine what no step names yet is grouped anew.

use super::{
    FoundArgs, Repairs, Run,
    binding::with_forge,
    checkpoint::marked_by_run,
    epic_driver,
    epic_snapshot::{folder, kept},
    finding::{file_found, waits_too},
    lasting, progress, read_file,
    recording::StateLock,
    recovering::earlier_dirs,
    relocating,
    room::{self, Unfiled, unfiled},
    round_files::{names_in, write_durable},
    splitting::outsider,
    write_atomic,
};
use crate::{review_engine_commands::driving::save, run_and_debug_commands::review::held_in_turn};
use larch_core::{
    implement_epic::{
        epic_snapshot::renamed,
        forge::{Failure, FailureKind, Issue, Parent, RunForge},
        found::{AGAINST_NONE, FoundKind, NewStep, check_new_step, new_step, step_name},
        grand_review::{Finding, Findings, Reference},
        ops::add_step,
        phases::review_of,
        protocol,
        relocation::{names_before, rename_project},
        repair_children::{
            Beside, Left, PRIVATE_FILE, Repaired, Searched, Waits, ever_repaired_by, is_entry,
            is_of_lost_review, keeps_back, kept_alone, left, marked, marker as repair_marker,
            markers, noted, outlived, private_file, repaired_before, repaired_by, step_moved,
            unmarked, unmerged, waited, withholds,
        },
        table::{MovedRow, StateTable, Step, StepState, epic_digest, project_of, same_mark},
    },
    review_engine::{
        asking::Request,
        grouping::{Group, Grouping, MOST, On, Ordered, Ungrouped, combinable, order},
        localizing::{Audience, names_closed},
        subject::{Digest, Place, Severity, Unit},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    time::Duration,
};

/// What stands for words of the driver's that name an issue for members alone.
const NAMES_KEPT: &str = "The words on this name an issue that not everyone here can read.";
/// What stands for an earlier repair and its issue, where that one is for members alone.
const OUTLIVED_KEPT: &str = "one whose issue not everyone here can read";
const REQUEST: &str = "request.md";
const GROUPS: &str = "groups.json";
const PENDING: &str = "pending-";
/// The [`private_file`] of a step whose review is kept private, where no text of a finding
/// says so.
const REVIEWED: &str = "review";
const REVIEWED_TEXT: &str =
    "The issue of this step keeps a finding private, so the words of its review are here alone.\n";
/// How long an issue may be missing from the forge's list after it was made.
const LATE: Duration = Duration::from_mins(10);

/// The findings of a settled round, whole, with those of all rounds before it.
pub struct Reviewed<'a> {
    pub place: &'a Place,
    pub all: &'a [Findings],
    /// Every project that the epic lands in, and what not everyone there can read.
    pub audience: Audience<'a>,
    /// What the code had that each cycle searched.
    pub searched: &'a Searched,
}

/// What the findings of a round need next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next {
    /// The driver groups what is left, in answer to this request.
    Group(PathBuf),
    /// Nobody knows yet whether an issue was made: the same again in a while.
    Wait,
    /// Every finding that can be repaired has its step.
    Filed,
}

/// Say what is next for the findings of a round, once what was begun is done, and
/// the lines that tell of it.
///
/// # Errors
/// What the forge or `found` refuses. The same again goes on from there.
pub async fn next(
    forge: &dyn RunForge,
    run: &Run,
    reviewed: &Reviewed<'_>,
) -> Result<(Next, Vec<String>), String> {
    let mut work = Work::open(forge, run, reviewed)?;
    let _held = held_in_turn(&work.dir)?;
    work.go_on().await
}

/// Take the driver's `answer` to [`Next::Group`]. [`next`] files its groups.
///
/// # Errors
/// An answer that is refused, in words for the driver, and steps that the epic's
/// description has no room for.
pub async fn answered(
    forge: &dyn RunForge,
    run: &Run,
    reviewed: &Reviewed<'_>,
    answer: &str,
) -> Result<(), String> {
    let mut work = Work::open(forge, run, reviewed)?;
    let _held = held_in_turn(&work.dir)?;
    work.moved = moved_out(run)?;
    if work.is_pending()? {
        return Err(
            "nobody knows yet whether an issue of the kept groups was made: ask what is next first"
                .to_owned(),
        );
    }
    let grouping = work.taken(answer).await?;
    work.room(&grouping).await?;
    save(&work.dir, GROUPS, &grouping)
}

/// File `grouping`, which nobody has to agree on any more, and the lines that tell
/// of it. `false` when nobody knows yet whether an issue was made.
///
/// # Errors
/// As [`next`].
pub(super) async fn file_groups(
    forge: &dyn RunForge,
    run: &Run,
    reviewed: &Reviewed<'_>,
    grouping: &Grouping,
) -> Result<(bool, Vec<String>), String> {
    let mut work = Work::open(forge, run, reviewed)?;
    let _held = held_in_turn(&work.dir)?;
    work.moved = moved_out(run)?;
    // As they were first filed, by the names that the projects have now.
    let known = kept::<Grouping>(&work.dir.join(GROUPS), reviewed.place, &work.moves)?;
    let known = known.map(|it| renamed(&it, &work.moves)).transpose()?;
    if known.as_ref() != Some(grouping) {
        work.room(grouping).await?;
        save(&work.dir, GROUPS, grouping)?;
    }
    let filed = work.file(grouping).await?;
    if filed {
        work.keep_private(&run.table()?)?;
    }
    Ok((filed, work.lines))
}

/// The text of an issue with the comments that the run's account made there. A line that
/// says what the issue repairs is in it only where that account wrote it.
async fn whole(forge: &dyn RunForge, reference: &str) -> Result<Issue, String> {
    let failed = |why: Failure| format!("{reference}: {why}");
    let mut issue = forge.read_issue(reference).await.map_err(failed)?;
    let account = forge.current_user().await.map_err(failed)?;
    let by = issue.author.as_ref();
    if by.is_none_or(|by| by.login != account.login) {
        issue.body = unmarked(&issue.body);
    }
    for comment in forge.comments(reference).await.map_err(failed)? {
        if comment.author == account.login {
            issue.body = format!("{}\n{}", issue.body, comment.body);
        }
    }
    Ok(issue)
}

/// The findings of the children that the operator moved out of the epic, by larch's own
/// record of each move.
///
/// # Errors
/// The record can't be read.
pub(super) fn moved_out(run: &Run) -> Result<BTreeSet<Reference>, String> {
    let moved = run.moved()?;
    let each = moved.iter().flat_map(|row| repaired_by(&step_moved(row)));
    Ok(each.collect())
}

/// The findings of lost reviews whose children the operator moved out of the epic, each
/// with its review.
///
/// # Errors
/// The record can't be read.
pub(super) fn moved_out_before(run: &Run) -> Result<BTreeSet<(u32, Reference)>, String> {
    let (moved, mut all) = (run.moved()?, BTreeSet::new());
    for review in 1..progress::review(run)? {
        for row in &moved {
            let before = repaired_before(&step_moved(row), review);
            all.extend(before.into_iter().map(|it| (review, it)));
        }
    }
    Ok(all)
}

/// The steps with a directory that has the text of a private finding, in `run` or an
/// earlier one of its loop, or what [`reviewed_in_private`] found out.
///
/// # Errors
/// The loop's runs or a directory can't be read.
pub(super) fn private_steps(run: &Run) -> Result<BTreeSet<String>, String> {
    // The directory of all steps, in each earlier run.
    let mut roots = earlier_dirs(run, ".")?;
    roots.extend(lasting::steps(run));
    roots.push(run.dir.join("steps"));
    let mut all = BTreeSet::new();
    for root in roots {
        let failed = |error: std::io::Error| format!("{}: {error}", root.display());
        let steps = match fs::read_dir(&root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            steps => steps.map_err(failed)?,
        };
        for step in steps {
            let step = step.map_err(failed)?;
            if step.path().is_dir()
                && (names_in(&step.path())?.iter()).any(|it| it.starts_with(PRIVATE_FILE))
            {
                all.insert(step.file_name().to_string_lossy().into_owned());
            }
        }
    }
    Ok(all)
}

/// Whether `issue` has no step, or each is one that hasn't ended and names no finding: a
/// session that saw the issue alone added it.
fn without_findings(table: &StateTable, issue: &str) -> bool {
    let steps = table.sharing(issue);
    let mut all = steps.iter();
    all.all(|it| !it.state.is_finished() && ever_repaired_by(it).is_empty())
}

/// Keep the private file `name` with its `text` for the owner of `step`, and for those of
/// later runs: where it is, by a path that outlasts the run if there is one, and whether
/// this run's owner had none.
///
/// # Errors
/// It can't be written.
pub(super) fn keep_text(
    run: &Run,
    step: &str,
    (name, text): &(String, String),
) -> Result<(PathBuf, bool), String> {
    let kept = lasting::kept(run, step)?;
    let lasting = match kept.into_iter().find(|it| it.ends_with(name)) {
        None => lasting::keep(run, step, (name, text))?,
        there => there,
    };
    let own = run.step_dir(step)?.join(name);
    let is_new = !own.exists();
    if is_new {
        write_atomic(&own, text)?;
    }
    Ok((lasting.unwrap_or(own), is_new))
}

/// Name the private texts of `review`, whose records are lost, for it: the next review
/// uses the names of its findings again.
///
/// # Errors
/// What can't be read or renamed.
pub(super) fn of_lost_review(run: &Run, review: u32) -> Result<(), String> {
    for root in lasting::steps(run)
        .into_iter()
        .chain([run.dir.join("steps")])
    {
        for step in names_in(&root)? {
            let dir = root.join(step);
            if !dir.is_dir() {
                continue;
            }
            for name in names_in(&dir)? {
                let what = (name.strip_prefix(PRIVATE_FILE)).and_then(|it| it.strip_suffix(".md"));
                // One of an earlier lost review has its name already.
                let Some(what) = what.filter(|it| is_entry(&format!("repairs {it}"))) else {
                    continue;
                };
                let to = dir.join(private_file(&format!("review-{review}-{what}")));
                fs::rename(dir.join(&name), &to)
                    .map_err(|error| format!("{}: {error}", to.display()))?;
            }
        }
    }
    Ok(())
}

/// Give this run's owner of `step` the private texts that an earlier run kept for it. The
/// findings that it repairs and whose text is gone for good: only the machine had it, by
/// their issue.
///
/// # Errors
/// What can't be read or written, so nobody knows.
pub(super) async fn lost_texts(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
) -> Result<Vec<Reference>, String> {
    let dir = run.step_dir(&step.name)?;
    let table = run.table()?;
    let others = beside(&table, step);
    for one in others.iter().map(|it| &it.name).chain([&step.name]) {
        let mut files = lasting::kept(run, one)?;
        if *one != step.name {
            let dir = run.step_dir(one)?;
            files.extend(names_in(&dir)?.iter().map(|name| dir.join(name)));
        }
        for file in files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with(PRIVATE_FILE) && !dir.join(&*name).exists() {
                write_atomic(&dir.join(&*name), &read_file(&file)?)?;
            }
        }
    }
    let here = names_in(&dir)?;
    let mut lost = repaired_at(&table, step);
    lost.retain(|one| {
        let of_one = format!("-{}.md", one.name());
        !(here.iter()).any(|it| it.starts_with(PRIVATE_FILE) && it.ends_with(&of_one))
    });
    let Some(issue) = step.issue.as_ref().filter(|_| !lost.is_empty()) else {
        return Ok(Vec::new());
    };
    let text = whole(forge, issue).await?.body;
    lost.retain(|it| withholds(&text, it));
    Ok(lost)
}

/// Why no owner can repair what `step` is for: nobody has the text any more.
///
/// # Errors
/// As [`lost_texts`].
pub(super) fn nothing_told(run: &Run, step: &Step) -> Result<Option<String>, String> {
    if repaired_at(&run.table()?, step).is_empty() {
        return Ok(None);
    }
    let lost = with_forge(&run.epic(), async |forge, _| {
        lost_texts(forge, run, step).await
    })?;
    let names: Vec<String> = lost.iter().map(Reference::name).collect();
    Ok((!names.is_empty()).then(|| {
        format!(
            "{} stays open: its text was kept on the machine alone and is lost, so nobody can say what to repair",
            names.join(", ")
        )
    }))
}

/// Whether `step`, or another step for the same issue, is one of [`private_steps`].
///
/// # Errors
/// As [`private_steps`].
pub(super) fn has_private(run: &Run, step: &str) -> Result<bool, String> {
    let (private, table) = (private_steps(run)?, run.table()?);
    let others = table.get(step).map_or_default(|it| beside(&table, it));
    let mut names = others.iter().map(|it| it.name.as_str()).chain([step]);
    Ok(names.any(|it| private.contains(it)))
}

/// The steps of `table` for the issue of `step`, itself among them: the rest of a repair
/// can have a step of its own.
fn beside<'t>(table: &'t StateTable, step: &Step) -> Vec<&'t Step> {
    (step.issue.as_deref()).map_or_default(|issue| table.sharing(issue))
}

/// The findings that the issue of `step` is for: only its first step may name them.
fn repaired_at(table: &StateTable, step: &Step) -> Vec<Reference> {
    let mut all = ever_repaired_by(step);
    for one in beside(table, step).into_iter().flat_map(ever_repaired_by) {
        if !all.contains(&one) {
            all.push(one);
        }
    }
    all
}

/// Whether `step` of `epic` in `table` repairs a finding that is kept private, by the
/// files of `run` or else by the step's issue. What is said of such a repair can tell of
/// the finding in any words, so none of it goes to a forge.
///
/// # Errors
/// The files or the issue can't be read, so nobody knows.
pub(super) async fn is_kept_private(
    forge: &dyn RunForge,
    (epic, run): (&str, Option<&Run>),
    (table, step): (&StateTable, &Step),
) -> Result<bool, String> {
    let private = run.map_or_else(|| Ok(BTreeSet::new()), private_steps)?;
    is_one_kept_private(forge, (epic, run, &private), (table, step)).await
}

/// [`is_kept_private`], where `private` is what [`private_steps`] gives for `run`: who asks
/// for many steps reads the directories once.
///
/// # Errors
/// The issue can't be read, so nobody knows.
pub(super) async fn is_one_kept_private(
    forge: &dyn RunForge,
    (epic, run, private): (&str, Option<&Run>, &BTreeSet<String>),
    (table, step): (&StateTable, &Step),
) -> Result<bool, String> {
    let others = beside(table, step);
    // A note can lack what the step repairs, and the file is there all the same.
    let mut names = others.iter().map(|it| &it.name).chain([&step.name]);
    if names.any(|it| private.contains(it)) {
        return Ok(true);
    }
    let findings: Vec<Reference> = others.into_iter().flat_map(ever_repaired_by).collect();
    if findings.is_empty() {
        return Ok(false);
    }
    let Some((issue, project)) = (step.issue.as_ref()).and_then(|it| Some((it, project_of(it)?)))
    else {
        return Ok(true);
    };
    let moves = run.map_or_else(|| Ok(Vec::new()), relocating::moves)?;
    let text = by_now(&whole(forge, issue).await?.body, epic, &moves);
    Ok(keeps_back(&text, epic, project, &findings))
}

/// [`is_kept_private`] for the review of `step` in `run`, which keeps it for those that
/// read the review's files later and have no forge at hand.
///
/// # Errors
/// As [`is_kept_private`], and a file that can't be written.
pub(super) async fn reviewed_in_private(
    forge: &dyn RunForge,
    run: &Run,
    (table, step): (&StateTable, &Step),
) -> Result<bool, String> {
    let private = is_kept_private(forge, (&run.epic(), Some(run)), (table, step)).await?;
    if private && !has_private(run, &step.name)? {
        let dir = run.step_dir(&step.name)?;
        write_durable(
            &dir,
            &private_file(REVIEWED),
            REVIEWED_TEXT.as_bytes(),
            None,
        )?;
    }
    Ok(private)
}

/// The marked `body` of an issue, by the names that the projects and `epic` have after
/// `moves`.
fn by_now(body: &str, epic: &str, moves: &[(String, String)]) -> String {
    let text = moves.iter().fold(body.to_owned(), |text, (from, to)| {
        rename_project(&text, from, to)
    });
    let (epic, _) = review_of(epic);
    let before = names_before(epic, moves).into_iter();
    before.fold(text, |text, was| {
        text.replace(&epic_digest(&was), &epic_digest(epic))
    })
}

/// The request that [`Next::Group`] names, made anew. `None` when nothing is left to
/// group.
///
/// # Errors
/// What the forge refuses.
pub async fn asked_anew(
    forge: &dyn RunForge,
    run: &Run,
    reviewed: &Reviewed<'_>,
) -> Result<Option<PathBuf>, String> {
    let mut work = Work::open(forge, run, reviewed)?;
    let _held = held_in_turn(&work.dir)?;
    work.moved = moved_out(run)?;
    work.request().await
}

struct Work<'a> {
    forge: &'a dyn RunForge,
    run: &'a Run,
    /// The epic, as the marks of its present review name it.
    epic: String,
    reviewed: &'a Reviewed<'a>,
    dir: PathBuf,
    lines: Vec<String>,
    /// The changes of name of the epic's projects: an older text has the old ones.
    moves: Vec<(String, String)>,
    /// The findings of children that the operator moved out of the epic.
    moved: BTreeSet<Reference>,
    /// The issues that the driver likens groups to.
    likened: BTreeSet<String>,
}

/// An issue that is there, and the line by which it is known.
struct There {
    issue: String,
    marker: String,
}

/// What was kept right before the forge was written to for a repair.
struct Begun {
    file: PathBuf,
    /// `None` while nobody knows whether it was made.
    issue: Option<String>,
    findings: Vec<Reference>,
}

/// Whether an issue that the driver names can be used.
enum Usable {
    Yes(Box<Issue>),
    /// It can't, for a reason that its project may read.
    No(&'static str),
    /// Nothing is said of it.
    Unread,
}

impl<'a> Work<'a> {
    fn open(
        forge: &'a dyn RunForge,
        run: &'a Run,
        reviewed: &'a Reviewed<'a>,
    ) -> Result<Self, String> {
        if !protocol::keeps_remainders(run.protocol()?) {
            return Err("only a review of protocol 3 has repair children".to_owned());
        }
        let place = reviewed.place;
        let name = match place.unit {
            Unit::Epic { cycle } => format!("C{cycle}-R{}", place.round),
            Unit::Repairs { cycle, .. } => format!("C{cycle}-V"),
            Unit::Resolution { ref check } => check.to_uppercase(),
            _ => return Err(format!("{place} is no round of an epic's review")),
        };
        if place.subject != run.epic() {
            return Err(format!("the findings are of {place}"));
        }
        let dir = folder(run).join("repairs").join(name);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Self {
            forge,
            run,
            epic: progress::epic_in_review(run)?,
            reviewed,
            dir,
            lines: Vec::new(),
            moves: relocating::moves(run)?,
            moved: BTreeSet::new(),
            likened: BTreeSet::new(),
        })
    }

    /// The repairs that were begun and that no step of `table` holds. A session that
    /// broke off can have had the step and recorded it nowhere.
    fn begun(&self, table: &StateTable) -> Result<Vec<Begun>, String> {
        let shown = |error: std::io::Error| format!("{}: {error}", self.dir.display());
        let held: BTreeSet<Reference> = table.steps.iter().flat_map(repaired_by).collect();
        let mut all = Vec::new();
        for entry in fs::read_dir(&self.dir).map_err(shown)? {
            let file = entry.map_err(shown)?.path();
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if !name.starts_with(PENDING) {
                continue;
            }
            let failed = |why: &dyn std::fmt::Display| format!("{}: {why}", file.display());
            let text = self.now(&fs::read_to_string(&file).map_err(|error| failed(&error))?);
            let mut lines = text.lines();
            let issue = lines.next().filter(|it| *it != "-").map(str::to_owned);
            let findings: Vec<Reference> = lines
                .map(str::parse)
                .collect::<Result<_, String>>()
                .map_err(|why| failed(&why))?;
            let is_known = |it: &Reference| held.contains(it) || self.moved.contains(it);
            if !findings.iter().any(is_known) {
                all.push(Begun {
                    file,
                    issue,
                    findings,
                });
            }
        }
        all.sort_by(|one, other| one.findings.cmp(&other.findings));
        Ok(all)
    }

    /// Whether the outcome of a creation is still to be found out.
    fn is_pending(&self) -> Result<bool, String> {
        Ok(!self.begun(&self.run.table()?)?.is_empty())
    }

    /// Whether an issue may still come that nobody finds. One that can't come any
    /// more, or can't be used, is forgotten.
    fn awaits(&mut self) -> Result<bool, String> {
        for one in self.begun(&self.run.table()?)? {
            if one.issue.is_none()
                && let Some(left) = still_late(&one.file)?
            {
                self.lines.push(format!("wait\t{}", left.as_secs()));
                return Ok(true);
            }
            fs::remove_file(&one.file).map_err(|error| error.to_string())?;
        }
        Ok(false)
    }

    /// Whether `grouping` names a step that isn't in the state.
    fn lacks(&self, grouping: &Grouping) -> Result<bool, String> {
        let table = self.run.table()?;
        let named = |group: &Group| {
            let needed = group.needs.iter().filter_map(|it| match &it.on {
                On::Step(step) => Some(step),
                On::Group(_) => None,
            });
            (needed.chain(&group.joins)).any(|it| table.get(it).is_none())
        };
        Ok(grouping.groups.iter().any(named))
    }

    /// The line that `marker` is in `issue`, which may have the projects' older names.
    async fn as_written(&self, issue: &str, marker: &str) -> Result<String, String> {
        if self.moves.is_empty() {
            return Ok(marker.to_owned());
        }
        let text = whole(self.forge, issue).await?.body;
        let line = text.lines().find(|line| same_mark(&self.now(line), marker));
        Ok(line.unwrap_or(marker).to_owned())
    }

    async fn go_on(&mut self) -> Result<(Next, Vec<String>), String> {
        self.moved = moved_out(self.run)?;
        let file = self.dir.join(GROUPS);
        let grouping = kept::<Grouping>(&file, self.reviewed.place, &self.moves)?;
        let grouping = grouping.map(|it| renamed(&it, &self.moves)).transpose()?;
        let mut grouping = grouping.as_ref();
        if let Some(it) = grouping
            && self.lacks(it)?
        {
            // An earlier session had the step. What it repairs is found by its issue.
            self.recover().await?;
            if self.lacks(it)? {
                fs::remove_file(&file).map_err(|error| error.to_string())?;
                grouping = None;
            }
        }
        let done = match grouping {
            Some(it) => {
                let filed = self.file(it).await?;
                // An earlier session may have filed groups before these.
                filed && (!self.is_ungrouped()? || self.recover().await?)
            }
            None => self.recover().await?,
        };
        let next = if !done || self.awaits()? {
            Next::Wait
        } else {
            self.repeated().await?;
            self.ask().await?
        };
        Ok((next, std::mem::take(&mut self.lines)))
    }

    fn is_ungrouped(&self) -> Result<bool, String> {
        let left = self.left(&self.run.table()?);
        Ok(left.iter().any(|it| matches!(it, Left::Group(..))))
    }

    /// The marked `body` of an issue, by the names that the projects have now.
    fn now(&self, body: &str) -> String {
        by_now(body, &self.epic, &self.moves)
    }

    /// # Errors
    /// The session is over: the next one goes on.
    fn may_file(&self) -> Result<(), String> {
        epic_driver::stops(self.run).map_or(Ok(()), Err)
    }

    fn left(&self, table: &StateTable) -> Vec<Left<'a>> {
        self.left_at(self.reviewed.place, table)
    }

    fn left_at(&self, place: &Place, table: &StateTable) -> Vec<Left<'a>> {
        let Reviewed { all, searched, .. } = self.reviewed;
        left(all, place, table, &self.moved, searched)
    }

    fn finding(&self, reference: &Reference) -> Option<&'a Finding> {
        let of = |it: &&Findings| it.project == reference.project;
        (self.reviewed.all.iter().filter(of)).find_map(|record| {
            (record.findings.iter()).find(|it| record.reference(it.number) == *reference)
        })
    }

    fn is_critical(&self, reference: &Reference) -> bool {
        self.finding(reference)
            .is_none_or(|it| it.severity == Severity::Critical)
    }

    async fn issue(&self, reference: &str) -> Result<Issue, String> {
        let read = self.forge.read_issue(reference).await;
        read.map_err(|why| format!("{reference}: {why}"))
    }

    /// Ask `then` something about what is left to group.
    async fn ungrouped<T>(&self, then: impl FnOnce(&Ungrouped<'_>) -> T) -> Result<T, String> {
        let table = self.run.table()?;
        let findings = self.left(&table).into_iter().filter_map(|it| match it {
            Left::Group(reference, finding) => Some((reference, finding)),
            _ => None,
        });
        let children = unmerged(&self.epic, &table, &self.issues_of(&table).await?);
        Ok(then(&Ungrouped {
            place: self.reviewed.place,
            audience: self.reviewed.audience,
            findings: findings.collect(),
            children: &children,
            full: self.is_full()?,
        }))
    }

    fn is_full(&self) -> Result<bool, String> {
        Ok(self.run.found()?.iter().any(|row| row.child_limit))
    }

    /// The issues of the repairs in `table` that aren't merged.
    async fn issues_of(&self, table: &StateTable) -> Result<Vec<Issue>, String> {
        let mut issues = Vec::new();
        for step in table.steps.iter().filter(|it| !it.state.is_finished()) {
            if let Some(issue) = &step.issue
                && !repaired_by(step).is_empty()
            {
                issues.push(whole(self.forge, issue).await?);
            }
        }
        Ok(issues)
    }

    async fn ask(&mut self) -> Result<Next, String> {
        let table = self.run.table()?;
        self.keep_private(&table)?;
        for one in self.left(&table) {
            match one {
                Left::Moved(reference) => (self.lines).push(format!("moved\t{reference}")),
                Left::Untold(reference) => (self.lines).push(format!("untold\t{reference}")),
                Left::Group(..) | Left::Again(..) => {}
            }
        }
        Ok(self.request().await?.map_or(Next::Filed, Next::Group))
    }

    async fn request(&self) -> Result<Option<PathBuf>, String> {
        let Some(request) = self.ungrouped(requested).await?? else {
            return Ok(None);
        };
        // An answer names the request it is to, so an older one is refused.
        let file = self.dir.join(REQUEST);
        write_atomic(&file, &request.text)?;
        Ok(Some(file))
    }

    /// See that the owner of each private finding of the round has its text.
    fn keep_private(&mut self, table: &StateTable) -> Result<(), String> {
        for step in table.steps.iter().filter(|it| !it.state.is_finished()) {
            for reference in repaired_by(step) {
                let current = self.reviewed.all.iter().any(|record| {
                    let own = |it: &Finding| record.reference(it.number) == reference;
                    record.place == *self.reviewed.place && record.findings.iter().any(own)
                });
                let Some(finding) = self.finding(&reference).filter(|it| current && it.private)
                else {
                    continue;
                };
                let before = outlived(self.reviewed.all, &reference, table);
                match kept_alone(&reference, finding, &before) {
                    Some(file) => self.keep_back(&step.name, &[file])?,
                    None => (self.lines).push(format!("untold\t{reference}\t{}", step.name)),
                }
            }
        }
        Ok(())
    }

    async fn taken(&self, answer: &str) -> Result<Grouping, String> {
        let taken = |asked: &Ungrouped<'_>| {
            let request: Request = asked.request()?.ok_or("no finding is left to group")?;
            (asked.take(&request, answer)).map_err(|fault| fault.to_string())
        };
        self.ungrouped(taken).await?
    }

    /// The group of `repaired`, what it tells of earlier repairs and `beside`, as an issue
    /// that is written now may say them: without each issue that is for its project's
    /// members alone by now, or that can't be read.
    async fn told(
        &self,
        repaired: &Repaired<'_>,
        beside: &Beside,
    ) -> Result<(Group, BTreeMap<Reference, Vec<String>>, Beside), String> {
        let project = &repaired.group.project;
        let (mut group, mut before) = (repaired.group.clone(), repaired.outlived.clone());
        let mut beside = beside.clone();
        // What is private is written without these words, and its owner's file has them.
        let is_private = repaired.is_private();
        let mut known = self.likened.clone();
        let table = self.run.table()?;
        known.extend(table.steps.iter().filter_map(|it| it.issue.clone()));
        for issue in &known {
            let names = |text: &str| names_closed(text, issue, project);
            let is_beside = beside.blocked_by.iter().any(|(it, _)| it == issue)
                || beside.related.as_ref().is_some_and(|(it, _)| it == issue);
            let mut words: Vec<&mut String> = Vec::new();
            if !is_private {
                words.extend([&mut group.title, &mut group.why]);
                words.extend(group.needs.iter_mut().map(|it| &mut it.what));
                words.extend(beside.blocked_by.iter_mut().map(|(_, what)| what));
            }
            words.retain(|it| names(it));
            let mut earlier: Vec<&mut String> = before.values_mut().flatten().collect();
            earlier.retain(|it| names(it));
            if words.is_empty() && earlier.is_empty() && !is_beside {
                continue;
            }
            if (self.issue(issue).await).is_ok_and(|it| !it.members_only) {
                continue;
            }
            for text in words {
                NAMES_KEPT.clone_into(text);
            }
            for text in earlier {
                OUTLIVED_KEPT.clone_into(text);
            }
            beside.blocked_by.retain(|(it, _)| it != issue);
            beside.related.take_if(|(it, _)| it == issue);
        }
        Ok((group, before, beside))
    }

    fn repaired<'g>(
        &self,
        epic: &'g str,
        group: &'g Group,
        waits: Waits,
    ) -> Result<Repaired<'g>, String>
    where
        'a: 'g,
    {
        let told = |it: &Reference| {
            let finding = self
                .finding(it)
                .ok_or_else(|| format!("{it} isn't there"))?;
            Ok((it.clone(), finding))
        };
        let findings = group.findings.iter().map(told);
        let table = self.run.table()?;
        let before = |it: &Reference| (it.clone(), outlived(self.reviewed.all, it, &table));
        Ok(Repaired {
            epic,
            group,
            findings: findings.collect::<Result<_, String>>()?,
            outlived: group.findings.iter().map(before).collect(),
            waits,
        })
    }

    /// The groups in the order of their filing. The children that this grouping
    /// itself made are none that it waits for.
    async fn ordered<'g>(&self, grouping: &'g Grouping) -> Result<Vec<Ordered<'g>>, String> {
        let table = self.run.table()?;
        let mut children = unmerged(&self.epic, &table, &self.issues_of(&table).await?);
        let own: BTreeSet<&Reference> = (grouping.groups.iter())
            .flat_map(|it| &it.findings)
            .collect();
        children.retain(|it| !it.findings.iter().all(|one| own.contains(one)));
        order(&grouping.groups, &children)
            .ok_or_else(|| "the groups need each other in a circle".to_owned())
    }

    /// Refuse groups whose steps the epic's description has no room for.
    async fn room(&self, grouping: &Grouping) -> Result<(), String> {
        let epic = self.epic.clone();
        let mut table = self.run.table()?;
        let mut names = BTreeMap::new();
        let mut titles = BTreeMap::new();
        for (index, one) in self.ordered(grouping).await?.iter().enumerate() {
            let group = one.group;
            let issue = unfiled(&group.project, index);
            let name = step_name(FoundKind::Bug, &issue, &table)?;
            let new = NewStep {
                name: None,
                blocked_by: steps_of(&one.blocked_by, &names),
                merge_after: steps_of(&one.merge_after, &names),
                note: noted("", &group.findings),
            };
            add_step(
                &mut table,
                new_step(FoundKind::Bug, Some(&issue), &name, &new),
                true,
            )?;
            let title = group.title.clone();
            let private = self.repaired(&epic, group, Waits::default())?.is_private();
            titles.insert(issue, Unfiled { title, private });
            names.insert(group.number, name);
        }
        room::check(self.forge, self.run, &table, &titles).await
    }

    /// File each group that has no step yet. `false` when nobody knows whether an
    /// issue was made.
    ///
    /// # Errors
    /// The first one that was met, once each group that doesn't wait for its own is filed.
    async fn file(&mut self, grouping: &Grouping) -> Result<bool, String> {
        let mut names = BTreeMap::new();
        // What isn't filed yet holds those that wait for it, and no other.
        let mut held: BTreeSet<u32> = BTreeSet::new();
        let (mut broken, mut waits, mut regroups) = (None, false, false);
        let same = |it: &Group| Some(format!("{}#{}", it.project, it.same.as_ref()?.number));
        self.likened = grouping.groups.iter().filter_map(same).collect();
        let ordered = self.ordered(grouping).await?;
        for (at, one) in ordered.iter().enumerate() {
            let group = one.group;
            let mut needed = one.blocked_by.iter().chain(&one.merge_after);
            if needed.any(|it| matches!(it, On::Group(number) if held.contains(number))) {
                held.insert(group.number);
                continue;
            }
            if group.findings.iter().any(|it| self.moved.contains(it)) {
                continue;
            }
            let table = self.run.table()?;
            let has_step = |it: &Group| {
                let held = |step: &Step| {
                    repaired_by(step)
                        .iter()
                        .any(|one| it.findings.contains(one))
                };
                table.steps.iter().any(held)
            };
            // What was begun is finished first, and one that may have been made is found.
            let begun = self.begun(&table)?;
            let is_begun = |it: &Group| {
                let mut of_begun = begun.iter().flat_map(|one| &one.findings);
                of_begun.any(|one| it.findings.contains(one))
            };
            let is_new = |it: &Group| !has_step(it) && !is_begun(it);
            if !grouping.full && is_new(group) && self.is_full()? {
                let rest = ordered[at..].iter().map(|it| it.group);
                let left: Vec<&Group> = rest.filter(|it| is_new(it)).collect();
                let critical = |it: &Group| it.findings.iter().any(|one| self.is_critical(one));
                let pairs = combinable(&left, critical);
                if begun.is_empty() && !pairs.is_empty() {
                    regroups = true;
                    break;
                }
                // The groups stay as they are while an issue of theirs may still come.
                if pairs
                    .iter()
                    .any(|(one, other)| [*one, *other].contains(&group.number))
                {
                    regroups = true;
                    held.insert(group.number);
                    continue;
                }
            }
            let filed = match self.stays_out(group).await {
                Ok(true) => continue,
                Ok(false) => self.file_one(one, &names).await,
                Err(why) => Err(why),
            };
            match filed {
                Ok(Some(name)) => {
                    names.insert(group.number, name);
                    continue;
                }
                Ok(None) => waits = true,
                Err(why) => broken = broken.or(Some(why)),
            }
            held.insert(group.number);
        }
        if let Some(why) = broken {
            return Err(why);
        }
        if regroups && !self.is_pending()? {
            // The driver puts the rest together, now that the epic is full.
            fs::remove_file(self.dir.join(GROUPS)).map_err(|error| error.to_string())?;
            return Ok(true);
        }
        Ok(!waits && !regroups)
    }

    /// Whether the driver names for `group` an issue that a lost review made for the same
    /// defect and that the operator moved out of the epic. The defect is then out of it too,
    /// and the issue says so, as it does for the findings of its own review. What was moved
    /// of this review is known by its defects, and the driver's word adds none to it.
    async fn stays_out(&mut self, group: &Group) -> Result<bool, String> {
        let Some(same) = &group.same else {
            return Ok(false);
        };
        let issue = format!("{}#{}", group.project, same.number);
        let of_repair = |it: &MovedRow| it.issue == issue && is_of_lost_review(it);
        if !self.run.moved()?.iter().any(of_repair) {
            return Ok(false);
        }
        let repaired = self.repaired(&self.epic, group, Waits::default())?;
        let marker = self.as_written(&issue, &repaired.marker()).await?;
        let there = marked_by_run(self.forge, &issue, &marker).await;
        if !there.map_err(|why| why.to_string())? {
            self.may_file()?;
            let (group, outlived, _) = self.told(&repaired, &Beside::default()).await?;
            let told = Repaired {
                group: &group,
                outlived,
                ..repaired.clone()
            };
            let posted = self.forge.post_comment(&issue, &told.comment()?).await;
            posted.map_err(|why| format!("{issue}: {why}"))?;
        }
        let _lock = StateLock::take(self.run, "repairs")?;
        let mut moved = self.run.moved()?;
        if let Some(row) = moved.iter_mut().find(|it| of_repair(it)) {
            let note = row.repairs.take().unwrap_or_default();
            row.repairs = Some(noted(&note, &group.findings));
        }
        self.run.save_moved(&moved)?;
        self.moved.extend(group.findings.iter().cloned());
        Ok(true)
    }

    /// The step of the group in `one`, filed unless it is there. `None` when nobody
    /// knows whether its issue was made.
    async fn file_one(
        &mut self,
        one: &Ordered<'_>,
        names: &BTreeMap<u32, String>,
    ) -> Result<Option<String>, String> {
        let epic = self.epic.clone();
        let group = one.group;
        let table = self.run.table()?;
        let mut new = NewStep {
            name: None,
            blocked_by: steps_of(&one.blocked_by, names),
            merge_after: steps_of(&one.merge_after, names),
            note: noted("", &group.findings),
        };
        let mut repaired = self.repaired(&epic, group, waits(&new, &table))?;
        let held = |step: &&Step| (repaired_by(step).iter()).any(|it| group.findings.contains(it));
        if let Some(step) = table.steps.iter().find(held) {
            let (name, issue) = (step.name.clone(), step.issue.clone());
            self.keep_back(&name, &repaired.kept_back())?;
            let issue = issue.ok_or_else(|| format!("step {name} has no issue"))?;
            if !self.run.found()?.iter().any(|row| row.issue == issue) {
                // The last filing stopped before its row was there.
                let there = There {
                    issue,
                    marker: repaired.marker(),
                };
                let (new, beside) = (NewStep::default(), Beside::default());
                self.found(&repaired, Some(there), &new, &beside).await?;
            }
            return Ok(Some(name));
        }
        if let Some(step) = &group.joins
            && self.join(step, &repaired, &new, true).await?
        {
            return Ok(Some(step.clone()));
        }
        let mut beside = Self::beside(one, names, &table);
        let mut issue = None;
        if let Some(same) = &group.same {
            let reference = format!("{}#{}", group.project, same.number);
            let step = table.sharing(&reference).first().map(|it| it.name.clone());
            match (self.usable(&group.project, &reference).await?, step) {
                (Usable::Yes(_), Some(step)) => {
                    if self.join(&step, &repaired, &new, true).await? {
                        return Ok(Some(step));
                    }
                    beside.related = Some((reference, "it can't take this repair".to_owned()));
                    if !new.blocked_by.contains(&step) {
                        let mut after = new.clone();
                        after.merge_after.push(step);
                        after.merge_after.dedup();
                        // Unless that step waits for what this one needs.
                        if check_new_step(FoundKind::Bug, &after, &table).is_ok() {
                            new = after;
                        }
                        repaired.waits = waits(&new, &table);
                    }
                }
                (Usable::Yes(read), None) => issue = Some(read.reference),
                (Usable::No(why), _) => beside.related = Some((reference, why.to_owned())),
                (Usable::Unread, _) => {}
            }
        }
        let begun = self.begun(&table)?;
        let mut begun = begun.into_iter();
        let begun = begun.find(|it| it.findings.iter().any(|one| group.findings.contains(one)));
        if issue.is_none()
            && let Some(made) = begun.as_ref().and_then(|it| it.issue.as_ref())
            && let Usable::Yes(read) = self.usable(&group.project, made).await?
        {
            issue = Some(read.reference);
        }
        if issue.is_none() {
            issue = self.arrived(&repaired).await?;
        }
        if issue.is_none()
            && let Some(begun) = &begun
            && let Some(left) = still_late(&begun.file)?
        {
            self.lines.push(format!("wait\t{}", left.as_secs()));
            return Ok(None);
        }
        let there = issue.map(|issue| There {
            issue,
            marker: repaired.marker(),
        });
        self.found(&repaired, there, &new, &beside).await.map(Some)
    }

    /// The issue that this run made for `repaired`, if it is listed and may still
    /// be used.
    async fn arrived(&self, repaired: &Repaired<'_>) -> Result<Option<String>, String> {
        let marker = repaired.marker();
        let all = self.made(&repaired.group.project).await?;
        for issue in all {
            if self
                .now(&issue.body)
                .lines()
                .any(|line| same_mark(line, &marker))
                && let Usable::Yes(read) =
                    (self.usable(&repaired.group.project, &issue.reference)).await?
            {
                return Ok(Some(read.reference));
            }
        }
        Ok(None)
    }

    /// The open issues of `project` by the run's account.
    async fn made(&self, project: &str) -> Result<Vec<Issue>, String> {
        let account = self.forge.current_user().await;
        let account = account.map_err(|why| why.to_string())?;
        let mut all = (self.forge.open_issues(project).await).map_err(|why| why.to_string())?;
        all.retain(|it| {
            it.author
                .as_ref()
                .is_some_and(|by| by.login == account.login)
        });
        Ok(all)
    }

    /// What the issue of a group says of others in its own project.
    fn beside(one: &Ordered<'_>, names: &BTreeMap<u32, String>, table: &StateTable) -> Beside {
        let blocked_by = one.group.needs.iter().filter_map(|need| {
            let step = table.get(&step_of(&need.on, names)?)?;
            let issue = step.issue.clone()?;
            let here = project_of(&issue) == Some(one.group.project.as_str());
            here.then(|| (issue, need.what.clone()))
        });
        Beside {
            blocked_by: blocked_by.collect(),
            related: None,
        }
    }

    async fn usable(&self, project: &str, reference: &str) -> Result<Usable, String> {
        // The forge knows no name of a review.
        let epic = self.run.epic();
        if reference == epic || self.run.moved()?.iter().any(|row| row.issue == reference) {
            return Ok(Usable::Unread);
        }
        let read = match self.forge.read_issue(reference).await {
            Ok(read) => read,
            Err(why)
                if matches!(
                    why.kind,
                    FailureKind::Timeout | FailureKind::Other | FailureKind::Conflict
                ) =>
            {
                return Err(format!("{reference}: {why}"));
            }
            Err(_) => return Ok(Usable::Unread),
        };
        if read.reference != reference {
            return Ok(Usable::Unread);
        }
        if !read.open {
            return Ok(Usable::No("it is closed"));
        }
        if outsider(self.forge, project, &read).await? {
            return Ok(Usable::No(
                "an account that can't write to the project filed it",
            ));
        }
        let parent = self.forge.parent_of(reference, &epic).await;
        match parent.map_err(|why| format!("{reference}'s parent: {why}"))? {
            Parent::Other => Ok(Usable::No("it belongs to another epic")),
            Parent::This | Parent::None => Ok(Usable::Yes(Box::new(read))),
        }
    }

    /// File `repaired` through `found`, or use `issue` for it. The step's name.
    async fn found(
        &mut self,
        repaired: &Repaired<'_>,
        there: Option<There>,
        new: &NewStep,
        beside: &Beside,
    ) -> Result<String, String> {
        self.may_file()?;
        let group = repaired.group;
        let (worded, outlived, beside) = self.told(repaired, beside).await?;
        let told = Repaired {
            group: &worded,
            outlived,
            ..repaired.clone()
        };
        let (title, body) = match &there {
            Some(there) => {
                let title = self.issue(&there.issue).await?.title;
                (title.replace(['|', '\t', '\r', '\n'], " "), told.comment()?)
            }
            None => told.issue(&beside)?,
        };
        let number = match &there {
            Some(there) => Some(number_of(&there.issue)?),
            None => None,
        };
        let marker = match &there {
            Some(there) => self.as_written(&there.issue, &there.marker).await?,
            None => repaired.marker(),
        };
        // With their projects: each of those numbers its findings from one.
        let findings: Vec<String> = group.findings.iter().map(ToString::to_string).collect();
        let findings = findings.join("\n");
        let names = Digest::of(&findings);
        let steps = |all: &[String]| (!all.is_empty()).then(|| all.join(","));
        let args = FoundArgs {
            run: self.run.dir.clone(),
            kind: "bug".to_owned(),
            step: "-".to_owned(),
            project: group.project.clone(),
            title,
            against: Some(AGAINST_NONE.to_owned()),
            blocked_by: steps(&new.blocked_by),
            merge_after: steps(&new.merge_after),
            issue: number,
            marker: Some(marker),
            repairs: Some(Repairs {
                note: new.note.clone(),
                pending: (self.dir).join(format!("{PENDING}{}", &names.as_str()[..16])),
                findings,
                private: repaired.is_private(),
                kept: repaired.kept_back(),
            }),
            ..FoundArgs::default()
        };
        let done = file_found(self.forge, self.run, &args, FoundKind::Bug, &body).await?;
        let issue = (done.lines.first())
            .and_then(|line| line.split('\t').nth(1))
            .ok_or("found named no issue")?
            .to_owned();
        self.lines.extend(done.lines);
        let table = self.run.table()?;
        let name = (table.sharing(&issue).first())
            .map(|it| it.name.clone())
            .ok_or_else(|| format!("{issue} has no step"))?;
        for file in repaired.kept_back() {
            let (file, _) = keep_text(self.run, &name, &file)?;
            (self.lines).push(format!("private\t{name}\t{}", file.display()));
        }
        Ok(name)
    }

    /// Write the private `files` for the owner of `step`, those that aren't there.
    fn keep_back(&mut self, step: &str, files: &[(String, String)]) -> Result<(), String> {
        for one in files {
            let (file, is_new) = keep_text(self.run, step, one)?;
            if is_new {
                (self.lines).push(format!("private\t{step}\t{}", file.display()));
            }
        }
        Ok(())
    }

    /// Add `repaired` to `step`, which nobody has begun, and let it wait for
    /// what `new` does. `false` when it can't take them: a repair that has begun, a
    /// blocker that itself waits for it, or, where `limits` count, a critical
    /// finding or a ninth one.
    ///
    /// The issue is written before the step's note, both under the state's lock,
    /// so an owner that begins later finds all of it in the issue.
    async fn join(
        &mut self,
        step: &str,
        repaired: &Repaired<'_>,
        new: &NewStep,
        limits: bool,
    ) -> Result<bool, String> {
        self.may_file()?;
        let lock = StateLock::take(self.run, "repairs")?;
        let mut table = self.run.table()?;
        let Some((issue, state)) =
            (table.get(step)).and_then(|it| Some((it.issue.clone()?, it.state)))
        else {
            return Ok(false);
        };
        let read = self.issue(&issue).await?;
        let mut all = table.get(step).map_or_default(repaired_by);
        let had = all.len();
        for one in &repaired.group.findings {
            if !all.contains(one) {
                all.push(one.clone());
            }
        }
        let marker = repaired.marker();
        // With what larch wrote in a comment, where the issue is another account's.
        let known = whole(self.forge, &issue).await?.body;
        let there = self
            .now(&known)
            .lines()
            .any(|line| same_mark(line, &marker));
        let alone = all.len() > 1 && all.iter().any(|it| self.is_critical(it));
        if !there
            && (state != StepState::Todo || !read.open || limits && (all.len() > MOST || alone))
        {
            return Ok(false);
        }
        if had == all.len() && there {
            return Ok(true);
        }
        let mut taken = NewStep::default();
        let changed = table.get_mut(step)?;
        changed.note = noted(&changed.note, &repaired.group.findings);
        for other in new.blocked_by.iter().filter(|it| *it != step) {
            if waits_too(&mut table, step, other, true)? {
                taken.blocked_by.push(other.clone());
            } else if !there {
                return Ok(false);
            }
        }
        for other in new.merge_after.iter().filter(|it| *it != step) {
            // One that waits for this step already can't land before it.
            if waits_too(&mut table, step, other, false)? {
                taken.merge_after.push(other.clone());
            }
        }
        let (group, outlived, _) = self.told(repaired, &Beside::default()).await?;
        // The issue names the order that the step has, and never the step itself.
        let told = &Repaired {
            waits: waits(&taken, &table),
            group: &group,
            outlived,
            ..repaired.clone()
        };
        let account = self.forge.current_user().await;
        let account = account.map_err(|why| format!("{issue}: {why}"))?.login;
        // `whole` takes larch's lines for its own only in what the run's account wrote.
        let is_own = (read.author.as_ref()).is_some_and(|by| by.login == account);
        let text = if there {
            None
        } else if is_own {
            let Some(text) = told.added_to(&read.body, all.len())? else {
                return Ok(false);
            };
            Some(text)
        } else {
            Some(told.added_comment(all.len())?)
        };
        room::check(self.forge, self.run, &table, &BTreeMap::new()).await?;
        if let Some(text) = text {
            self.may_file()?;
            let written = if is_own {
                self.forge.write_issue_body(&issue, &read.body, &text).await
            } else {
                self.forge.post_comment(&issue, &text).await.map(drop)
            };
            written.map_err(|why| format!("{issue}: {why}"))?;
        }
        self.keep_back(step, &repaired.kept_back())?;
        self.run.save_table(&table)?;
        drop(lock);
        self.lines.push(format!("joined\t{step}\t{issue}"));
        Ok(true)
    }

    /// Note the findings of defects that a step repairs already, and tell its
    /// issue what this round saw of them.
    async fn repeated(&mut self) -> Result<(), String> {
        let epic = self.epic.clone();
        for one in self.left(&self.run.table()?) {
            let Left::Again(reference, finding, step) = one else {
                continue;
            };
            let title = finding.told.as_ref().map_or("", |told| told.title.as_str());
            let why = "The review found the same defect again.";
            let group = alone(title, vec![reference], why);
            let mut repaired = self.repaired(&epic, &group, Waits::default())?;
            // Nothing tells yet that the repair in this very step doesn't hold.
            repaired.outlived.clear();
            if self
                .join(&step, &repaired, &NewStep::default(), false)
                .await?
            {
                continue;
            }
            // The room is there before the forge is told, as in `join`.
            let _lock = StateLock::take(self.run, "repairs")?;
            let mut table = self.run.table()?;
            let changed = table.get_mut(&step)?;
            if changed.state.is_finished() && finding.private && finding.told.is_none() {
                // `keep_private` looks at no finished step.
                (self.lines).push(format!("untold\t{}\t{step}", group.findings[0]));
            }
            changed.note = noted(&changed.note, &group.findings);
            room::check(self.forge, self.run, &table, &BTreeMap::new()).await?;
            // A finished step's issue is told too: it shows each finding that its step
            // notes, or else nobody could tell that none of them is private.
            if let Some(issue) = table.get(&step).and_then(|it| it.issue.as_deref()) {
                let marker = self.as_written(issue, &repaired.marker()).await?;
                let there = marked_by_run(self.forge, issue, &marker).await;
                if !there.map_err(|why| why.to_string())? {
                    self.may_file()?;
                    let posted = self.forge.post_comment(issue, &repaired.comment()?).await;
                    posted.map_err(|why| format!("{issue}: {why}"))?;
                }
            }
            self.keep_back(&step, &repaired.kept_back())?;
            self.run.save_table(&table)?;
            self.lines
                .push(format!("again\t{step}\t{}", group.findings[0]));
        }
        Ok(())
    }

    /// Record what another machine wrote for findings of the review and recorded
    /// nowhere: first what it added to a repair, then the issues that it made, each
    /// waiting for what its text names.
    async fn recover(&mut self) -> Result<bool, String> {
        let epic = self.epic.clone();
        let table = self.run.table()?;
        let mut unheld: BTreeSet<Reference> = BTreeSet::new();
        // The state may lack what an earlier round filed too.
        let places: BTreeSet<&Place> = self.reviewed.all.iter().map(|it| &it.place).collect();
        for place in places {
            for one in self.left_at(place, &table) {
                if let Left::Group(it, _) | Left::Again(it, ..) | Left::Untold(it) = one {
                    unheld.insert(it);
                }
            }
        }
        let known = |it: &Reference| self.finding(it).is_some();
        let mut added = Vec::new();
        for step in table.steps.iter().filter(|it| !it.state.is_finished()) {
            let first = repaired_by(step).into_iter().next();
            let (Some(first), Some(issue)) = (first, &step.issue) else {
                continue;
            };
            let text = whole(self.forge, issue).await?.body;
            for names in markers(&self.now(&text), &epic, &first.project) {
                if names.iter().any(|it| unheld.contains(it)) && names.iter().all(known) {
                    added.push((step.name.clone(), issue.clone(), Waits::read(&text), names));
                }
            }
        }
        let mut orphans = Vec::new();
        let projects: BTreeSet<String> = unheld.iter().map(|it| it.project.clone()).collect();
        for project in projects {
            for issue in self.made(&project).await? {
                let findings = marked(&self.now(&issue.body), &epic, &project);
                if without_findings(&table, &issue.reference)
                    && findings.iter().any(|it| unheld.contains(it))
                    && let Usable::Yes(read) = self.usable(&project, &issue.reference).await?
                {
                    orphans.push((read, findings));
                }
            }
        }
        let begun = self.begun(&table)?;
        self.kept(&table, &begun, &unheld, &mut orphans).await?;
        let of_added = added.iter().map(|(_, _, it, _)| it.clone()).collect();
        self.used(&table, of_added, &mut orphans).await?;
        orphans.sort_by_key(|(it, _)| number_of(&it.reference).unwrap_or_default());
        while !orphans.is_empty() {
            let missing: BTreeSet<String> = (orphans.iter())
                .map(|(it, _)| waited(&epic, &it.reference))
                .collect();
            // One that waits for no other orphan. Only a changed text has none, and
            // then `waiting` refuses the first.
            let free = |(it, _): &(Box<Issue>, Vec<Reference>)| {
                let waits = Waits::read(&it.body);
                let mut all = waits.blocked_by.iter().chain(&waits.merge_after);
                !all.any(|one| missing.contains(one))
            };
            let at = orphans.iter().position(free).unwrap_or_default();
            let (issue, findings) = orphans.remove(at);
            // A copy of one that has its step now gives none.
            if !findings.iter().any(|it| unheld.contains(it)) {
                continue;
            }
            unheld.retain(|it| !findings.contains(it));
            let table = self.run.table()?;
            let new = NewStep {
                note: noted("", &findings),
                ..self.waiting(&issue.reference, &Waits::read(&issue.body), &table)?
            };
            let marker = markers(&self.now(&issue.body), &epic, &findings[0].project);
            let begun = begun
                .iter()
                .find(|it| it.issue.as_ref() == Some(&issue.reference));
            let by = begun.map(|it| &it.findings).or_else(|| marker.first());
            let there = There {
                issue: issue.reference.clone(),
                marker: by.map_or_else(String::new, |it| repair_marker(&epic, it)),
            };
            let told = findings.into_iter().filter(|it| self.finding(it).is_some());
            let group = alone(&issue.title, told.collect(), "Another session filed it.");
            let repaired = self.repaired(&epic, &group, waits(&new, &table))?;
            (self.found(&repaired, Some(there), &new, &Beside::default())).await?;
        }
        for (step, issue, waits, names) in added {
            let new = self.waiting(&issue, &waits, &self.run.table()?)?;
            let group = alone("", names, "Another session added it.");
            let repaired = self.repaired(&epic, &group, waits)?;
            self.join(&step, &repaired, &new, true).await?;
        }
        Ok(true)
    }

    /// Add to `orphans` the issues that `begun` names for `unheld` findings, whoever
    /// wrote them and whether or not the forge lists them.
    async fn kept(
        &self,
        table: &StateTable,
        begun: &[Begun],
        unheld: &BTreeSet<Reference>,
        orphans: &mut Vec<(Box<Issue>, Vec<Reference>)>,
    ) -> Result<(), String> {
        for one in begun {
            let Some(made) = &one.issue else { continue };
            if one.findings.iter().any(|it| unheld.contains(it))
                && without_findings(table, made)
                && !orphans.iter().any(|(it, _)| it.reference == *made)
                && let Some(project) = project_of(made)
                && let Usable::Yes(_) = self.usable(project, made).await?
            {
                let issue = whole(self.forge, made).await?;
                let mut findings = marked(&self.now(&issue.body), &self.epic, project);
                // The stop may have come before its comment.
                findings.extend(one.findings.iter().cloned());
                findings.sort();
                findings.dedup();
                orphans.push((Box::new(issue), findings));
            }
        }
        Ok(())
    }

    /// Add to `orphans` the issues that they or `waits` wait for and that this run
    /// used but didn't write: only a comment there has the marker.
    async fn used(
        &self,
        table: &StateTable,
        waits: Vec<Waits>,
        orphans: &mut Vec<(Box<Issue>, Vec<Reference>)>,
    ) -> Result<(), String> {
        let epic = self.epic.clone();
        let mut named: Vec<String> = Vec::new();
        for one in waits {
            named.extend(one.blocked_by.into_iter().chain(one.merge_after));
        }
        let mut read = 0;
        let mut open: Option<Vec<(String, String)>> = None;
        loop {
            for (issue, _) in &orphans[read..] {
                let one = Waits::read(&issue.body);
                named.extend(one.blocked_by.into_iter().chain(one.merge_after));
            }
            read = orphans.len();
            let steps = table.steps.iter().filter_map(|it| it.issue.as_deref());
            let known: BTreeSet<String> = (steps
                .chain(orphans.iter().map(|(it, _)| it.reference.as_str())))
            .map(|it| waited(&epic, it))
            .collect();
            named.retain(|it| !known.contains(it));
            if named.is_empty() {
                return Ok(());
            }
            if open.is_none() {
                let mut all = Vec::new();
                for project in self.reviewed.audience.projects {
                    let listed = self.forge.open_issues(project).await;
                    for issue in listed.map_err(|why| why.to_string())? {
                        all.push((project.clone(), issue.reference));
                    }
                }
                open = Some(all);
            }
            for (project, reference) in open.iter().flatten() {
                if named.contains(&waited(&epic, reference))
                    && let Usable::Yes(_) = self.usable(project, reference).await?
                {
                    let issue = whole(self.forge, reference).await?;
                    let findings = marked(&self.now(&issue.body), &epic, project);
                    if !findings.is_empty() {
                        orphans.push((Box::new(issue), findings));
                    }
                }
            }
            if orphans.len() == read {
                return Ok(());
            }
        }
    }

    /// The steps of `table` that `waits`, read from `issue`, names. One that was
    /// moved out of the epic is left out. Any other that has no step may only be
    /// missing from the forge's list yet, so `issue` can't have its own.
    fn waiting(&self, issue: &str, waits: &Waits, table: &StateTable) -> Result<NewStep, String> {
        let epic = self.epic.clone();
        let steps = table.steps.iter().filter_map(|it| it.issue.clone());
        let moved = self.run.moved()?.into_iter().map(|it| it.issue);
        let known: BTreeSet<String> = steps.chain(moved).map(|it| waited(&epic, &it)).collect();
        let mut all = waits.blocked_by.iter().chain(&waits.merge_after);
        if let Some(lost) = all.find(|it| !known.contains(*it)) {
            return Err(format!(
                "{issue} waits for a repair that has no step and isn't found, `{lost}` in its line `repair-waits`: do the same again in some minutes. If that repair is gone for good, take it out of the line first"
            ));
        }
        let steps = |digests: &[String]| -> Vec<String> {
            let named = |step: &&Step| {
                let issue = step.issue.as_ref();
                issue.is_some_and(|it| digests.contains(&waited(&epic, it)))
            };
            (table.steps.iter().filter(named))
                .map(|it| it.name.clone())
                .collect()
        };
        Ok(NewStep {
            blocked_by: steps(&waits.blocked_by),
            merge_after: steps(&waits.merge_after),
            ..NewStep::default()
        })
    }
}

/// Findings that the driver didn't group in this round, as one group.
fn alone(title: &str, findings: Vec<Reference>, why: &str) -> Group {
    Group {
        number: 0,
        project: findings
            .first()
            .map_or_else(String::new, |it| it.project.clone()),
        title: title.to_owned(),
        findings,
        why: why.to_owned(),
        lines: 0,
        changes: Vec::new(),
        needs: Vec::new(),
        joins: None,
        same: None,
    }
}

/// The issues of the steps that `new` waits for.
fn waits(new: &NewStep, table: &StateTable) -> Waits {
    let issues = |steps: &[String]| {
        let each = steps.iter().filter_map(|it| table.get(it)?.issue.clone());
        each.collect()
    };
    Waits {
        blocked_by: issues(&new.blocked_by),
        merge_after: issues(&new.merge_after),
    }
}

/// `None` for a group whose child was moved out of the epic.
fn step_of(on: &On, names: &BTreeMap<u32, String>) -> Option<String> {
    match on {
        On::Step(step) => Some(step.clone()),
        On::Group(number) => names.get(number).cloned(),
    }
}

/// [`Ungrouped::request`], of findings that live as long as they like.
fn requested(asked: &Ungrouped<'_>) -> Result<Option<Request>, String> {
    asked.request()
}

/// The steps that `all` stand for, each once.
fn steps_of(all: &[On], names: &BTreeMap<u32, String>) -> Vec<String> {
    let mut steps = Vec::new();
    for step in all.iter().filter_map(|on| step_of(on, names)) {
        if !steps.contains(&step) {
            steps.push(step);
        }
    }
    steps
}

fn number_of(issue: &str) -> Result<u64, String> {
    let number = issue.rsplit_once('#').and_then(|(_, it)| it.parse().ok());
    number.ok_or_else(|| format!("{issue} is no issue"))
}

/// How long the creation that `pending` tells of may still be missing from the
/// forge's list.
pub(super) fn still_late(pending: &std::path::Path) -> Result<Option<Duration>, String> {
    let made = fs::metadata(pending).and_then(|it| it.modified());
    let made = made.map_err(|error| format!("{}: {error}", pending.display()))?;
    // A clock that was set back tells nothing: wait.
    let left = made
        .elapsed()
        .map_or(Some(LATE), |age| LATE.checked_sub(age));
    Ok(left.filter(|it| !it.is_zero()))
}
