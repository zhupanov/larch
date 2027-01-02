//! What a run does with its questions without the operator (#10679).
//!
//! Each question is a row of the waiting list, whoever asked it and in whichever
//! session. One at a wall stays for the operator. Of every other, the command settles
//! what code can, waits for what passes by itself, and gives the rest to the session
//! as a judgment, again and again until it decides, so no run ends on a question that is
//! no wall. A step is given up where no safe way is left. An answer that the operator has given comes first.

use super::{
    Outcome, Run, SettleAloneArgs, Verb,
    account::INFRASTRUCTURE,
    binding::Pace,
    checkpoint, declined, holding, landing, ledger, outcomes, posting,
    recording::StateLock,
    recovering::{self, is_answered, loop_of},
    review_first::child_panel::{self, SIGNED_OUT},
    rule_change,
    session_requests::dir_of,
    settling_merged,
    steps::{check_note, settle_elsewhere, settle_two, settle_undecided},
    waitlist::{add_row, ask_once, log_text},
};
use crate::review_engine_commands::outages;
use larch_adapters::account_health;
use larch_core::implement_epic::{
    authority, deciding, elsewhere, ended_by_word,
    lift::with_note,
    operator_answers, parse_utc, protocol, skill_step,
    sync::{is_any_closed_early_question, is_closed_early_question},
    table::{Step, WaitingKind, WaitingRow, one_line},
    timeline::{self, Form as _},
    unreviewed, utc_now, withheld_words,
};
use larch_core::redact_issue_description_outbound;
use std::{collections::BTreeSet, fmt::Write as _};

/// The run's file of what it decided or gave up without a step's note: its hand-back
/// tells each line.
const ALONE: &str = "alone";
/// The loop's file of the steps given up that were tried once more: when, and the step.
const TRIED_AGAIN: &str = "tried-again.tsv";
/// The loop's file of what was decided or given up of no step: no note has it.
pub(super) const OF_NO_STEP: &str = "decided-alone";
/// The run's file of the questions that the command can't settle, and of the landed steps
/// whose merge isn't told yet: each with since when, when it was last tried, and why.
const UNSETTLED: &str = "unsettled";
/// For how many seconds it tries that before the session decides.
const TRIES_SECONDS: i64 = 3600;
/// The run's file of the steps whose unread merge it settles: what that printed isn't kept
/// for the session yet.
const ENDS_LATER: &str = "ends-later";
/// The loop's file of what pauses: the person's start, the step or work, since when, and
/// when it was last seen to.
const PAUSES: &str = "pauses.tsv";
/// How long nothing but pauses may be left before the session ends, to be gone on with.
const MOST_PAUSED: i64 = 24 * 3600;
/// What doesn't pause for so long went on: the longest pause, and as long for its try.
const WENT_ON: i64 = 8 * 3600;

/// What becomes of a question.
enum Way {
    /// It is the operator's.
    Wall,
    /// The step is tried again after a pause.
    Pause,
    PostAgain,
    /// The epic's final review reads a merge that nobody read.
    ReadLater(String),
    ReadOther,
    /// What it asks holds nothing: it is told.
    Tell,
    /// Nothing but what safety forbids is left.
    GiveUp,
    /// The session decides.
    Judge,
}

fn way(row: &WaitingRow) -> Way {
    match way_of(row) {
        // The operator can't read it either: the session finds out what it was about.
        Way::Wall if withheld_words::is_unreadable(row) => Way::Judge,
        way => way,
    }
}

fn way_of(row: &WaitingRow) -> Way {
    let why = row.why.as_str();
    // Nobody can tell what only a mark is left of: it may be one.
    if deciding::is_at_wall(why) || withheld_words::is_mark(why.trim()) {
        Way::Wall
    } else if skill_step::is_stop(why) {
        // The rest is the skill's own words, which can quote any other question.
        Way::Judge
    } else if is_pause(why) && !row.holds.is_empty() {
        Way::Pause
    } else if operator_answers::asks_lift(why)
        || rule_change::is_question(why)
        || authority::is_question(why)
        || ended_by_word::asked(row).is_some()
    {
        Way::Wall
    } else if posting::asks(why) {
        Way::PostAgain
    } else if let Some(step) = unreviewed::asked(row) {
        Way::ReadLater(step.to_owned())
    } else if elsewhere::is_question(why) {
        Way::ReadOther
    } else if is_any_closed_early_question(why) || outages::is_declined_by_all(why) {
        Way::GiveUp
    } else if recovering::asks(why) || checkpoint::asks_of_adoption(why) || is_pause(why) {
        Way::Tell
    } else {
        Way::Judge
    }
}

/// Whether the question `why` is about what passes by itself.
fn is_pause(why: &str) -> bool {
    deciding::is_passing(why)
        || landing::is_unchanged(why)
        || outages::is_question(why)
        || authority::passes(why)
}

/// Whether the question `row` is the operator's: the session settles none of these. One
/// without words it finds out about, and takes back.
pub(super) fn is_wall(row: &WaitingRow) -> bool {
    matches!(way_of(row), Way::Wall)
}

/// Whether `row`, a question or person row of `run`, waits for the operator: the run
/// decides by itself what is no wall.
pub(super) fn is_operators(run: &Run, row: &WaitingRow) -> bool {
    row.kind != WaitingKind::Question
        || (is_wall(row) && !withheld_words::is_unreadable(row))
        || !run.protocol().is_ok_and(protocol::decides_alone)
}

/// The questions of `run` that are no wall, or that nobody here can read, and that the operator hasn't answered.
///
/// # Errors
/// The list, or the record of the answers, can't be read: nobody knows then whether there
/// is one.
fn open(run: &Run) -> Result<Vec<WaitingRow>, String> {
    let mut rows = Vec::new();
    for row in run.waiting()? {
        if row.kind == WaitingKind::Question
            && (!is_wall(&row) || withheld_words::is_unreadable(&row))
            && !is_answered(run, &row.reference)?
        {
            rows.push(row);
        }
    }
    Ok(rows)
}

/// Keep `line` for the hand-back, once.
pub(super) fn tell(run: &Run, line: &str) -> Result<(), String> {
    let (mut told, line) = (run.read_kept(ALONE)?, one_line(line));
    if told.lines().any(|had| had == line) {
        return Ok(());
    }
    told.push_str(&line);
    told.push('\n');
    run.write(ALONE, &told)
}

/// Keep `told` for the hand-back as the one line that begins with `about`, in place of
/// what was said of that before. `None` takes it back.
pub(super) fn tell_of(run: &Run, about: &str, told: Option<&str>) -> Result<(), String> {
    let before = run.read_kept(ALONE)?;
    let others = before.lines().filter(|had| !had.starts_with(about));
    let line = told.map(|told| one_line(&format!("{about}{told}")));
    let now: String = (others.map(str::to_owned).chain(line))
        .map(|line| line + "\n")
        .collect();
    if now == before {
        return Ok(());
    }
    run.write(ALONE, &now)
}

/// Whether the hand-back has a line that `says`. One that can't be read has none.
pub(super) fn is_told(run: &Run, says: impl Fn(&str) -> bool) -> bool {
    tells(run, says).unwrap_or(false)
}

/// [`is_told`], where a hand-back that can't be read is no answer.
pub(super) fn tells(run: &Run, says: impl Fn(&str) -> bool) -> Result<bool, String> {
    Ok(run.read_kept(ALONE)?.lines().any(says))
}

/// Take back what was said that begins with `about` and has `saying` in it.
pub(super) fn take_back(run: &Run, about: &str, saying: &str) -> Result<(), String> {
    let before = run.read_kept(ALONE)?;
    let stands = |line: &&str| !(line.starts_with(about) && line.contains(saying));
    let now: String = (before.lines().filter(stands))
        .flat_map(|line| [line, "\n"])
        .collect();
    if now == before {
        return Ok(());
    }
    run.write(ALONE, &now)
}

/// What was decided or given up of no step, by this loop's sessions.
fn of_no_step(run: &Run) -> Result<String, String> {
    loop_of(run).map_or_else(
        || run.read_kept(ALONE),
        |dir| super::granting::read_ledger(&dir.join(OF_NO_STEP)),
    )
}

/// [`tell`] `line`, which is of no step, and keep it for the loop's later sessions.
pub(super) fn tell_of_none(run: &Run, line: &str) -> Result<(), String> {
    let line = one_line(line);
    if let Some(dir) = loop_of(run) {
        let mut text = of_no_step(run)?;
        if !text.lines().any(|had| had == line) {
            let _ = writeln!(text, "{line}");
            super::write_atomic(&dir.join(OF_NO_STEP), &text)?;
        }
    }
    tell(run, &line)
}

/// What the run decided and gave up by itself, for its hand-back: a line for each.
///
/// # Errors
/// The run's file can't be read.
pub(super) fn told(run: &Run) -> Result<Vec<String>, String> {
    let mut lines: Vec<String> = given_up(run)?
        .into_iter()
        .map(|(step, why)| format!("given up {step}: {why}"))
        .collect();
    let own = run.read_kept(ALONE)?;
    let before = of_no_step(run)?;
    let before = before.lines().filter(|line| {
        line.starts_with(deciding::GIVEN_UP) && !own.lines().any(|had| had == *line)
    });
    lines.extend(before.chain(own.lines()).map(str::to_owned));
    let failed = run.read_kept(UNSETTLED)?;
    let waiting = run.waiting()?;
    // An approval that no step waits for, so nothing else tells of it.
    let asked = waiting.iter().filter(|row| !row.is_open_work());
    lines.extend(asked.map(|row| format!("waits for a person {}: {}", row.reference, row.why)));
    lines.extend(untold(run, &waiting)?.iter().map(|step| {
        let why = unsettled(&failed, step).map_or("it wasn't tried yet", |fails| fails.why);
        format!("{step}: nobody read its merge, and its issue doesn't say so yet: {why}")
    }));
    let red = super::red_main::left(run)?;
    let red = red.lines().filter(|project| !project.trim().is_empty());
    lines.extend(red.map(|project| format!("given up the red default branch of {project}")));
    Ok(lines)
}

/// The steps given up, each with why.
///
/// # Errors
/// The waiting list can't be read.
pub(super) fn given_up(run: &Run) -> Result<Vec<(String, String)>, String> {
    if !protocol::decides_alone(run.protocol()?) {
        return Ok(Vec::new());
    }
    let rows = run.waiting()?.into_iter();
    Ok(rows
        .filter_map(|row| Some((row.reference.clone(), deciding::given_up(&row)?.to_owned())))
        .collect())
}

/// Give up each of `steps` for `why`: a row holds it, and with it what depends on it. `of`
/// names the question, where there is one.
pub(super) fn give_up_steps(
    run: &Run,
    steps: &[String],
    of: &str,
    why: &str,
) -> Result<(), String> {
    // Of several, the words can be of another one's project: each names them all.
    let why = if steps.len() > 1 {
        format!("{of} {why}")
    } else {
        why.to_owned()
    };
    let why = deciding::given_up_for(&why);
    for step in steps {
        let holds = std::slice::from_ref(step);
        add_row(run, WaitingKind::Decision, step, holds, &why)?;
    }
    if steps.is_empty() {
        tell_of_none(run, &why)?;
    }
    Ok(())
}

/// Take the question `row` back, unless the operator has answered it.
pub(super) fn withdraw(run: &Run, row: &WaitingRow, why: &str) -> Result<(), String> {
    withdraw_after(run, row, why, &|| Ok(()))
}

/// [`withdraw`] once `first` is done. No answer comes between the two.
fn withdraw_after(
    run: &Run,
    row: &WaitingRow,
    why: &str,
    first: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    settle_undecided(run, &row.reference, why, &Pace::real(), first).map(drop)
}

/// How often `step` was asked about in words that `is` takes, by its timeline.
fn asked_before(run: &Run, step: &str, is: impl Fn(&str) -> bool) -> Result<usize, String> {
    let log = log_text(run, step)?;
    let asks = log.lines().filter_map(|line| line.split_once(" ask: "));
    let asks = asks.filter_map(|(_, text)| timeline::Ask::parse(text));
    Ok(asks.filter(|ask| is(&ask.text)).count())
}

/// Until when the question `row` pauses its step: longer each time.
fn until(run: &Run, row: &WaitingRow) -> Result<i64, String> {
    let step = row.holds.first().map_or("-", String::as_str);
    let before = match posting::sent(&row.why) {
        // The second sending needs no pause: two whole readings come before it.
        Some(0 | 1) => return Ok(0),
        Some(sent) => usize::try_from(sent - 2).unwrap_or(usize::MAX),
        None => asked_before(run, step, is_pause)?.saturating_sub(1),
    };
    Ok(parse_utc(&row.since).unwrap_or_default() + deciding::pause(before))
}

/// What the command fails to settle.
struct Failing<'a> {
    since: i64,
    tried: i64,
    why: &'a str,
}

impl Failing<'_> {
    /// Whether it is time for the next try: each comes after twice as long.
    const fn is_due(&self, now: i64) -> bool {
        let gap = self.tried - self.since;
        now - self.tried >= if gap < 60 { 60 } else { gap }
    }
}

/// What the `text` of [`UNSETTLED`] says of `of`, a question or a step.
fn unsettled<'a>(text: &'a str, of: &str) -> Option<Failing<'a>> {
    text.lines().find_map(|line| {
        let mut fields = line.splitn(4, '\t');
        (fields.next()? == of).then_some(())?;
        Some(Failing {
            since: fields.next()?.parse().ok()?,
            tried: fields.next()?.parse().ok()?,
            why: fields.next()?,
        })
    })
}

/// The steps whose merge is recorded, or is to be, and not told yet, and which no question
/// in `rows` is about any more.
fn untold(run: &Run, rows: &[WaitingRow]) -> Result<Vec<String>, String> {
    let kept = run.read_kept(ENDS_LATER)?;
    let asked = |step: &str| rows.iter().any(|row| unreviewed::asked(row) == Some(step));
    let steps = kept.lines().filter(|step| !asked(step));
    Ok(steps.map(str::to_owned).collect())
}

/// Settle each question that code can, and give up what nothing is left for: a note for
/// each that can't be settled now, and keeps back no other. That is tried again, more and
/// more seldom, and after [`TRIES_SECONDS`] the session decides.
///
/// # Errors
/// The waiting list, or the record of the answers, can't be read.
pub(super) fn settle_rows(run: &Run, pace: &Pace) -> Result<Vec<String>, String> {
    let before = run.read_kept(UNSETTLED)?;
    let (mut notes, mut kept) = (Vec::new(), String::new());
    let mut settle = |of: &str, first: &dyn Fn() -> Result<(), String>| {
        let (had, now) = (unsettled(&before, of), pace.now());
        if let Some(had) = had.as_ref().filter(|had| !had.is_due(now)) {
            let _ = writeln!(kept, "{of}\t{}\t{}\t{}", had.since, had.tried, had.why);
        } else if let Err(why) = first() {
            let (since, why) = (had.map_or(now, |had| had.since), one_line(&why));
            let _ = writeln!(kept, "{of}\t{since}\t{now}\t{why}");
            notes.push(format!("note {of} not settled yet: {why}"));
        }
    };
    for step in untold(run, &run.waiting()?)? {
        settle(&step, &|| settle_later(run, &step, pace));
    }
    for row in open(run)? {
        settle(&row.reference, &|| settle_row(run, &row, pace));
    }
    if kept != before {
        run.write(UNSETTLED, &kept)?;
    }
    Ok(notes)
}

/// End `step`, whose merge nobody read, and keep for the session what that leaves to it.
/// The run's file names the step until both are done.
pub(super) fn settle_later(run: &Run, step: &str, pace: &Pace) -> Result<(), String> {
    let others = |text: &str| {
        let others = text.lines().filter(|own| *own != step);
        others.fold(String::new(), |all, own| format!("{all}{own}\n"))
    };
    let kept = run.read_kept(ENDS_LATER)?;
    if !kept.lines().any(|own| own == step) {
        run.write(ENDS_LATER, &format!("{kept}{step}\n"))?;
    }
    let done = settling_merged::settle_at(run, step, pace);
    if let Ok(done) = &done {
        let lines = (done.lines.iter()).filter(|line| !line.starts_with("settled "));
        let lines: Vec<String> = lines.cloned().collect();
        // Named as a job's, which the session can say `--done` of.
        outcomes::add(&dir_of(run, step), &format!("{step}:settle-merged"), &lines)?;
    } else if run
        .table()?
        .get(step)
        .is_some_and(|of| of.state.is_landed())
    {
        // It has ended, and what it leaves isn't told yet.
        return done.map(drop);
    }
    run.write(ENDS_LATER, &others(&run.read_kept(ENDS_LATER)?))?;
    done.map(drop)
}

fn settle_row(run: &Run, row: &WaitingRow, pace: &Pace) -> Result<(), String> {
    let why = row.why.as_str();
    match way(row) {
        Way::Wall | Way::Judge => Ok(()),
        Way::Pause | Way::PostAgain if pace.now() < until(run, row)? => Ok(()),
        Way::Pause => withdraw(run, row, "its pause is over, so larch tries again"),
        Way::PostAgain => posting::settle_alone(run, row),
        Way::ReadLater(step) => {
            settle_later(run, &step, pace)?;
            if run.waiting()?.iter().any(|own| own == row) {
                withdraw(run, row, "it was asked about the step as it was")?;
            }
            Ok(())
        }
        Way::ReadOther => {
            let first = || {
                let _lock = StateLock::take(run, "session")?;
                settle_elsewhere(run, row, &elsewhere::later(&row.reference))
            };
            withdraw_after(
                run,
                row,
                "the epic's final review reads what merged",
                &first,
            )
        }
        Way::Tell => {
            let first = || tell(run, &format!("left as it is: {why}"));
            withdraw_after(run, row, "it holds nothing", &first)
        }
        Way::GiveUp => {
            let of = deciding::of_question(&row.reference, &row.holds);
            let first = || give_up_steps(run, &row.holds, &of, why);
            withdraw_after(run, row, "larch gave it up by itself", &first)
        }
    }
}

/// A question that waits for what passes by itself.
pub(super) struct Paused {
    pub(super) question: String,
    /// What pauses, whichever question is about it now.
    pub(super) of: String,
    /// Until when.
    pub(super) why: String,
}

/// What the questions left ask of a look: those that wait for what passes by itself, and
/// those that the session judges, each with why the command can't settle it, if it tried.
pub(super) type Left = (Vec<Paused>, Vec<(WaitingRow, Option<String>)>);

/// # Errors
/// The waiting list, or the record of the answers, can't be read.
pub(super) fn left(run: &Run, pace: &Pace) -> Result<Left, String> {
    let (mut paused, mut judged) = (Vec::new(), Vec::new());
    let failed = run.read_kept(UNSETTLED)?;
    for row in open(run)? {
        let fails = unsettled(&failed, &row.reference);
        let why = match way(&row) {
            Way::Judge => {
                judged.push((row, None));
                continue;
            }
            _ if (fails.as_ref())
                .is_some_and(|fails| pace.now() - fails.since >= TRIES_SECONDS) =>
            {
                let why = fails.map(|fails| fails.why.to_owned());
                judged.push((row, why));
                continue;
            }
            Way::Pause | Way::PostAgain if pace.now() < until(run, &row)? => {
                let at = jiff::Timestamp::from_second(until(run, &row)?);
                at.map_or_else(|_| "later".to_owned(), |at| at.to_string())
            }
            Way::Pause | Way::PostAgain => "now".to_owned(),
            _ if fails.is_some() => "soon".to_owned(),
            _ => continue,
        };
        paused.push(Paused {
            of: super::steps::dashed(&row.holds),
            question: row.reference,
            why: format!("is tried again {why}"),
        });
    }
    for step in untold(run, &run.waiting()?)? {
        let fails = unsettled(&failed, &step);
        // After that the end tells it.
        if fails.is_some_and(|fails| pace.now() - fails.since < TRIES_SECONDS) {
            paused.push(Paused {
                question: step.clone(),
                of: step,
                why: "what its merge leaves is told again soon".to_owned(),
            });
        }
    }
    Ok((paused, judged))
}

/// Whether each of `paused` has paused for [`MOST_PAUSED`] in the sessions since a person's
/// start, and keep since when each does.
///
/// # Errors
/// The loop's file can't be read or written.
pub(super) fn paused_for_long(
    run: &Run,
    paused: &BTreeSet<String>,
    now: i64,
) -> Result<bool, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(false);
    };
    let person = ledger::started_by_person(&dir)?.unwrap_or_default();
    let path = dir.join(PAUSES);
    let had = super::granting::read_ledger(&path)?;
    let (mut kept, mut long) = (String::new(), !paused.is_empty());
    let mut of = BTreeSet::new();
    for line in had.lines() {
        let [by, name, since, last] = line.split('\t').collect::<Vec<_>>()[..] else {
            continue;
        };
        let seconds = |text: &str| text.parse::<i64>().unwrap_or(0);
        if by != person || now - seconds(last) > WENT_ON {
            continue;
        }
        let goes_on = paused.contains(name);
        let last = if goes_on { now } else { seconds(last) };
        let _ = writeln!(kept, "{person}\t{name}\t{since}\t{last}");
        if goes_on {
            of.insert(name);
            long &= now - seconds(since) >= MOST_PAUSED;
        }
    }
    for name in paused.iter().filter(|name| !of.contains(name.as_str())) {
        let _ = writeln!(kept, "{person}\t{name}\t{now}\t{now}");
        long = false;
    }
    if kept != had {
        super::write_atomic(&path, &kept)?;
    }
    Ok(long)
}

/// What was decided before on `asked`, by the notes of the steps that it `holds`, or of no
/// step by the loop's own file.
///
/// # Errors
/// The state can't be read.
pub(super) fn earlier(run: &Run, holds: &[String], asked: &str) -> Result<Vec<String>, String> {
    let told = of_no_step(run)?;
    let table = run.table()?;
    let steps = holds.iter().filter_map(|step| table.get(step));
    let notes = steps.flat_map(|step| deciding::entries(&step.note));
    let own = told.lines().filter(|_| holds.is_empty());
    let asked = shown(asked);
    let all = deciding::earlier(notes.chain(own), &asked);
    Ok(all.map(str::to_owned).collect())
}

/// What was `asked`, as a note can quote it: a question of larch's own can have a local path
/// in it, which keeps nobody from deciding it.
fn shown(asked: &str) -> String {
    redact_issue_description_outbound(asked)
        .unwrap_or_else(|_| "a question whose words aren't shown".to_owned())
}

/// Try the steps that were given up once more: each once at the start of a run that a
/// person made, and when nothing else is left, once after each step that landed since:
/// with nothing changed the cause is the same. Whether there was any.
///
/// # Errors
/// A file of the run or its loop that can't be read or written.
pub(super) fn try_again(run: &Run, at_start: bool) -> Result<bool, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(false);
    };
    let person = ledger::started_by_person(&dir)?.unwrap_or_default();
    let when = if at_start {
        "start".to_owned()
    } else {
        let steps = run.table()?.steps;
        let landed = steps.iter().filter(|step| step.state.is_finished());
        format!("end-{}", landed.count())
    };
    let path = dir.join(TRIED_AGAIN);
    let mut text = super::granting::read_ledger(&path)?;
    let mut any = false;
    for row in run.waiting()? {
        let key = format!("{person}\t{when}\t{}\n", row.reference);
        // Nobody is asked again for what everyone declined.
        let is_closed = deciding::given_up(&row).is_none_or(|why| {
            is_any_closed_early_question(why) || outages::is_declined_by_all(why)
        });
        // The same session's host declines the same call again.
        let is_declined = !at_start && deciding::is_declined_again(&row);
        if is_closed || is_declined || text.contains(&key) {
            continue;
        }
        text.push_str(&key);
        super::write_atomic(&path, &text)?;
        settle_two(run, &row.reference, None, None, &Pace::real())?;
        any = true;
    }
    Ok(any)
}

/// Whether the host may be asked for agents by one more session, once for each start by a
/// person.
///
/// # Errors
/// As [`try_again`].
pub(super) fn host_again(run: &Run) -> Result<bool, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(false);
    };
    let person = ledger::started_by_person(&dir)?.unwrap_or_default();
    let path = dir.join(TRIED_AGAIN);
    let text = super::granting::read_ledger(&path)?;
    let key = format!("{person}\thost\t-\n");
    if text.contains(&key) {
        return Ok(false);
    }
    super::write_atomic(&path, &format!("{text}{key}"))?;
    Ok(true)
}

/// Whether the forge says that the issue of the step which `row` gave up is open again.
pub(super) fn waits_for_issue<'a>(row: &WaitingRow, step: &'a Step) -> Option<&'a String> {
    let issue = step.issue.as_ref()?;
    let why = deciding::given_up(row)?;
    is_closed_early_question(why, issue, &step.name).then_some(issue)
}

/// Ask that somebody signs in, as `why` says, for `step`: one question for all steps that
/// wait for the same.
fn ask_login(run: &Run, step: &str, why: &str) -> Result<(), String> {
    let why = deciding::at_wall("login", why)?;
    let mut holds = vec![step.to_owned()];
    let mut same = Vec::new();
    for row in run.waiting()? {
        let is_same = row.kind == WaitingKind::Question && row.why == why;
        if is_same && !is_answered(run, &row.reference)? {
            same.push(row);
        }
    }
    // The widest: one that a call left, cut off, is among its steps.
    same.sort_by_key(|row| std::cmp::Reverse(row.holds.len()));
    if let Some(row) = same.first() {
        if row.holds.iter().any(|held| held == step) {
            return Ok(());
        }
        holds = [&row.holds[..], &holds].concat();
    }
    // First the new one, so that no step is ever without.
    add_row(run, WaitingKind::Question, "", &holds, &why)?;
    for row in &same {
        withdraw(run, row, &format!("it is asked again with {step}"))?;
    }
    Ok(())
}

/// Take `line` of `step`'s recorded result where it waits for what passes by itself, for
/// a login, for a declined call, or for a post that nobody knows the end of, where a hold
/// ended it, or where it is for the hand-back alone. Whether it is one.
///
/// # Errors
/// The question can't be written.
pub(super) fn takes(run: &Run, step: &str, line: &str) -> Result<bool, String> {
    if landing::is_too_late(line) {
        // The newest of each PR stands.
        let (pr, what) = line.split_once(": ").unwrap_or((line, ""));
        return tell_of(run, &format!("{pr}: "), Some(what)).map(|()| true);
    }
    if let Some(said) = line.strip_prefix(declined::SAID) {
        return declined::of_owner(run, step, said).map(|()| true);
    }
    let passing = if let Some(why) = line.strip_prefix("escalate infra ") {
        if is_signed_out(why) {
            return ask_login(run, step, why).map(|()| true);
        }
        // That doesn't pass: the step is given up. Another step's review is no reason.
        if outages::is_declined_by_all(why)
            && why.starts_with(&outages::begins(&child_panel::what(step)))
        {
            ask_once(run, &[step.to_owned()], why)?;
            return Ok(true);
        }
        why
    } else if let Some(why) = line.strip_prefix("escalate stuck ")
        && why.starts_with("CI never started")
    {
        why
    } else if let Some(why) = line.strip_prefix("escalate question ")
        && posting::asks(why)
    {
        ask_once(run, &[step.to_owned()], why)?;
        return Ok(true);
    } else if let Some(why) = line.strip_prefix(&format!("blocked {step} ")) {
        // What holds it is on record already, and it lands again once that has ended.
        if holding::is_held(why) {
            return Ok(true);
        }
        if !landing::passes(why) {
            return Ok(false);
        }
        why
    } else {
        return Ok(false);
    };
    // With the step's name, so that another one in the same words waits for itself.
    let why = deciding::passing(&format!("{step}: {passing}"));
    ask_once(run, &[step.to_owned()], &why)?;
    Ok(true)
}

/// Whether the reason `why` is that an account isn't signed in, in the words of the review's
/// commands: an address in a reason has an `account` in it too.
pub(super) fn is_signed_out(why: &str) -> bool {
    let account = why.strip_prefix(INFRASTRUCTURE);
    why.starts_with(SIGNED_OUT) || account.is_some_and(account_health::needs_login)
}

/// Write the decision `said`, of the question `of` or of none, into the note of each step
/// that it `holds`, or for no step into the loop's file, then tell and log it. One that is
/// there already isn't written again: a call that was cut off is made once more.
fn note_decision(
    run: &Run,
    holds: &[String],
    of: &str,
    said: (&str, &str, &str),
) -> Result<(), String> {
    let noted = |had: &[&str]| {
        let Some(entry) = deciding::entry(had.iter().copied(), of, said) else {
            let own = had
                .iter()
                .rfind(|own| of.is_empty() || deciding::is_entry_of(own, of));
            return Ok((own.map_or_else(String::new, |own| (*own).to_owned()), false));
        };
        check_note(&entry).map(|()| (entry, true))
    };
    let mut made = Vec::new();
    if holds.is_empty() {
        let text = of_no_step(run)?;
        let had = text
            .lines()
            .filter(|line| deciding::entry_head(line).is_some());
        let (entry, _) = noted(&had.collect::<Vec<_>>())?;
        tell_of_none(run, &entry)?;
        made.push(("-", entry));
    } else {
        let _lock = StateLock::take(run, "session")?;
        let mut table = run.table()?;
        for name in holds {
            let step = table.get_mut(name)?;
            let (entry, is_new) = noted(&deciding::entries(&step.note).collect::<Vec<_>>())?;
            if is_new {
                step.note = with_note(&step.note, &entry);
            }
            made.push((name, entry));
        }
        run.save_table(&table)?;
    }
    for (step, entry) in &made {
        if *step != "-" {
            tell(run, &format!("{step}: {entry}"))?;
        }
        if !log_text(run, step)?.contains(entry.as_str()) {
            run.log(step, &timeline::line(&utc_now(), "note", entry))?;
        }
    }
    Ok(())
}

/// `settle-alone`: the session's decision on a question, or that a step is given up.
///
/// # Errors
/// Refuses a wall, a question that the operator has answered and words that the epic can't
/// show.
pub fn settle_alone(args: &SettleAloneArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let refused = |why: String| format!("settle-alone: {why}");
    let protocol = run.protocol()?;
    if !larch_core::implement_epic::protocol::decides_alone(protocol) {
        return Err(refused(format!("protocol {protocol} asks the operator")));
    }
    let row = match &args.question {
        None => None,
        Some(reference) => {
            let mut rows = run.waiting()?.into_iter();
            let row =
                rows.find(|row| row.reference == *reference && row.kind == WaitingKind::Question);
            let row = row.ok_or_else(|| refused(format!("{reference} is no open question")))?;
            if is_wall(&row) {
                return Err(refused(format!(
                    "{reference} waits for the operator: {}",
                    withheld_words::told_why(&row)
                )));
            }
            Some(row)
        }
    };
    let (holds, asked) = match (&row, &args.step, &args.asked) {
        (Some(row), None, None) => (row.holds.clone(), shown(&row.why)),
        (None, Some(step), Some(asked)) if step == "-" => (Vec::new(), asked.clone()),
        (None, Some(step), Some(asked)) => {
            super::named_step(&run.table()?, step)?;
            (vec![step.clone()], asked.clone())
        }
        _ => {
            return Err(refused(
                "give --question <q>, or --step <step or -> with --asked <what is open>".to_owned(),
            ));
        }
    };
    let why = one_line(&args.why);
    let of = row.as_ref().map_or_else(String::new, |row| {
        deciding::of_question(&row.reference, &row.holds)
    });
    // An answer comes first: with one on record nothing is done.
    let settled = |by: &str, first: &dyn Fn() -> Result<(), String>| {
        let done = row
            .as_ref()
            .map_or_else(first, |row| withdraw_after(&run, row, by, first));
        done.map_err(refused)
    };
    let Some(choice) = &args.decision else {
        check_note(&why).map_err(refused)?;
        settled("the session gave it up", &|| {
            give_up_steps(&run, &holds, &of, &why)
        })?;
        return Ok(Outcome::ok(vec![format!(
            "given-up {}",
            super::steps::dashed(&holds)
        )]));
    };
    settled("the session decided it", &|| {
        note_decision(&run, &holds, &of, (&asked, choice, &why))
    })?;
    Ok(Outcome::ok(vec![format!(
        "decided {}",
        super::steps::dashed(&holds)
    )]))
}
