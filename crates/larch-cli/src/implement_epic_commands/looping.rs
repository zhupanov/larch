//! The loop driver's helpers (section 19): `start`, `end`, and `answer`.
//!
//! The loop directory keeps what links sessions: each session's brief and
//! hand-back, the next continuation, the questions asked, and the answers.

use super::binding::{Pace, epic_host, is_gitlab};
use super::ledger::{self, Located, SessionStart};
use super::locks::{
    EpicLocks, LoopStart, Processes, SystemProcesses, find_loop_process, lock_dir, release_loop,
    take_loop,
};
use super::migrating::{Request as MigrationRequest, needs_migration, run_migration};
use super::{
    LoopAnswerArgs, LoopDirArgs, LoopStartArgs, Outcome, Verb,
    binding::{normalize_epic, with_forge},
    read_file,
    reviewers::{probe, read_pins},
    version::{Identity, Release, stale_check},
    watching::driver_transcript,
    write_atomic,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::implement_epic::{
    blocks, brief,
    forge::ForgeKind,
    ledger::loop_key,
    limit::parse_count,
    looping::{End, answer_entry, decide_end, end_lines, parse_session},
    panel_pins::ReviewerProbe,
    settings::{
        Settings, loop_pid_setting, parse_protocol, probe_limits, protocol_setting,
        reviewers_setting,
    },
    table::{WaitingKind, parse_waiting_for},
    version,
};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

fn sessions(dir: &Path) -> u32 {
    read(dir, "sessions")
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}

/// The session brief template the loop's protocol uses, under the plugin `root`.
///
/// # Errors
/// Refuses protocol 2 when the installed skill has no protocol-2 brief.
pub fn session_template(root: &Path, protocol: u8) -> Result<PathBuf, String> {
    let references = root.join("skills/implement-epic/references");
    if protocol == 1 {
        return Ok(references.join("session.md"));
    }
    let path = references.join("v2/session.md");
    if path.is_file() {
        Ok(path)
    } else {
        Err("protocol 2 has no session brief in this larch".to_owned())
    }
}

/// The session brief template at `path`. Under protocol 2, every
/// `${CLAUDE_PLUGIN_ROOT}` is replaced with the plugin `root`, since the
/// session agent's Bash has no such variable.
///
/// # Errors
/// Fails on a file error, or under protocol 2 a root a brief cannot quote.
pub fn read_template(path: &Path, protocol: u8, root: &Path) -> Result<String, String> {
    let template = read_file(path)?;
    if protocol != 2 {
        return Ok(template);
    }
    brief::fill_root(&template, root_text(root)?)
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

/// Decide the loop's protocol and find its session brief under the plugin
/// `root`, before anything else is written into `dir`.
///
/// A `protocol` file pins it; a loop directory with `sessions` but no
/// `protocol` file was made by version 58 and is protocol 1, left as it is;
/// a new loop takes the setting, written atomically only once its session
/// brief is found, so a refused start leaves no pin. The pin never changes.
///
/// # Errors
/// Refuses a `protocol` file holding anything but `1` or `2`, a malformed
/// setting, or protocol 2 with no session brief or a root a brief cannot hold.
#[cfg(test)]
pub fn pin_protocol(
    dir: &Path,
    root: &Path,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<(u8, PathBuf), String> {
    let (protocol, template, new) = decide_protocol(dir, root, lookup)?;
    if new {
        write_atomic(&dir.join("protocol"), &format!("{protocol}\n"))?;
    }
    Ok((protocol, template))
}

/// [`pin_protocol`]'s decision, writing nothing: the protocol, its session
/// brief, and whether the loop is new, so its pin is still to be written.
///
/// # Errors
/// As [`pin_protocol`].
pub fn decide_protocol(
    dir: &Path,
    root: &Path,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<(u8, PathBuf, bool), String> {
    let pin = dir.join("protocol");
    let (protocol, new) = if pin.exists() {
        let text = read(dir, "protocol");
        match text.strip_suffix('\n').unwrap_or(&text) {
            "1" => (1, false),
            "2" => (2, false),
            other => {
                return Err(format!(
                    "{}: `{other}` is not a protocol (1 or 2)",
                    pin.display()
                ));
            }
        }
    } else if dir.join("sessions").exists() {
        (1, false)
    } else {
        (protocol_setting(lookup)?, true)
    };
    let template = session_template(root, protocol)?;
    if protocol == 2 {
        root_text(root)?;
    }
    Ok((protocol, template, new))
}

/// `loop-start`'s `steps` line for the epic `body`: `steps none` only when
/// there is no state block.
///
/// # Errors
/// Fails with the state reader's message on a block it can't read.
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
    let lines = start_loop(
        &LoopPlace {
            scratch: &args.scratch,
            epic: &epic,
            root: Path::new(&root),
            workdir: &workdir,
            limit: args.limit.as_deref(),
            warn: &|line| eprintln!("{line}"),
        },
        args.continuation.as_deref(),
        &|| driver_transcript(args.transcript.as_deref()),
        &lookup,
        &Pace::real(),
        &Signals,
        &|| {
            probe(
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
    /// Where a warning line goes: stderr for the verb.
    pub warn: &'a dyn Fn(&str),
}

/// The warning `loop-start` prints on stderr when a new loop is pinned to
/// protocol 1, which only `LARCH_IMPLEMENT_EPIC_PROTOCOL=1` asks for (#9211).
pub const PROTOCOL_1_WARNING: &str = "protocol 1 is removed in the next release";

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

/// `loop-start` (section 19). It reads the epic, then finds the loop this
/// start belongs to (#9157): a protocol-1 loop keeps version 58's directory
/// and lines; a protocol-2 one takes its own directory, ledger and lines.
///
/// # Errors
/// Fails on a forge or file error, a transcript not found, a closed epic, a
/// panel that can't review, or a live loop of the epic; refuses a `--limit`
/// that is no number of steps, or one under protocol 1.
pub fn start_loop(
    site: &LoopPlace,
    given: Option<&Path>,
    transcript: &dyn Fn() -> Result<PathBuf, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    stops: &dyn Stops,
    probe: &dyn Fn() -> Result<Vec<ReviewerProbe>, String>,
) -> Result<Vec<String>, String> {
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
    match ledger::locate(site.scratch, &host, site.epic, &body, lookup)? {
        Located::One(_) if limit.is_some() => Err("--limit needs protocol 2".to_owned()),
        Located::One(dir) => {
            let (protocol, template_path, new) = decide_protocol(&dir, site.root, lookup)?;
            debug_assert_eq!(protocol, 1, "protocol 2 has its own directory");
            begin(site, &dir, new, &template_path, given, stops)
        }
        Located::Two { dir, new_loop } => {
            if !open {
                return Err(format!("{} is closed: there is no run to start", site.epic));
            }
            // Every reader of the state or plan block puts the parts back.
            let body = with_forge(site.epic, async |forge, _| {
                blocks::parts::unfold(forge, site.epic, &body).await
            })?;
            let two = Two {
                dir: &dir,
                new_loop,
                key: &loop_key(&host, site.epic),
                body: &body,
                limit,
            };
            start_two(site, &two, given, transcript, lookup, pace, stops, probe)
        }
    }
}

/// A protocol-2 loop located: its directory, whether this start begins it,
/// the epic's key, and the epic's description as read.
struct Two<'a> {
    dir: &'a Path,
    new_loop: bool,
    key: &'a str,
    body: &'a str,
    /// `--limit <n>`: a new limited run starts at this session.
    limit: Option<usize>,
}

/// Protocol 2's `loop-start` once its loop is found. Its session brief,
/// transcript and panel are checked before anything is written; the loop's
/// lock is taken, under the epic's write lock, before a session is issued,
/// and put back when the start fails or is stopped before its prompt.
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
    let template = read_template(&session_template(site.root, 2)?, 2, site.root)?;
    let transcript = transcript()?;
    let panel = ledger::admit(&probe()?, two.new_loop)?;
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
        let comments = with_forge(site.epic, async |forge, _| {
            forge
                .comments(site.epic)
                .await
                .map_err(|error| error.to_string())
        })?;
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

/// Protocol 1's `loop-start` once its loop is found: version 58's lines.
fn begin(
    site: &LoopPlace,
    dir: &Path,
    new: bool,
    template_path: &Path,
    given: Option<&Path>,
    stops: &dyn Stops,
) -> Result<Vec<String>, String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if new {
        write_atomic(&dir.join("protocol"), "1\n")?;
        (site.warn)(PROTOCOL_1_WARNING);
    }
    write_atomic(&dir.join("epic"), &format!("{}\n", site.epic))?;
    let counts = with_forge(site.epic, async |forge, _| {
        let view = forge
            .read_epic(site.epic)
            .await
            .map_err(|error| error.to_string())?;
        steps_line(&view.body, 1)
    })?;
    let template = read_template(template_path, 1, site.root)?;
    let lines = prepare(dir, site.epic, given, &counts, &template, site.scratch)?;
    if stops.stopped() {
        return Err("stopped before printing the prompt".to_owned());
    }
    Ok(lines)
}

/// Everything protocol 1's `start` does after reading the epic.
///
/// # Errors
/// Fails on a file error or a template that does not fill.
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
    let values: BTreeMap<String, String> = [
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

/// Move the operator's `answers.md` to `answers-<session>.md` for the
/// session's brief: its path, or `none` without one.
///
/// # Errors
/// Fails when the file can't be moved.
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
    let epic = read(dir, "epic").trim().to_owned();
    let session = sessions(dir);
    let text = read(dir, &format!("session-{session}.md"));
    let parsed = if text.trim().is_empty() {
        Err("the hand-back is missing".to_owned())
    } else {
        parse_session(&text, session)
    };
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

pub fn end(args: &LoopDirArgs) -> Verb {
    let lookup = |name: &str| super::bindings::env(name);
    Ok(Outcome::ok(end_loop(&args.dir, &lookup, &Pace::real())?))
}

/// `loop-end` (section 19). Under protocol 2 every end but `start` lets go
/// of the loop's lock when it holds this loop's process.
///
/// # Errors
/// Fails on a file error, or when the lock can't be let go.
pub fn end_loop(
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    let pinned = read(dir, "protocol");
    if pinned.strip_suffix('\n').unwrap_or(&pinned) != "2" {
        return conclude(dir);
    }
    let epic = read(dir, "epic").trim().to_owned();
    let locks = epic_locks(&epic, dir, lookup)?;
    let own = loop_process(lookup, &SystemProcesses::new())?;
    // A trial loop of protocol 2 started before #9157 keeps no `sessions.tsv`.
    let lines = if dir.join(ledger::LEDGER).exists() {
        let root = lookup("CLAUDE_PLUGIN_ROOT");
        ledger::conclude(dir, &ledger::read_body, pace, root.as_deref())?
    } else {
        conclude(dir)?
    };
    let goes_on = lines
        .first()
        .and_then(|line| line.split_whitespace().next())
        == Some("start");
    if !goes_on {
        release_loop(pace, &locks, &epic, own)?;
    }
    Ok(lines)
}

/// Record one answer verbatim: under protocol 2's ledger (#9159), with the
/// question it answers (see `operator_answers.rs`); else as version 58 did.
///
/// # Errors
/// Refuses a ref that was not asked, `grant` outside protocol 2, and an
/// `answers.md` that is there but can't be read.
pub fn record_answer(
    dir: &Path,
    reference: &str,
    answer: &str,
    grant: Option<&str>,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    let pinned = read(dir, "protocol");
    if pinned.strip_suffix('\n').unwrap_or(&pinned) == "2" && dir.join(ledger::LEDGER).exists() {
        return super::operator_answers::record(dir, reference, answer, grant, pace);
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
    let path = dir.join("answers.md");
    let mut answers = super::granting::read_ledger(&path)?;
    answers.push_str(&answer_entry(reference, answer));
    write_atomic(&path, &answers)?;
    Ok(vec![format!("answered {reference}")])
}

pub fn answer(args: &LoopAnswerArgs) -> Verb {
    Ok(Outcome::ok(record_answer(
        &args.dir,
        &args.reference,
        &args.answer,
        args.grant.as_deref(),
        &Pace::real(),
    )?))
}
