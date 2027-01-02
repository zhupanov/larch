//! The driver of an epic's final review (#9563), between the session's requests
//! and the review's engine: what it is asked, `grand-turn`, by which it answers,
//! and `grand-review`, the job that takes a round as far as it goes.
//!
//! A work that needs a judgment keeps a [`Standing`] beside the driver's
//! requests, in a folder that all sessions of the loop share. The session
//! command asks the driver for what is open there. The driver writes answers
//! alone: every batch, count and hand-back is computed.

use super::{
    GrandReviewArgs, GrandTurnArgs, Outcome, Run, Verb,
    account::EpicAccount,
    admission::Places,
    binding::{Pace, job_pace, with_forge},
    bindings,
    clone::Git,
    declined, epic_check, epic_resolution, epic_snapshot, grand_findings, one_owner,
    outage::Waiting,
    programs::handed_on,
    progress, read_file, read_optional_file, relocating,
    repair_children::{self, Next, Reviewed},
    review_cli::{
        call_environment,
        launching::{Launching, stoppable},
    },
    review_first::child_panel::called_as,
    reviewers::setups_bound,
    session_requests::{names_in, requests_of},
    watching::price_now,
    write_atomic,
};
use crate::{
    review_engine_commands::{
        discovering::discover,
        driving::Ledger,
        grand::{Calls, Held, Question, Review, Stand},
        keeping::{Keeper, REVIEWS, every_conversation},
        outages::{calls_in, given_up, question, told},
        settling::Begin,
    },
    run_and_debug_commands::review::held_in_turn,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    HeldFile,
    implement_epic::{
        cost::prices::PriceTable,
        deciding,
        epic_snapshot::renamed,
        grand_driver::{
            Asked, Assignment, Handback, Kept, Standing, answered_line, asked_in, cycle_of, due,
            key,
        },
        grand_review::Findings,
        phases::{Phase, Position},
        records::parse_costs,
        requests::{Back, Channel, Due, Request},
        settings::{Settings, cli_limits, probe_limits, search_limits},
        timeline, utc_now,
    },
    read_optional_text,
    review_engine::{
        call::{CallId, tally},
        conversation::Launched,
        costs::untaken,
        evidence::{parse_unit, unit_name},
        localizing::Audience,
        panel::Panel,
        subject::{Digest, LIMIT, Place, SEARCHES, Unit},
    },
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

/// The file that answers a request: a line for each question that was answered.
pub(super) const ANSWERS: &str = "driver-answers.tsv";
/// What the turn showed last: the name of its request, and a line for each question.
const TOLD: &str = "told.tsv";
const STAND: &str = "stand-";
const JSON: &str = ".json";
/// The first word of the work that files the repairs of a round or check.
const FILING: &str = "file-";
/// The question which findings one child repairs.
pub(super) const REPAIRS: &str = "repairs";
/// The launches that count as failed, whose end nobody knows.
const LOST: &str = "lost.json";
const HANDBACK: &str = "handback-";
/// How long the job asks again whether the forge made an issue, and how often.
pub(super) const PENDING_SECONDS: i64 = 15 * 60;
pub(super) const EVERY_SECONDS: u64 = 60;
/// How often one that files repairs beside a round looks for the driver's answer.
const LOOK_SECONDS: u64 = 5;

pub(super) fn unread(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

/// Where the driver of `cycle` works. All sessions of the loop share it.
pub(super) fn dir(run: &Run, cycle: u8) -> PathBuf {
    epic_snapshot::cycle_dir(run, cycle).join("driver")
}

/// The folder of each cycle that has had a driver, by its key, in order.
pub(super) fn dirs(run: &Run) -> Vec<(String, PathBuf)> {
    let all = (1..=LIMIT).map(|cycle| (key(cycle), dir(run, cycle)));
    all.filter(|(_, dir)| dir.is_dir()).collect()
}

/// Where the epic is while its review needs a driver, `None` at other times. In the
/// closing it does while late work is checked, and what that found is settled.
///
/// # Errors
/// As [`progress::of_run`].
pub(super) fn position(run: &Run) -> Result<Option<Position>, String> {
    use Phase::{Children, Closing};
    let at = progress::of_run(run)?.map(|progress| progress.position);
    Ok(match at {
        Some(at) if at.phase == Children => None,
        Some(at)
            if at.phase == Closing
                && !epic_check::is_checking(run, at.cycle)?
                && !epic_resolution::is_open(run, at.cycle)? =>
        {
            None
        }
        at => at,
    })
}

/// The work that searches and settles `round`.
pub(super) fn round_work(round: u8) -> String {
    format!("round-{round}")
}

/// The work that files the repairs of the round or check at `place`, apart from the
/// round itself.
pub(super) fn filing(place: &Place) -> String {
    format!("{FILING}{}-{}", unit_name(&place.unit), place.round)
}

/// The place of the work `of` that files repairs, in the epic of `run`.
fn filed_at(run: &Run, cycle: u8, of: &str) -> Option<Place> {
    let (unit, round) = if let Some(round) = of.strip_prefix("round-") {
        (Unit::Epic { cycle }, round)
    } else {
        let (unit, round) = of.strip_prefix(FILING)?.rsplit_once('-')?;
        (parse_unit(unit)?, round)
    };
    Some(Place {
        subject: run.epic(),
        unit,
        round: round.parse().ok()?,
    })
}

pub(super) fn stand_file(of: &str) -> String {
    format!("{STAND}{of}{JSON}")
}

/// Where the work `of` stands for `run`. What holds for another run alone is as
/// if nobody had asked or finished: the work goes on from its records.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn standing(run: &Run, dir: &Path, of: &str) -> Result<Option<Standing>, String> {
    let path = dir.join(stand_file(of));
    let text = read_optional_text(&path)?;
    let kept = text.map(|text| Standing::parse(&text).map_err(|why| unread(&path, &why)));
    let mut kept = kept.transpose()?;
    if let Some(stand) = &mut kept
        && (stand.run.as_ref()).is_some_and(|of| *of != name_of(run))
    {
        stand.questions.clear();
        stand.done = false;
    }
    Ok(kept)
}

/// The name of the run's directory.
pub(super) fn name_of(run: &Run) -> String {
    let name = run.dir.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Keep where the work `of` stands: the session command asks the driver what is
/// open in it. The lines for the session stay from one to the next. A question holds for
/// this run alone: another one has the code that it is about checked out first, and the
/// work asks it again from its records.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn keep(run: &Run, dir: &Path, of: &str, mut now: Standing) -> Result<(), String> {
    let mut lines = standing(run, dir, of)?.map_or_else(Vec::new, |before| before.lines);
    for line in std::mem::take(&mut now.lines) {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    now.lines = lines;
    if !now.questions.is_empty() {
        now = now.within(&name_of(run));
    }
    write_atomic(&dir.join(stand_file(of)), &now.render()?)
}

/// The question `name` whose text is `file`. A file of the epic's review is named
/// from its folder, which may move.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn asked(run: &Run, name: &str, file: &Path) -> Result<Asked, String> {
    let shown = file.strip_prefix(epic_snapshot::folder(run));
    Ok(Asked {
        name: name.to_owned(),
        file: shown.unwrap_or(file).display().to_string(),
        text: Digest::of(&read_file(file)?),
    })
}

pub(super) fn questions(run: &Run, all: &[Question]) -> Result<Vec<Asked>, String> {
    (all.iter())
        .map(|one| asked(run, &one.name, &one.file))
        .collect()
}

pub(super) fn answered(dir: &Path) -> Result<BTreeSet<String>, String> {
    let text = read_optional_file(&dir.join(ANSWERS))?;
    Ok(text.lines().map(str::to_owned).collect())
}

/// The works that `dir` says of where they stand, in their order.
///
/// # Errors
/// It can't be read.
pub(super) fn works(dir: &Path) -> Result<Vec<String>, String> {
    let names = names_in(dir)?;
    let of = |name: &String| Some(name.strip_prefix(STAND)?.strip_suffix(JSON)?.to_owned());
    let mut works: Vec<String> = names.iter().filter_map(of).collect();
    works.sort();
    Ok(works)
}

/// Whether `of`, in the driver's folder `dir`, is the search of a cycle that searches
/// nothing. An earlier larch may have asked for its map and never begun it.
fn is_dropped(run: &Run, dir: &Path, of: &str) -> bool {
    let mut later = SEARCHES + 1..=LIMIT;
    of.starts_with("round-")
        && later.any(|it| self::dir(run, it) == dir && epic_snapshot::searched(run, it) != it)
}

/// What the driver owes to the works in `dir`, in their order.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn open(run: &Run, dir: &Path) -> Result<Vec<Due>, String> {
    let mut works = works(dir)?;
    works.retain(|of| !is_dropped(run, dir, of));
    let done = answered(dir)?;
    let mut all = Vec::new();
    for of in works {
        let questions = standing(run, dir, &of)?.map_or_else(Vec::new, |it| it.questions);
        let open = questions.iter();
        let open = open.filter(|it| !done.contains(&answered_line(&of, it)));
        all.extend(open.map(|it| due(&of, it)));
    }
    Ok(all)
}

/// What became of `request`: it is answered once nothing is open of what it asked,
/// and of what the driver was shown in its turn.
///
/// # Errors
/// As [`open`].
pub(super) fn back(run: &Run, dir: &Path, request: &Request) -> Result<Back, String> {
    let open = open(run, dir)?;
    let told = read_optional_file(&dir.join(TOLD))?;
    let shown: Vec<&str> = match told.split_once('\n') {
        Some((name, lines)) if name == request.name() => lines.lines().collect(),
        _ => Vec::new(),
    };
    let owed = |due: &Due| {
        let line = asked_in(due).map(|(of, asked)| answered_line(of, &asked));
        request.due.contains(due) || line.is_some_and(|line| shown.contains(&line.as_str()))
    };
    Ok(if open.iter().any(owed) {
        Back::Nothing
    } else {
        Back::Read
    })
}

/// A line in the driver's own part of the session's log.
///
/// # Errors
/// Names the file that could not be written.
pub(super) fn log(run: &Run, cycle: u8, text: &str) -> Result<(), String> {
    run.log(&key(cycle), &timeline::line(&utc_now(), "note", text))
}

/// Let `act` have the review of `round` in `cycle`.
///
/// # Errors
/// A cycle without a whole snapshot, and what `act` refuses.
fn with_review<T>(
    run: &Run,
    (cycle, round): (u8, u8),
    act: impl FnOnce(&Review<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let (snapshot, id) = epic_snapshot::of_cycle(run, cycle)?.ok_or_else(|| no_snapshot(cycle))?;
    let folder = epic_snapshot::folder(run);
    // Its records have the names of the day when it was frozen.
    let root = folder.join(REVIEWS);
    act(&Review {
        folder: &folder,
        trees: &epic_snapshot::trees(run, &epic_snapshot::cycle_dir(run, cycle)),
        snapshot: &snapshot,
        id: &id,
        round,
        keeper: &Keeper {
            root: &root,
            subject: &snapshot.place.subject,
            unit: &Unit::Epic { cycle },
        },
        panel: &Panel::shipped()?,
        moves: &relocating::moves(run)?,
    })
}

fn no_snapshot(cycle: u8) -> String {
    format!("cycle {cycle} has no complete snapshot: run `epic-snapshot --cycle {cycle}` first")
}

// ---- the driver's turn -------------------------------------------------

/// `grand-turn`: the driver's side of its requests.
///
/// # Errors
/// Refuses an epic without a review under way and, in words for the driver, an
/// answer that can't be taken.
pub fn turn(args: &GrandTurnArgs) -> Verb {
    turn_at(args, &Pace::real(), &Run::settings()?)
}

pub(super) fn turn_at(args: &GrandTurnArgs, pace: &Pace, settings: &Settings) -> Verb {
    let run = Run::open(&args.run)?;
    let own = cycle_of(&args.step).ok_or_else(|| format!("`{}` is no cycle", args.step))?;
    let dir = dir(&run, own);
    if position(&run)?.is_none_or(|at| at.cycle != own) {
        one_owner::acts(&dir)?;
        let why = format!("cycle {own} of the review is over");
        return if args.answer.is_some() {
            Err(why)
        } else {
            Ok(Outcome::ok(vec![format!("end: {why}. End your turn")]))
        };
    }
    let newest = requests_of(&dir)?.last().map_or(0, |last| last.attempt);
    if newest != 0 && newest != args.attempt {
        return Err(format!(
            "driver {} doesn't have the cycle any more",
            args.attempt
        ));
    }
    let is_given = |last: &&Request| last.is_open() && last.given.is_some();
    if let (Some(name), Some(file)) = (&args.answer, &args.file) {
        if !requests_of(&dir)?
            .last()
            .is_some_and(|last| is_given(&last))
        {
            return Err("nothing is asked of you now: run it without --answer".to_owned());
        }
        take(&run, own, name, &read_file(file)?)?;
    }
    let began = pace.now();
    loop {
        let requests = requests_of(&dir)?;
        let given = requests.last().filter(is_given);
        let open = open(&run, &dir)?;
        if let Some(request) = given.filter(|_| !open.is_empty()) {
            one_owner::acts(&dir)?;
            if let Some(why) = one_owner::session_over(&run, &requests)? {
                return Ok(Outcome::ok(vec![format!("end: {why}. End your turn")]));
            }
            let mut lines = vec![format!("request {}", request.name())];
            lines.extend(declined::notes(&run)?);
            let shown = open.iter().filter_map(asked_in);
            let shown = shown.map(|(of, asked)| answered_line(of, &asked) + "\n");
            let told = format!("{}\n{}", request.name(), shown.collect::<String>());
            write_atomic(&dir.join(TOLD), &told)?;
            for (of, asked) in open.iter().filter_map(asked_in) {
                let file = epic_snapshot::folder(&run).join(&asked.file);
                lines.push(format!("ask {of}/{} {}", asked.name, file.display()));
                if let Some(unit @ (Unit::Repairs { .. } | Unit::Closing { .. })) = parse_unit(of) {
                    let code = epic_check::code(&run, &unit);
                    lines.push(format!("code {of}/{} {}", asked.name, code.display()));
                }
            }
            return Ok(Outcome::ok(lines));
        }
        let over = || one_owner::session_over(&run, &requests);
        let of = (&run, dir.as_path(), key(own));
        if let Some(said) = one_owner::idle(of, &requests, over, (began, pace, settings))? {
            return Ok(said);
        }
    }
}

/// Take the driver's answer to the question `name`, `<work>/<question>`.
///
/// # Errors
/// Its fault, in words for the driver. It is still asked then.
pub(super) fn take(run: &Run, cycle: u8, name: &str, answer: &str) -> Result<(), String> {
    let dir = dir(run, cycle);
    let open = open(run, &dir)?;
    let mut open = open.iter().filter_map(asked_in);
    let (of, asked) = open
        .find(|(of, asked)| format!("{of}/{}", asked.name) == name)
        .ok_or_else(|| format!("`{name}` is not asked, or is answered already"))?;
    // A stop may have come between its new text and this record.
    let read = epic_snapshot::folder(run).join(&asked.file);
    let read = self::asked(run, &asked.name, &read)?;
    if asked.name == REPAIRS
        && let Some(place) = filed_at(run, cycle, of)
    {
        // The job files them: this is the driver's own call.
        let refused = on_findings(run, &place, async |forge, reviewed, _| {
            let taken = repair_children::answered(forge, run, reviewed, answer).await;
            let Err(why) = taken else { return Ok(None) };
            let file = repair_children::asked_anew(forge, run, reviewed).await?;
            Ok(Some((why, file)))
        })?;
        if let Some((why, file)) = refused {
            return Err(ask_anew(run, &dir, (of, &asked), file.as_deref())?.unwrap_or(why));
        }
    } else if let Some(round) = of.strip_prefix("round-").and_then(|it| it.parse().ok()) {
        with_review(run, (cycle, round), |review| {
            review.answer(&asked.name, answer)
        })?;
    } else if let Some(unit @ (Unit::Repairs { .. } | Unit::Closing { .. })) = parse_unit(of) {
        epic_check::judged(run, &unit, &asked.name, answer)?;
    } else {
        // Another work reads its answer there.
        write_atomic(&dir.join(answer_file(of, &asked.name)), answer)?;
    }
    let mut done = answered(&dir)?;
    done.extend([&asked, &read].map(|it| answered_line(of, it)));
    let text = done.into_iter().collect::<Vec<_>>().join("\n");
    write_atomic(&dir.join(ANSWERS), &(text + "\n"))?;
    log(run, cycle, &format!("answered {name}"))
}

/// Ask the driver which findings one child repairs by `file` in place of `before`, if
/// what the question rests on has changed since: what to tell it.
fn ask_anew(
    run: &Run,
    dir: &Path,
    (of, before): (&str, &Asked),
    file: Option<&Path>,
) -> Result<Option<String>, String> {
    let now = file.map(|file| asked(run, REPAIRS, file)).transpose()?;
    if now.as_ref() == Some(before) {
        return Ok(None);
    }
    let mut stand = standing(run, dir, of)?.unwrap_or_default();
    stand.questions = now.iter().cloned().collect();
    keep(run, dir, of, stand)?;
    // It is part of the same request.
    let mut told = read_optional_file(&dir.join(TOLD))?;
    told.extend(now.iter().map(|it| answered_line(of, it) + "\n"));
    write_atomic(&dir.join(TOLD), &told)?;
    Ok(Some(file.map_or_else(
        || "nothing is left to group: run it without --answer".to_owned(),
        |file| {
            let file = file.display();
            format!(
                "the question has changed since you read it. Read {file} again, and answer that"
            )
        },
    )))
}

/// The file with the answer to the question `name` of the work `of`, for a work
/// that is no round.
pub(super) fn answer_file(of: &str, name: &str) -> String {
    format!("answer-{of}-{name}.md")
}

/// Let `act` have the forge and the findings of the settled round or check at
/// `place`, those of all and its own, by the names that the projects have now.
fn on_findings<T>(
    run: &Run,
    place: &Place,
    act: impl AsyncFnOnce(
        &dyn larch_core::implement_epic::forge::RunForge,
        &Reviewed<'_>,
        &[Findings],
    ) -> Result<T, String>,
) -> Result<T, String> {
    let all = epic_snapshot::with_records(run, |records| Ok(records.read()?.findings))?;
    let moves = relocating::moves(run)?;
    let (mut projects, mut snapshots) = (BTreeSet::new(), Vec::new());
    for cycle in 1..=LIMIT {
        if let Some((snapshot, _)) = epic_snapshot::of_cycle(run, cycle)? {
            let revisions = renamed(&snapshot.revisions, &moves)?;
            projects.extend(revisions.into_iter().map(|it| it.project));
            snapshots.push(renamed(&snapshot, &moves)?);
        }
    }
    let searched = epic_snapshot::searched_prs(&snapshots);
    let projects: Vec<String> = projects.into_iter().collect();
    let closed: BTreeSet<String> = snapshots.iter().flat_map(|it| it.closed.clone()).collect();
    let closed: Vec<String> = closed.into_iter().collect();
    let own = all.iter().filter(|it| it.place == *place);
    let own: Vec<Findings> = own.cloned().collect();
    with_forge(&run.epic(), async |forge, _| {
        let reviewed = Reviewed {
            place,
            all: &all,
            audience: Audience {
                projects: &projects,
                closed: &closed,
            },
            searched: &searched,
        };
        act(forge, &reviewed, &own).await
    })
}

// ---- the job -----------------------------------------------------------

/// Takes a review on with real calls or a test's: what lets a batch begin, and the
/// launches that count as failed.
pub(super) type Goes<'a> =
    &'a dyn Fn(&Review<'_>, &Begin<'_>, &[Launched]) -> Result<Stand, String>;

/// `grand-review`: the present round, as far as it goes.
///
/// # Errors
/// Refuses an epic whose review isn't searching, and a launch that no round
/// named. What holds the round is kept for the session.
pub fn review(args: &GrandReviewArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let goes = |review: &Review<'_>, begin: &Begin<'_>, lost: &[Launched]| {
        called(&run, review, (begin, lost))
    };
    review_at(args, &goes, &job_pace(), &Run::settings()?)
}

pub(super) fn review_at(
    args: &GrandReviewArgs,
    goes: Goes<'_>,
    pace: &Pace,
    settings: &Settings,
) -> Verb {
    let run = Run::open(&args.run)?;
    let at = position(&run)?.filter(|at| at.phase == Phase::GrandReview);
    let at = at.ok_or("the epic is in no round of its review")?;
    let of = round_work(at.round);
    let (dir, _held) = in_turn(&run, at.cycle)?;
    if !args.lost.is_empty() {
        return count_lost(&run, &dir, &of, &args.lost);
    }
    let now = through_outages(&run, (at.cycle, &dir), &of, pace, |before| {
        let now = beside_filing(&run, (at.cycle, &dir), pace, || {
            with_review(&run, (at.cycle, at.round), |review| {
                let begin = begins(&run, settings, pace, at.cycle);
                let stand = goes(review, &begin, &lost(&dir)?)?;
                stood(&run, review, &stand, pace)
            })
        });
        Ok(answered_again(&of, before, now))
    });
    stands(&run, (at.cycle, &dir), &of, now)
}

/// The folder of `cycle`, for one job at a time, whichever session asks.
pub(super) fn in_turn(run: &Run, cycle: u8) -> Result<(PathBuf, HeldFile), String> {
    let dir = dir(run, cycle);
    fs::create_dir_all(&dir).map_err(|error| unread(&dir, &error))?;
    let held = held_in_turn(&dir)?;
    Ok((dir, held))
}

/// Take the work `of` on by `goes`, told what was answered before, and wait in between
/// while only reviewers that are out hold it. An answer of the driver ends a wait. At
/// the end of the session or of the job's time, the next job goes on.
pub(super) fn through_outages(
    run: &Run,
    (cycle, dir): (u8, &Path),
    of: &str,
    pace: &Pace,
    mut goes: impl FnMut(&BTreeSet<String>) -> Result<Standing, String>,
) -> Standing {
    let before = RefCell::new(BTreeSet::new());
    let reviews = epic_snapshot::folder(run).join(REVIEWS);
    let what = &format!("{of} of cycle {cycle} of the epic's final review");
    let waiting = Waiting {
        run,
        key: &key(cycle),
        what,
        pace,
        conversations: &|| every_conversation(&reviews),
        holds: &|_| true,
        stirs: &|| Ok(answered(dir)? != *before.borrow()),
    };
    let ended = waiting.through(
        |now: &Standing| now.outage,
        || {
            let seen = answered(dir)?;
            before.replace(seen.clone());
            goes(&seen)
        },
    );
    let left = ended.and_then(|(mut now, waits)| {
        if waits {
            now.held = None;
            // What the driver was asked beside the wait is still open.
            let kept = standing(run, dir, of)?;
            now.questions = kept.map_or_else(Vec::new, |it| it.questions);
        } else if now.outage {
            let conversations = every_conversation(&reviews)?;
            let calls = calls_in(&conversations)?;
            let all = given_up(conversations, &name_of(run), &|_| true)?;
            if all.iter().any(|one| one.declined) {
                // Without a question nothing asks again: the session is told.
                now.held = Some(question(what, (&reviews, calls), &all));
            } else if !all.is_empty() {
                // A reason can have a reviewer's words, and the epic shows what holds the work.
                now.held = Some("each answer to some work was refused".to_owned());
                now.ask = Some(question(what, (&reviews, calls), &all));
            }
        }
        Ok(now)
    });
    left.unwrap_or_else(|why| Standing::held(&why, Vec::new()))
}

/// The run's file of when all answers to some work were refused for good, a line for each
/// question that told it.
const REFUSED: &str = "refused-again";

/// Whether work that was given up, since each answer to it was refused, still pauses at
/// `now` before it is asked for again (#10679). The question `ask` tells these refusals
/// from earlier ones, and each pause is longer. Nothing of it counts as done.
///
/// # Errors
/// A record that can't be read or written.
pub(super) fn pauses(run: &Run, ask: &str, now: i64) -> Result<bool, String> {
    let ask = larch_core::implement_epic::table::one_line(ask);
    let mut kept = run.read_kept(REFUSED)?;
    let lines = kept.lines().filter_map(|line| line.split_once('\t'));
    let found = lines.enumerate().find(|(_, (_, own))| *own == ask);
    let Some((before, since)) = found.map(|(before, (since, _))| (before, since.parse())) else {
        let _ = writeln!(kept, "{now}\t{ask}");
        run.write(REFUSED, &kept)?;
        return Ok(true);
    };
    if now < since.unwrap_or(0) + deciding::pause(before) {
        return Ok(true);
    }
    let reviews = epic_snapshot::folder(run).join(REVIEWS);
    told(&given_up(
        every_conversation(&reviews)?,
        &name_of(run),
        &|_| true,
    )?)?;
    Ok(false)
}

/// Take the question away from the standing `stand` of the work `of`, whose next job begins:
/// that one's end must not be told by it.
///
/// # Errors
/// A record that can't be read or written.
pub(super) fn begins_anew(
    run: &Run,
    dir: &Path,
    of: &str,
    mut stand: Standing,
) -> Result<(), String> {
    if stand.ask.take().is_none() {
        return Ok(());
    }
    stand.held = None;
    keep(run, dir, of, stand)
}

/// Keep where the work `of` stands `now` with what was decided, and tell it.
pub(super) fn stands(run: &Run, (cycle, dir): (u8, &Path), of: &str, now: Standing) -> Verb {
    let lines = shown(&now);
    let code = u8::from(now.held.is_some());
    keep(run, dir, of, now)?;
    epic_check::log_decided(run, cycle)?;
    Ok(Outcome::with_code(lines, code))
}

/// What lets a batch of calls of `cycle` begin: it prices what has ended, looks
/// whether the session stops, and logs how many there are and which. The searches of a
/// round are one batch, so it says how many the round makes before the first of them.
pub(super) fn begins<'a>(
    run: &'a Run,
    settings: &'a Settings,
    pace: &'a Pace,
    cycle: u8,
) -> impl Fn(&[CallId]) -> Result<Option<String>, String> + Sync + 'a {
    let turn = Mutex::new(());
    move |calls| {
        let _one = turn.lock().unwrap_or_else(PoisonError::into_inner);
        price_now(run, settings, pace)?;
        if let Some(why) = stops(run) {
            return Ok(Some(why));
        }
        let names: Vec<String> = calls.iter().map(ToString::to_string).collect();
        let begun = format!("begin {}: {}", tally(calls), names.join(", "));
        log(run, cycle, &begun)?;
        Ok(None)
    }
}

/// Where the work `of` stands: `now`, unless it asks again what was answered
/// `before`.
pub(super) fn answered_again(of: &str, before: &BTreeSet<String>, now: Standing) -> Standing {
    let again = |it: &&Asked| before.contains(&answered_line(of, it));
    let Some(asked) = now.questions.iter().find(again) else {
        return now;
    };
    let why = format!("`{}` was answered, and is asked again", asked.name);
    Standing::held(&why, Vec::new())
}

/// Take a round on by `goes`, and meanwhile file the repairs for what the check of
/// the last cycle found: neither waits for the other. What isn't filed when the
/// round's part is over goes on in the next job.
fn beside_filing(
    run: &Run,
    (cycle, dir): (u8, &Path),
    pace: &Pace,
    goes: impl FnOnce() -> Result<Standing, String>,
) -> Standing {
    let over = AtomicBool::new(false);
    let mut why = Vec::new();
    let places = epic_check::unfiled(run, cycle).unwrap_or_else(|error| {
        why.push(error);
        Vec::new()
    });
    let mut now = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for place in &places {
            let over = &over;
            let file = move || {
                let of = filing(place);
                let now = filed(run, place, (dir, &of), pace, Some(over))?;
                keep(run, dir, &of, now)
            };
            threads.push(scope.spawn(handed_on(file)));
        }
        let now = goes();
        over.store(true, Ordering::SeqCst);
        for thread in threads {
            let ended = thread.join();
            let ended = ended.unwrap_or_else(|_| Err("the filing panicked".to_owned()));
            why.extend(ended.err());
        }
        now.unwrap_or_else(|why| Standing::held(&why, Vec::new()))
    });
    let told = why.into_iter();
    let told = told.map(|why| format!("the repairs of the last check are not filed yet: {why}"));
    now.lines.extend(told);
    now
}

fn shown(now: &Standing) -> Vec<String> {
    let mut lines: Vec<String> = (now.questions.iter())
        .map(|it| format!("asked {}", it.name))
        .collect();
    lines.extend(now.held.iter().map(|why| format!("held {why}")));
    lines.extend(now.uncertain.iter().map(|it| format!("uncertain {it}")));
    lines.extend(now.lines.iter().cloned());
    if now.done {
        lines.push("done".to_owned());
    }
    lines
}

/// Why no call may begin any more, and no repair be filed.
pub(super) fn stops(run: &Run) -> Option<String> {
    if run.exists("tripped") {
        Some("the tripwire has stopped the session".to_owned())
    } else {
        (run.drains()).then(|| "the session winds down".to_owned())
    }
}

/// What the round's `stand` leaves to others.
fn stood(run: &Run, review: &Review<'_>, stand: &Stand, pace: &Pace) -> Result<Standing, String> {
    if !matches!(stand, Stand::Done(_)) {
        return waiting(run, stand);
    }
    let of = round_work(review.round);
    let at = Place {
        subject: run.epic(),
        unit: Unit::Epic {
            cycle: review.snapshot.cycle(),
        },
        round: review.round,
    };
    let dir = dir(run, review.snapshot.cycle());
    filed(run, &at, (&dir, &of), pace, None)
}

/// What a round or check that isn't settled leaves to others.
pub(super) fn waiting(run: &Run, stand: &Stand) -> Result<Standing, String> {
    match stand {
        Stand::Asked(all) => Ok(Standing::asking(questions(run, all)?)),
        Stand::Held(held) => {
            let uncertain = match held {
                Held::Uncertain(open) => open.clone(),
                _ => Vec::new(),
            };
            let mut now = Standing::held(&why(held), uncertain);
            now.outage = held.is_outage();
            Ok(now)
        }
        Stand::Done(_) => Ok(Standing::over()),
    }
}

pub(super) fn why(held: &Held) -> String {
    match held {
        Held::Incomplete(gaps) => {
            let mut text = format!("{} obligation(s) were examined by nobody", gaps.len());
            for gap in gaps.iter().take(5) {
                let of = &gap.assignment;
                let _ = write!(text, "; {of} of {}: {}", gap.reviewer, gap.why);
            }
            text
        }
        Held::NoReviewer(missed) => {
            let mut text = "no independent reviewer answered".to_owned();
            for one in missed {
                let _ = write!(text, "; {}: {}", one.call.reviewer, one.why);
            }
            text
        }
        Held::SignedOut(party) => format!("{party} isn't signed in: the operator signs in"),
        Held::Stopped => "the job was stopped".to_owned(),
        Held::NotLaunched(why) | Held::Refused(why) => why.clone(),
        Held::Uncertain(open) => {
            format!("nobody knows whether {} launch(es) ran", open.len())
        }
    }
}

/// Post the findings of the settled round or check at `place`, unless they are
/// there.
///
/// # Errors
/// As [`grand_findings::publish`].
pub(super) fn post(run: &Run, place: &Place) -> Result<(), String> {
    on_findings(run, place, async |forge, _, own| {
        posted(forge, run, place, own).await
    })
}

async fn posted(
    forge: &dyn larch_core::implement_epic::forge::RunForge,
    run: &Run,
    place: &Place,
    own: &[Findings],
) -> Result<(), String> {
    let keeper = Keeper {
        root: &epic_snapshot::folder(run).join(REVIEWS),
        subject: &place.subject,
        unit: &place.unit,
    };
    for one in own {
        if let Some(why) = stops(run) {
            return Err(why);
        }
        grand_findings::publish(forge, run, &keeper, one).await?;
    }
    Ok(())
}

/// Post the findings of the settled round or check `at`, and see that each
/// gets a child. Its questions are those of the work `of` in the folder `dir`.
///
/// `beside` is for one that runs next to a round: it waits for the driver's answer
/// until that says that the round's part is over.
///
/// # Errors
/// What the forge refuses. The same again goes on from there.
pub(super) fn filed(
    run: &Run,
    at: &Place,
    (dir, of): (&Path, &str),
    pace: &Pace,
    beside: Option<&AtomicBool>,
) -> Result<Standing, String> {
    on_findings(run, at, async |forge, reviewed, own| {
        posted(forge, run, at, own).await?;
        let all = epic_snapshot::folder(run).join(REPAIRS);
        fs::create_dir_all(&all).map_err(|error| unread(&all, &error))?;
        let (began, mut told) = (pace.now(), Vec::new());
        loop {
            let (next, lines) = {
                // Two places at once would not see each other's children.
                let _one = held_in_turn(&all)?;
                repair_children::next(forge, run, reviewed).await?
            };
            told.extend(lines);
            let now = match next {
                Next::Group(file) => {
                    let one = asked(run, REPAIRS, &file)?;
                    let line = answered_line(of, &one);
                    let known = || Ok::<_, String>(answered(dir)?.contains(&line));
                    if let Some(over) = beside
                        && !known()?
                    {
                        keep(run, dir, of, Standing::asking(vec![one.clone()]))?;
                        // It can be asked anew instead, by another file.
                        let waits = || {
                            let stand = standing(run, dir, of)?;
                            let is_asked = stand.is_some_and(|it| it.questions.contains(&one));
                            Ok::<_, String>(is_asked && !known()?)
                        };
                        while waits()? && !over.load(Ordering::SeqCst) {
                            pace.sleep(LOOK_SECONDS).await;
                        }
                        if !waits()? {
                            continue;
                        }
                    }
                    Standing::asking(vec![one])
                }
                Next::Filed => Standing::over(),
                Next::Wait if pace.now() - began >= PENDING_SECONDS => {
                    let why = "nobody knows yet whether the forge made an issue";
                    Standing::held(why, Vec::new())
                }
                Next::Wait => {
                    pace.sleep(EVERY_SECONDS).await;
                    continue;
                }
            };
            // The steps are in this run's table: another one looks again.
            return Ok(now.telling(told).within(&name_of(run)));
        }
    })
}

pub(super) fn lost(dir: &Path) -> Result<Vec<Launched>, String> {
    let path = dir.join(LOST);
    let text = read_optional_text(&path)?;
    text.map_or_else(
        || Ok(Vec::new()),
        |text| serde_json::from_str(&text).map_err(|error| unread(&path, &error)),
    )
}

/// Count the launches `names` of the work `of` as failed attempts. Their places
/// are free from now on, unless a process of theirs still runs.
pub(super) fn count_lost(run: &Run, dir: &Path, of: &str, names: &[String]) -> Verb {
    let open = standing(run, dir, of)?.map_or_else(Vec::new, |it| it.uncertain);
    let (panel, mut all) = (Panel::shipped()?, lost(dir)?);
    for name in names {
        let one = open.iter().find(|it| it.to_string() == *name);
        let one = one.ok_or_else(|| format!("`{name}` is no launch whose end is unknown"))?;
        let cli = panel.reviewer(&one.call.reviewer)?.setup.cli;
        Places::of(&run.epic(), cli)?.forget(&one.call.to_string())?;
        if !all.contains(one) {
            all.push(one.clone());
        }
    }
    let text = serde_json::to_string_pretty(&all).map_err(|error| error.to_string())?;
    write_atomic(&dir.join(LOST), &(text + "\n"))?;
    let counted = names.iter().map(|name| format!("lost {name}"));
    Ok(Outcome::ok(counted.collect()))
}

/// Take `review` on with calls of the panel's reviewers.
fn called(
    run: &Run,
    review: &Review<'_>,
    (begin, lost): (&Begin<'_>, &[Launched]),
) -> Result<Stand, String> {
    let of = (review.snapshot.cycle(), review.panel);
    let trees = review.trees;
    let trees = |_: &CallId| Ok(trees.to_owned());
    with_calls(run, of, &trees, (begin, lost), |calls| {
        review.go_on(calls, &discover)
    })
}

/// Say once in the log of `step`, or of the cycle that it names, why a reviewer's call is
/// made again (#10705).
pub(super) fn log_retry(run: &Run, step: &str, (call, why): (&CallId, &str)) -> Result<(), String> {
    log_once(run, step, &untaken(call, why))
}

/// Say `text` in the log of `step`, or of the cycle that it names, unless it is there.
pub(super) fn log_once(run: &Run, step: &str, text: &str) -> Result<(), String> {
    let log = read_optional_file(&run.dir.join("steps").join(step).join("log.md"))?;
    if log.lines().any(|line| line.ends_with(text)) {
        return Ok(());
    }
    run.log(step, &timeline::line(&utc_now(), "note", text))
}

/// Let `act` call the reviewers of `panel` for the epic's review in `cycle`, each
/// in the folder of `trees` that it reads.
///
/// # Errors
/// What can't be read of the account or the settings, and what `act` refuses.
pub(super) fn with_calls<T>(
    run: &Run,
    (cycle, panel): (u8, &Panel),
    trees: &(dyn Fn(&CallId) -> Result<PathBuf, String> + Sync),
    (begin, lost): (&Begin<'_>, &[Launched]),
    act: impl FnOnce(&Calls<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let account = EpicAccount::of(run)?;
    let mut setups = Vec::new();
    for one in panel.reviewers() {
        if !setups.contains(&one.setup) {
            setups.push(one.setup.clone());
        }
    }
    let probing = probe_limits(bindings::env)?;
    let (probes, admission) = setups_bound(Some(&account), &setups, &probing)?;
    let (limits, given) = (cli_limits(bindings::env)?, call_environment());
    let searches = search_limits(bindings::env)?;
    let turn = Mutex::new(());
    let clone = |call: &CallId| {
        let trees = trees(call)?;
        let _one = turn.lock().unwrap_or_else(PoisonError::into_inner);
        if !trees.join(".git").exists() {
            // Its calls keep their files there, and one CLI works in no other folder.
            let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
            runtime.block_on(Git::new(&trees).init())?;
        }
        Ok(trees)
    };
    let (_, session) = run.session();
    let name = run.dir.file_name().unwrap_or_default().to_string_lossy();
    let prices = PriceTable::shipped_panel()?;
    let own = key(cycle);
    stoppable(|stop| {
        let over = || stops(run);
        let mut launching = Launching::new((run, &own), &clone, (&limits, &given), stop);
        launching.over = Some(&over);
        launching.searches = Some(&searches);
        let calls = Calls {
            runs_on: &|one| called_as(one, &probes, &admission.signed_out),
            holds: &|id| account.holds(id),
            ledger: Ledger {
                session: &session,
                run: &name,
                prices: &prices,
                now: &utc_now,
                admit: &|call, launch| launching.admit(call, launch),
                leave: &|call| launching.leave(call),
                retries: &|call, why| log_retry(run, &own, (call, why)),
            },
            lost,
            begin,
            launch: &|call, launch, stage| launching.launch(call, launch, stage),
        };
        act(&calls)
    })?
}

// ---- the hand-back -----------------------------------------------------

/// The hand-back of the present round, made of its checked records. `None` until
/// the round is done.
///
/// # Errors
/// Records that don't belong together, and a kept hand-back that says otherwise.
pub(super) fn handed_back(run: &Run, at: Position) -> Result<Option<Handback>, String> {
    let dir = dir(run, at.cycle);
    if !standing(run, &dir, &round_work(at.round))?.is_some_and(|it| it.done) {
        return Ok(None);
    }
    let (result, all) = with_review(run, (at.cycle, at.round), |review| {
        let result = review.result()?;
        let result = result.ok_or("the round is said to be done, and has no result")?;
        Ok((result, review.findings()?))
    })?;
    let moves = relocating::moves(run)?;
    let (driver, gone) = assignments(&dir, at.round)?;
    let made = Handback::new(result, &all, driver, &moves)?;
    let path = dir.join(format!("{HANDBACK}{}{JSON}", at.round));
    let Some(text) = read_optional_text(&path)? else {
        write_atomic(&path, &made.render()?)?;
        return Ok(Some(made));
    };
    let kept = Handback::parse(&text).map_err(|why| unread(&path, &why))?;
    let now = kept.with(&made, &gone, &moves);
    let now = now.map_err(|why| unread(&path, &why))?;
    if now != kept {
        write_atomic(&path, &now.render()?)?;
    }
    Ok(Some(now))
}

/// The driver's agents up to `round`, each with what it was asked for and what it ran
/// on, in whichever sessions its turns were, and the agents of whom the prices of a
/// session are gone. The costs are of a whole agent, not of its turns.
///
/// # Errors
/// Names a run whose prices can't be read. One that is gone, or was never priced,
/// shows nothing.
fn assignments(dir: &Path, round: u8) -> Result<(Vec<Assignment>, BTreeSet<String>), String> {
    let mut requests = requests_of(dir)?;
    let is_later = |due: &Due| {
        let of = asked_in(due).and_then(|(of, _)| of.strip_prefix("round-")?.parse::<u8>().ok());
        of.is_some_and(|it| it > round)
    };
    requests.retain(|it| !it.due.iter().any(is_later));
    let runs: BTreeSet<&str> = requests.iter().map(|it| it.run.as_str()).collect();
    let (mut rows, mut gone) = (Vec::new(), BTreeSet::new());
    for run in runs {
        let path = Path::new(run).join("priced-rows.tsv");
        let Some(text) = read_optional_text(&path)? else {
            let own = requests.iter().filter(|it| it.run == run);
            gone.extend(own.filter_map(|it| it.agent_id().map(str::to_owned)));
            continue;
        };
        let (costs, bad) = parse_costs(&text).map_err(|why| unread(&path, &why))?;
        if let Some(line) = bad.first() {
            return Err(unread(&path, &format!("not a row: {line}")));
        }
        rows.extend(costs.rows);
    }
    let starts = requests.iter().filter(|it| it.channel == Channel::Start);
    let named = starts.filter_map(|it| Some((it.agent_id()?, it.launch.as_ref()?)));
    let all = named.map(|(agent, launch)| {
        let own = (rows.iter()).filter(|row| row.description == launch.description);
        let models: BTreeSet<String> = own
            .flat_map(|row| row.column("model").split(',').map(str::to_owned))
            .filter(|model| !matches!(model.as_str(), "" | "-"))
            .collect();
        let kind = launch.agent_type.as_deref().unwrap_or("-");
        let effort = launch.effort.as_deref().unwrap_or("-");
        Assignment {
            agent: agent.to_owned(),
            requested: format!("{kind} {} {effort}", launch.model),
            observed: models.into_iter().collect(),
        }
    });
    Ok((all.collect(), gone))
}
