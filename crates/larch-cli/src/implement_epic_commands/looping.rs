//! The loop driver's helpers (section 7, The loop driver): `start`, `end`, and `answer`.
//!
//! The loop directory keeps what links sessions: each session's brief and
//! hand-back, the next continuation, the questions asked, and the answers.

use super::binding::{Pace, epic_host, is_gitlab};
use super::installation::{self, Admitted};
use super::ledger::{self, Located, SessionStart};
use super::locks::{
    EpicLocks, LoopStart, Processes, SystemProcesses, find_loop_process, lock_dir, release_loop,
    take_loop,
};
use super::migrating::{Request as MigrationRequest, needs_migration, run_migration};
use super::{
    LoopAnswerArgs, LoopEndArgs, LoopStartArgs, Outcome, Verb,
    account::EpicAccount,
    binding::{normalize_epic, with_forge},
    read_file,
    reviewers::{probe_bound, read_pins},
    version::{Identity, Release, stale_check},
    watching::{driver_transcript, price_table},
    write_atomic,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::implement_epic::{
    authority::session_comments,
    blocks, brief,
    forge::ForgeKind,
    installation::INSTALLATION_FILE,
    ledger::loop_key,
    limit::parse_count,
    looping::{
        End, SessionHandback, SessionVerdict, Terminal, answer_entry, decide_end, end_lines,
        parse_session,
    },
    origins::{Input, answering},
    panel_pins::ReviewerProbe,
    settings::{
        Settings, loop_pid_setting, parse_protocol, probe_limits, protocol_1_loop_removed,
        protocol_setting, reviewers_setting,
    },
    table::{WaitingKind, parse_waiting_for},
    version,
};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub(super) fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

fn sessions(dir: &Path) -> u32 {
    read(dir, "sessions")
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}

/// Protocol 2's session brief template under the plugin `root`.
///
/// # Errors
/// Refuses a larch whose skill has no protocol-2 session brief.
pub fn session_template(root: &Path) -> Result<PathBuf, String> {
    let path = root.join("skills/implement-epic/references/v2/session.md");
    if path.is_file() {
        Ok(path)
    } else {
        Err("protocol 2 has no session brief in this larch".to_owned())
    }
}

/// The session brief template at `path`, every `${CLAUDE_PLUGIN_ROOT}`
/// replaced with the plugin `root`, since the session agent's Bash has no
/// such variable.
///
/// # Errors
/// Fails on a file error, or a root a brief cannot quote.
pub fn read_template(path: &Path, root: &Path) -> Result<String, String> {
    brief::fill_root(&read_file(path)?, root_text(root)?)
}

/// The plugin `root` a protocol-2 brief can hold.
///
/// # Errors
/// Refuses a root that is not UTF-8, or one [`brief::check_root`] refuses.
fn root_text(root: &Path) -> Result<&str, String> {
    let text = root
        .to_str()
        .ok_or_else(|| format!("the plugin root `{}` is not UTF-8", root.display()))?;
    brief::check_root(text)?;
    Ok(text)
}

/// The file whose presence marks a version-58 loop directory ended (#9212
/// rule 6): one line, `refused <version> <UTC time>`.
pub const ENDED_FILE: &str = "ended";

/// Version 58's `loop-start` `steps` line for the epic `body`: `steps none`
/// only when there is no state block. Kept for the tests of the state
/// reader's refusals.
///
/// # Errors
/// Fails with the state reader's message on a block it can't read.
#[cfg(test)]
pub fn steps_line(body: &str, protocol: u8) -> Result<String, String> {
    Ok(blocks::read_state(body, protocol)?.map_or_else(
        || "steps none".to_owned(),
        |read| blocks::steps_line(&read.state.table),
    ))
}

/// Start the next session: its number, continuation, answers, and prompt.
///
/// # Errors
/// Fails on a forge or file error.
pub fn start(args: &LoopStartArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let root =
        env::var("CLAUDE_PLUGIN_ROOT").map_err(|_| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    let lookup = |name: &str| super::bindings::env(name);
    // A current directory larch can't read is no larch checkout.
    let workdir = env::current_dir().unwrap_or_default();
    let account = EpicAccount::of_epic(&epic)?;
    let lines = start_loop(
        &LoopPlace {
            scratch: &args.scratch,
            epic: &epic,
            root: Path::new(&root),
            workdir: &workdir,
            limit: args.limit.as_deref(),
        },
        args.continuation.as_deref(),
        &|| driver_transcript(args.transcript.as_deref()),
        &lookup,
        &Pace::real(),
        &Signals,
        &|| {
            // Before the session's brief: the session is paid for by this
            // account.
            probe_bound(
                Some(&account),
                &read_pins(reviewers_setting(lookup))?,
                &probe_limits(lookup)?,
            )
        },
    )?;
    Ok(Outcome::ok(lines))
}

/// How a protocol-2 `loop-start` learns it is asked to stop.
pub trait Stops {
    /// Start catching the signals that stop it.
    ///
    /// # Errors
    /// Fails when they cannot be caught.
    fn watch(&self) -> Result<(), String>;
    fn stopped(&self) -> bool;
}

/// `TERM`, `INT` and `HUP`.
struct Signals;

impl Stops for Signals {
    fn watch(&self) -> Result<(), String> {
        watch_stops()
    }

    fn stopped(&self) -> bool {
        STOPPED.load(Ordering::SeqCst)
    }
}

/// Set when a signal asks a protocol-2 `loop-start` to stop.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// Catch `TERM`, `INT` and `HUP` from here on, inside a runtime: the future
/// ends when one arrives. `None` when they cannot be caught.
pub(super) fn stop_signals() -> Option<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut terminate), Ok(mut interrupt), Ok(mut hangup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        return None;
    };
    Some(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = hangup.recv() => {}
        }
    })
}

/// Catch `TERM`, `INT` and `HUP` from here on, so a `loop-start` holding the
/// loop's lock puts it back before it ends.
fn watch_stops() -> Result<(), String> {
    let (ready, registered) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = LarchRuntime::current_thread() else {
            let _ = ready.send(false);
            return;
        };
        runtime.block_on(async move {
            let Some(stop) = stop_signals() else {
                let _ = ready.send(false);
                return;
            };
            let _ = ready.send(true);
            stop.await;
            STOPPED.store(true, Ordering::SeqCst);
        });
    });
    if registered.recv() == Ok(true) {
        Ok(())
    } else {
        Err("loop-start cannot catch its stop signals".to_owned())
    }
}

/// Where a loop starts: its scratch directory, its epic, the plugin root,
/// and the current directory, whose working tree the stale-plugin rule reads.
pub struct LoopPlace<'a> {
    pub scratch: &'a Path,
    pub epic: &'a str,
    pub root: &'a Path,
    pub workdir: &'a Path,
    /// `--limit <n>` as given: a new limited run starts here (#9161).
    pub limit: Option<&'a str>,
}

/// The loop directory of `epic` under `scratch`.
#[must_use]
pub fn loop_dir(scratch: &Path, epic: &str) -> PathBuf {
    scratch
        .join("implement-epic")
        .join(format!("loop-{}", epic.replace(['/', '#', '&', '!'], "-")))
}

/// The version the loop of the run at `run_dir` started with: its loop
/// directory's `skill` file, or `-` (#9153). The loop directory is the one
/// the run's `run.tsv` names (#9157), else version 58's, beside the run in
/// `<scratch>/implement-epic`.
#[must_use]
pub fn loop_skill(run_dir: &Path, epic: &str) -> String {
    let named = ledger::read_pairs(&run_dir.join(ledger::RUN_TSV))
        .get("loop")
        .map(PathBuf::from);
    named
        .or_else(|| {
            run_dir
                .parent()
                .and_then(Path::parent)
                .map(|scratch| loop_dir(scratch, epic))
        })
        .map_or_else(
            || version::UNKNOWN.to_owned(),
            |dir| version::or_unknown(read(&dir, "skill").trim()),
        )
}

/// Protocol 2's `skill` line of a `loop-start` (#9153), for the epic `body`
/// it read. At the loop's `first` session it writes the running version to
/// the loop directory's `skill` file.
///
/// # Errors
/// Fails when the `skill` file can't be written.
fn skill_line(site: &LoopPlace, dir: &Path, body: &str, first: bool) -> Result<String, String> {
    let running = Identity::read(Some(site.root), &Release::built()).version;
    if first {
        write_atomic(&dir.join("skill"), &format!("{running}\n"))?;
    }
    let recorded = blocks::recorded_version(body);
    Ok(version::loop_line(
        &running,
        recorded.as_deref(),
        &stale_check(site.root, site.workdir),
    ))
}

/// The epic's locks, as the settings read through `lookup` place them.
pub(super) fn epic_locks(
    epic: &str,
    owned: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<EpicLocks, String> {
    let settings = Settings::from_lookup(lookup)?;
    let kind = if is_gitlab(epic) {
        ForgeKind::GitLab
    } else {
        ForgeKind::GitHub
    };
    Ok(EpicLocks::new(
        &lock_dir(&settings, owned),
        kind,
        &epic_host(epic)?,
        epic,
    ))
}

/// The loop's process: `LOOP_PID`, else the nearest ancestor that is no
/// shell or wrapper.
///
/// # Errors
/// Refuses a malformed setting, or an ancestor chain larch cannot read.
pub fn loop_process(
    lookup: &dyn Fn(&str) -> Option<String>,
    processes: &dyn Processes,
) -> Result<u32, String> {
    loop_pid_setting(lookup)?.map_or_else(|| find_loop_process(std::process::id(), processes), Ok)
}

/// `loop-start` (section 7, The loop driver). It reads the epic, then finds the loop this
/// start belongs to (#9157): a version-58 loop still running is refused and
/// marked ended (#9212 rule 6); a protocol-2 one takes its own directory,
/// ledger and lines.
///
/// # Errors
/// Fails on a forge or file error, a transcript not found, a closed epic, a
/// panel that can't review, a reviewer with no price, a live loop of the
/// epic, or a version-58 loop still running; refuses
/// `LARCH_IMPLEMENT_EPIC_PROTOCOL=1` and a `--limit` that is no number of
/// steps.
pub fn start_loop(
    site: &LoopPlace,
    given: Option<&Path>,
    transcript: &dyn Fn() -> Result<PathBuf, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    stops: &dyn Stops,
    probe: &dyn Fn() -> Result<Vec<ReviewerProbe>, String>,
) -> Result<Vec<String>, String> {
    let running = Identity::read(Some(site.root), &Release::built()).version;
    protocol_setting(lookup, &running)?;
    let limit = site.limit.map(parse_count).transpose()?;
    // The loop's paths are real, as the run's are; nothing is created yet.
    let scratch = super::real_path(site.scratch)?;
    let site = &LoopPlace {
        scratch: &scratch,
        ..*site
    };
    let (open, body) = with_forge(site.epic, async |forge, _| {
        forge
            .read_epic(site.epic)
            .await
            .map(|view| (view.open, view.body))
            .map_err(|error| error.to_string())
    })?;
    let host = epic_host(site.epic)?;
    let two_dir = ledger::v2_loop_dir(site.scratch, &host, site.epic);
    let kept = installation::Start {
        epic: site.epic,
        root: site.root,
        dir: &two_dir,
        given,
        limit,
        body: &body,
    };
    let located = ledger::locate(site.scratch, &host, site.epic).map_err(|why| {
        let own = read(&two_dir, "epic").trim() == site.epic;
        if own && two_dir.join(INSTALLATION_FILE).exists() {
            installation::damaged(&kept, &why)
        } else {
            why
        }
    })?;
    match located {
        Located::One(dir) => Err(end_v58(&dir, site.epic, &running)?),
        Located::Two { dir, new_loop } => {
            if !open {
                return Err(format!("{} is closed: there is no run to start", site.epic));
            }
            // Every reader of the state or plan block puts the parts back.
            let body = with_forge(site.epic, async |forge, _| {
                blocks::parts::unfold(forge, site.epic, &body).await
            })?;
            let kept = installation::Start {
                body: &body,
                ..kept
            };
            let (pin, taken) = match installation::admit_loop(&kept, &|| comments(site.epic))? {
                Admitted::Here(pin, taken) => (pin, taken),
                Admitted::There(root) => {
                    return Ok(vec![format!(
                        "installation\t{}\t{}",
                        root.display(),
                        root.join("skills/implement-epic/SKILL.md").display()
                    )]);
                }
            };
            let two = Two {
                pin: &pin,
                dir: &dir,
                new_loop,
                key: &loop_key(&host, site.epic),
                body: &body,
                limit,
            };
            let mut lines = start_two(site, &two, given, transcript, lookup, pace, stops, probe)?;
            if let Some(taken) = taken {
                let at = lines.iter().position(|line| line.starts_with("skill\t"));
                lines.insert(at.map_or(lines.len(), |at| at + 1), taken);
            }
            Ok(lines)
        }
    }
}

/// The comments of `epic`.
fn comments(epic: &str) -> Result<Vec<larch_core::implement_epic::forge::Comment>, String> {
    with_forge(epic, async |forge, _| session_comments(forge, epic).await)
}

/// A protocol-2 loop located: its directory, whether this start begins it,
/// the epic's key, and the epic's description as read.
struct Two<'a> {
    /// The installation the loop keeps.
    pin: &'a larch_core::implement_epic::installation::Installation,
    dir: &'a Path,
    new_loop: bool,
    key: &'a str,
    body: &'a str,
    /// `--limit <n>`: a new limited run starts at this session.
    limit: Option<usize>,
}

/// Protocol 2's `loop-start` once its loop is found. Its session brief,
/// transcript, prices and panel are checked before anything is written; the
/// loop's lock is taken, under the epic's write lock, before a session is
/// issued, and put back when the start fails or is stopped before its prompt.
#[expect(
    clippy::too_many_arguments,
    reason = "each input is one part of the loop's start"
)]
fn start_two(
    site: &LoopPlace,
    two: &Two,
    given: Option<&Path>,
    transcript: &dyn Fn() -> Result<PathBuf, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    stops: &dyn Stops,
    probe: &dyn Fn() -> Result<Vec<ReviewerProbe>, String>,
) -> Result<Vec<String>, String> {
    let template = read_template(&session_template(site.root)?, site.root)?;
    let transcript = transcript()?;
    let settings = Settings::from_lookup(lookup)?;
    let prices = price_table(&settings)?;
    let probes = probe()?;
    let panel = ledger::admit(&probes, two.new_loop)?;
    ledger::check_priced(&probes, &prices, settings.prices.as_deref())?;
    let processes = SystemProcesses::new();
    let own = loop_process(lookup, &processes)?;
    let locks = epic_locks(site.epic, site.scratch, lookup)?;
    stops.watch()?;
    let taken = take_loop(
        pace,
        &locks,
        &LoopStart {
            epic: site.epic,
            dir: two.dir,
            own,
            processes: &processes,
            stopped: &|| stops.stopped(),
        },
    )?;
    let result = (|| {
        installation::keep(two.dir, site.epic, two.pin)?;
        // The first start of a new loop moves protocol-1 records to
        // protocol 2 (#9141) before its session's prompt is written.
        let migrated = if two.new_loop && needs_migration(two.body)? {
            let request = MigrationRequest {
                epic: site.epic,
                scratch: site.scratch,
                loop_dir: two.dir,
                dry_run: false,
                answer: None,
            };
            Some(run_migration(pace, &locks, &request)?)
        } else {
            None
        };
        let body = migrated
            .as_ref()
            .map_or(two.body, |done| done.body.as_str());
        let comments = comments(site.epic)?;
        let mut lines = ledger::start_session(
            &SessionStart {
                dir: two.dir,
                epic: site.epic,
                key: two.key,
                new_loop: two.new_loop,
                scratch: site.scratch,
                body,
                comments: &comments,
                given,
                transcript: &transcript,
                template: &template,
                panel,
                skill: &|first| skill_line(site, two.dir, body, first),
                keep: &|id| installation::keep_id(site.epic, id, two.pin),
                stopped: &|| stops.stopped(),
                limit: two.limit,
            },
            pace,
            &locks,
        )?;
        if let Some(done) = &migrated {
            let mut printed = vec![done.summary()];
            printed.extend(done.warnings());
            lines.splice(1..1, printed);
        }
        Ok(lines)
    })();
    if result.is_err() {
        taken.put_back(pace)?;
    }
    result
}

/// Mark the version-58 loop in `dir` ended (#9212 rule 6), for the larch
/// `version` that removed protocol 1: its `ended` file, so the next start
/// of `epic` is a new loop. What `loop-start` refuses with.
///
/// # Errors
/// Fails when the `ended` file can't be written.
fn end_v58(dir: &Path, epic: &str, version: &str) -> Result<String, String> {
    let now = larch_core::implement_epic::utc_seconds(jiff::Timestamp::now().as_second());
    write_atomic(&dir.join(ENDED_FILE), &format!("refused {version} {now}\n"))?;
    Ok(protocol_1_loop_removed(version, epic))
}

/// What version 58's `loop-start` did after reading the epic, kept for the
/// tests that make a version-58 loop as it was left.
///
/// # Errors
/// Fails on a file error or a template that does not fill.
#[cfg(test)]
pub fn prepare(
    dir: &Path,
    epic: &str,
    given: Option<&Path>,
    steps: &str,
    template: &str,
    scratch: &Path,
) -> Result<Vec<String>, String> {
    let last = sessions(dir);
    let session = last + 1;
    let continuation = match given {
        Some(path) if last == 0 => path.display().to_string(),
        _ => {
            let next = read(dir, "next-continuation").trim().to_owned();
            if next.is_empty() {
                "epic".to_owned()
            } else {
                next
            }
        }
    };
    let answers = take_answers(dir, session)?;
    let previous = read(dir, &format!("session-{last}.md"));
    let spend = ["spend ", "finished ", "started "]
        .iter()
        .map(|prefix| {
            previous
                .lines()
                .find_map(|line| line.trim().strip_prefix(prefix))
                .and_then(|rest| rest.split_whitespace().last())
                .unwrap_or("-")
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let handback = dir.join(format!("session-{session}.md"));
    let values: std::collections::BTreeMap<String, String> = [
        ("epic", epic.to_owned()),
        ("session", session.to_string()),
        ("loop", dir.display().to_string()),
        ("scratch", scratch.display().to_string()),
        ("continuation", continuation.clone()),
        ("answers", answers.clone()),
        ("handback", handback.display().to_string()),
    ]
    .into_iter()
    .filter(|(key, _)| template.contains(&format!("{{{{{key}}}}}")))
    .map(|(key, value)| (key.to_owned(), value))
    .collect();
    let filled = brief::fill(template, &values, &[])?;
    let brief_path = dir.join(format!("session-{session}-brief.md"));
    write_atomic(&brief_path, &filled)?;
    let mut recorded = read(dir, "sessions");
    let _ = writeln!(recorded, "{session}");
    write_atomic(&dir.join("sessions"), &recorded)?;
    Ok(vec![
        format!("loop {}", dir.display()),
        format!("session {session}"),
        format!("continuation {continuation}"),
        format!("answers {answers}"),
        steps.to_owned(),
        format!("spend {spend}"),
        format!("description session {session}"),
        format!(
            "prompt {}",
            brief::prompt_line(&brief_path.display().to_string())
        ),
    ])
}

/// Move the operator's `answers.md` to `answers-<session>.md`, as version 58
/// did, for the tests that make its loops.
///
/// # Errors
/// Fails when the file can't be moved.
#[cfg(test)]
pub fn take_answers(dir: &Path, session: u32) -> Result<String, String> {
    if !dir.join("answers.md").is_file() {
        return Ok("none".to_owned());
    }
    let path = dir.join(format!("answers-{session}.md"));
    fs::rename(dir.join("answers.md"), &path).map_err(|error| error.to_string())?;
    Ok(path.display().to_string())
}

/// Read the latest session's hand-back and decide the loop's next move.
///
/// # Errors
/// Fails on a file error.
pub fn conclude(dir: &Path) -> Result<Vec<String>, String> {
    conclude_checked(dir, None)
}

/// Refuse a `done` of a protocol-2 loop with no `sessions.tsv` whose run is
/// not session `n`'s, or is not one `finish` completed (#9777), by what a run
/// of that age has: its `epic` and `session` files, its state and its summary.
fn check_old_done(epic: &str, n: u32, handback: &SessionHandback) -> Result<(), String> {
    let run = Path::new(&handback.run);
    let session = read(run, "session");
    if read(run, "epic").trim() != epic
        || session.split_whitespace().next() != Some(n.to_string().as_str())
    {
        return Err(format!("run {} is not session {n}'s", run.display()));
    }
    let summary = handback.summary.clone().unwrap_or_default();
    ledger::check_finished(run, Path::new(&summary))
}

/// [`conclude`], a `done` checked as protocol 2 does when `epic_now`, which
/// reads the epic, is given.
fn conclude_checked(
    dir: &Path,
    epic_now: Option<ledger::EpicNow<'_>>,
) -> Result<Vec<String>, String> {
    let epic = read(dir, "epic").trim().to_owned();
    let session = sessions(dir);
    let text = read(dir, &format!("session-{session}.md"));
    let mut parsed = if text.trim().is_empty() {
        Err("the hand-back is missing".to_owned())
    } else {
        parse_session(&text, session)
    };
    if let (Some(epic_now), Ok(handback)) = (epic_now, &parsed)
        && handback.verdict == SessionVerdict::Done
    {
        let checked = match check_old_done(&epic, session, handback) {
            Ok(()) => ledger::check_closed(Path::new(&handback.run), &epic_now(&epic)?),
            refused => refused,
        };
        if let Err(why) = checked {
            parsed = Err(why);
        }
    }
    let previous_broken = dir.join("broken").exists();
    let waiting = parsed.as_ref().ok().map_or_default(|handback| {
        let run = Path::new(&handback.run);
        let protocol = parse_protocol(&read(run, "protocol")).unwrap_or(1);
        parse_waiting_for(&read(run, "waiting.tsv"), protocol).unwrap_or_default()
    });
    let summary = parsed
        .as_ref()
        .ok()
        .and_then(|handback| handback.summary.clone())
        .map(|path| read(Path::new(""), &path));
    let continuation = parsed
        .as_ref()
        .ok()
        .and_then(|handback| handback.continuation.clone());
    let end = decide_end(parsed, previous_broken, &waiting);
    match &end {
        End::Broken(_) => {
            write_atomic(&dir.join("broken"), "\n")?;
            write_atomic(&dir.join("next-continuation"), "epic\n")?;
        }
        End::Start(next) => {
            let _ = fs::remove_file(dir.join("broken"));
            write_atomic(&dir.join("next-continuation"), &format!("{next}\n"))?;
        }
        End::Ask { .. } => {
            let _ = fs::remove_file(dir.join("broken"));
            let mut asked = String::new();
            for row in waiting
                .iter()
                .filter(|row| row.kind == WaitingKind::Question)
            {
                let _ = writeln!(
                    asked,
                    "{}\t{}\t{}",
                    row.reference,
                    row.holds.join(","),
                    row.why
                );
            }
            write_atomic(&dir.join("asked.tsv"), &asked)?;
            write_atomic(
                &dir.join("next-continuation"),
                &format!("{}\n", continuation.unwrap_or_else(|| "epic".to_owned())),
            )?;
        }
        _ => {
            let _ = fs::remove_file(dir.join("broken"));
            write_atomic(&dir.join("next-continuation"), "epic\n")?;
        }
    }
    Ok(end_lines(&end, &epic, summary.as_deref()))
}

pub fn end(args: &LoopEndArgs) -> Verb {
    let lookup = |name: &str| super::bindings::env(name);
    end_printed(&args.dir, &lookup, &Pace::real(), args.cancel).map(Outcome::ok)
}

/// What `loop-end` prints: the lines of [`end_loop_as`], then the `terminal`
/// line of an end that closes the invocation (#9795).
///
/// # Errors
/// As [`end_loop_as`].
pub fn end_printed(
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    cancel: bool,
) -> Result<Vec<String>, String> {
    let (mut lines, terminal) = end_loop_as(dir, lookup, pace, cancel)?;
    lines.extend(terminal.map(Terminal::line));
    Ok(lines)
}

/// The lines of [`end_loop_as`] without the operator's cancellation.
#[cfg(test)]
pub fn end_loop(
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    end_loop_as(dir, lookup, pace, false).map(|(lines, _)| lines)
}

/// `loop-end` (section 7, The loop driver). Under protocol 2 every end but `start` lets go
/// of the loop's lock when it holds this loop's process, and names how the
/// invocation ended (#9795). `cancel` is the operator's cancellation.
///
/// # Errors
/// Fails on a file error, or when the lock can't be let go.
fn end_loop_as(
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    cancel: bool,
) -> Result<(Vec<String>, Option<Terminal>), String> {
    let pinned = read(dir, "protocol");
    if pinned.strip_suffix('\n').unwrap_or(&pinned) != "2" {
        return Ok((conclude(dir)?, None));
    }
    let epic = read(dir, "epic").trim().to_owned();
    let locks = epic_locks(&epic, dir, lookup)?;
    let own = loop_process(lookup, &SystemProcesses::new())?;
    // A trial loop of protocol 2 started before #9157 keeps no `sessions.tsv`.
    let (lines, terminal) = if dir.join(ledger::LEDGER).exists() {
        let root = lookup("CLAUDE_PLUGIN_ROOT");
        ledger::conclude(dir, &ledger::read_epic, pace, root.as_deref(), cancel)?
    } else {
        let lines = conclude_checked(dir, Some(&ledger::read_epic))?;
        let terminal = Terminal::of(&lines, lines[0].starts_with("ask"));
        (lines, terminal)
    };
    // What `scripts/larch.sh`, which reads no ledger for it, tells an
    // operator to resume a refused run with.
    let file = dir.join("resume");
    let text = super::allowance::kept_command(&epic, &lines);
    // The verdict is in the ledger: the lines are printed and the lock is let
    // go of all the same, and no earlier stop's command stays.
    if let Err(why) = write_atomic(&file, &text) {
        let _ = fs::remove_file(&file);
        eprintln!("{why}: keep the resume line of this loop-end");
    }
    let goes_on = lines
        .first()
        .and_then(|line| line.split_whitespace().next())
        == Some("start");
    if !goes_on {
        release_loop(pace, &locks, &epic, own)?;
    }
    Ok((lines, terminal))
}

/// Record one answer verbatim: under protocol 2's ledger (#9159), with the
/// question it answers (see `operator_answers.rs`); else as version 58 did.
///
/// # Errors
/// Refuses a ref that was not asked, an answer that none of `inputs`, the
/// host's operator inputs, gives, `grant` outside protocol 2, and an
/// `answers.md` that is there but can't be read.
pub fn record_answer_from(
    dir: &Path,
    reference: &str,
    answer: &str,
    grant: Option<&str>,
    inputs: &[Input],
    pace: &Pace,
) -> Result<Vec<String>, String> {
    let pinned = read(dir, "protocol");
    if pinned.strip_suffix('\n').unwrap_or(&pinned) == "2" && dir.join(ledger::LEDGER).exists() {
        return super::operator_answers::record(dir, reference, answer, grant, inputs, pace);
    }
    if grant.is_some() {
        return Err("--grant answers a lift question, which only protocol 2 asks".to_owned());
    }
    let asked = read(dir, "asked.tsv");
    if !asked
        .lines()
        .any(|line| line.split('\t').next() == Some(reference))
    {
        return Err(format!("`{reference}` was not asked"));
    }
    answering(inputs, reference, answer, None, |_| true)?;
    let path = dir.join("answers.md");
    let mut answers = super::granting::read_ledger(&path)?;
    answers.push_str(&answer_entry(reference, answer));
    write_atomic(&path, &answers)?;
    Ok(vec![format!("answered {reference}")])
}

/// [`record_answer_from`] with the operator's `answer` given in this host.
#[cfg(test)]
pub fn record_answer(
    dir: &Path,
    reference: &str,
    answer: &str,
    grant: Option<&str>,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    let inputs = super::origins::answered_here(dir, reference, answer);
    record_answer_from(dir, reference, answer, grant, &inputs, pace)
}

pub fn answer(args: &LoopAnswerArgs) -> Verb {
    Ok(Outcome::ok(record_answer_from(
        &args.dir,
        &args.reference,
        &args.answer,
        args.grant.as_deref(),
        &super::origins::host_inputs()?,
        &Pace::real(),
    )?))
}
