//! The watcher (section 3, Waiting without turns), context measurement (section 1, Context limits), and pricing
//! with the tripwire (section 3, Cost accounting and the tripwire), all read from Claude Code transcripts.

use super::{
    ContextArgs, JobWaitArgs, Outcome, PriceArgs, Run, TripwireArgs, Verb, WatchArgs,
    binding::Pace,
    bindings::{env as env_var, read_binding},
};
use larch_core::implement_epic::{
    bindings::transcript_id,
    brief::prompted_brief,
    cost::{
        AgentFile, AgentRow, CARRIED_FILE, CARRIED_PARTIAL_FILE, LOOP_AGENT, Members, Pricing,
        StepInputs, Trip, TripInputs, TripLine, add_loop_line, agent_id, check_priced, cli,
        kept_trip, kept_trip_figure, kept_trip_record, measure, measure_tiered, owner_reading,
        owner_step, parse_carried, parse_trip_line, prices::PriceTable, read_agents_in, rejudge,
        render_agents, session_kept, session_root, step_tripwire, tripwire, unpriced_trip_line,
    },
    is_token,
    origins::text_of,
    records::{CostRow, parse_costs},
    settings::{
        Settings, TRIPWIRE_CENTS, V58_TRIPWIRE_CENTS, context_tiers, dollars, parse_dollars,
    },
    table::{StepKind, one_line, parse_list},
    timeline::{self, Context},
    utc_now,
    watch::{Event, Owner, look},
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Exit codes of the watcher and pricing.
pub const EXIT_TRIPWIRE: u8 = 3;
pub const EXIT_UNPRICED: u8 = 4;
pub const EXIT_LATE: u8 = 5;

fn mtime(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    i64::try_from(modified.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
}

/// The Claude Code project key of a working directory.
#[must_use]
pub fn project_key(cwd: &Path) -> String {
    cwd.display()
        .to_string()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect()
}

/// An agent's `.meta.json`, `Null` when it cannot be read.
fn meta_of(meta: &Path) -> Value {
    fs::read_to_string(meta)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

fn description_of(meta: &Path) -> (String, Option<String>) {
    let value = meta_of(meta);
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    (text("description").unwrap_or_default(), text("toolUseId"))
}

/// Protocol 1: the session directory whose `subagents/` holds an agent
/// described `description`, the newest under the current project.
fn find_newest(description: &str) -> Result<PathBuf, String> {
    let home = env_var("HOME").ok_or_else(|| "HOME is unset".to_owned())?;
    let cwd = env::current_dir().map_err(|error| error.to_string())?;
    let project = Path::new(&home)
        .join(".claude/projects")
        .join(project_key(&cwd));
    let mut best: Option<(i64, PathBuf)> = None;
    for entry in fs::read_dir(&project)
        .map_err(|error| format!("{}: {error}", project.display()))?
        .flatten()
    {
        let subagents = entry.path().join("subagents");
        let Ok(agents) = fs::read_dir(&subagents) else {
            continue;
        };
        let matches = agents.flatten().any(|agent| {
            let path = agent.path();
            path.extension().is_some_and(|ext| ext == "json")
                && description_of(&path).0 == description
        });
        let time = mtime(&subagents).unwrap_or(0);
        if matches && best.as_ref().is_none_or(|(best, _)| time > *best) {
            best = Some((time, entry.path()));
        }
    }
    best.map(|(_, path)| path)
        .ok_or_else(|| format!("no transcripts hold an agent described `{description}`"))
}

/// The Claude Code configuration directory: `CLAUDE_CONFIG_DIR` when set and
/// non-empty, else `$HOME/.claude`.
fn config_dir() -> Result<PathBuf, String> {
    if let Some(dir) = env_var("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let home = env_var("HOME")
        .filter(|home| !home.is_empty())
        .ok_or_else(|| "HOME is unset".to_owned())?;
    Ok(Path::new(&home).join(".claude"))
}

/// Why [`checked_transcript`] accepts no transcript at a path.
#[derive(Debug)]
pub enum BadTranscript {
    Unreadable(std::io::Error),
    Link,
    NotAFile,
    Name,
    Outside,
}

impl std::fmt::Display for BadTranscript {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable(error) => write!(formatter, "is unreadable: {error}"),
            Self::Link => {
                formatter.write_str("is a symbolic link; a transcript must be a regular file")
            }
            Self::NotAFile => formatter.write_str("is not a regular file"),
            Self::Name => formatter.write_str("is not named <id>.jsonl"),
            Self::Outside => formatter.write_str("lies outside the transcript root"),
        }
    }
}

/// The transcript root, `<config>/projects`.
///
/// # Errors
/// Fails with neither `CLAUDE_CONFIG_DIR` nor `HOME` set.
pub fn transcript_root() -> Result<PathBuf, String> {
    Ok(config_dir()?.join("projects"))
}

/// Accept a transcript path only when it is a regular file, not a symbolic
/// link, named `<id>.jsonl`, and lies beneath `root` once `..` and links in
/// its directories are resolved. The path, resolved.
///
/// # Errors
/// Says which rule the path broke, and names no path.
pub fn checked_transcript(path: &Path, root: &Path) -> Result<PathBuf, BadTranscript> {
    let meta = fs::symlink_metadata(path).map_err(BadTranscript::Unreadable)?;
    if meta.file_type().is_symlink() {
        return Err(BadTranscript::Link);
    }
    if !meta.is_file() {
        return Err(BadTranscript::NotAFile);
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| transcript_id(name).is_some())
        .ok_or(BadTranscript::Name)?;
    let root = fs::canonicalize(root).map_err(|_| BadTranscript::Outside)?;
    let parent = path
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
        .filter(|parent| parent.starts_with(&root) && *parent != root)
        .ok_or(BadTranscript::Outside)?;
    Ok(parent.join(name))
}

/// [`checked_transcript`] under [`transcript_root`].
///
/// # Errors
/// Names the path and the rule it broke.
pub fn check_transcript(path: &Path) -> Result<PathBuf, String> {
    let root = transcript_root()?;
    checked_transcript(path, &root).map_err(|why| {
        let root = match why {
            BadTranscript::Outside => format!(" {}", root.display()),
            _ => String::new(),
        };
        format!("the transcript {} {why}{root}", path.display())
    })
}

/// The loop driver's transcript: `given`, else the one Claude Code names by
/// `CLAUDE_CODE_SESSION_ID` under `<config>/projects/*/`, checked.
///
/// # Errors
/// Fails with no transcript to find, none or two matching, or a path that
/// breaks the rules of [`check_transcript`].
pub fn driver_transcript(given: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = given {
        return check_transcript(path);
    }
    let Some(id) = env_var("CLAUDE_CODE_SESSION_ID").filter(|id| !id.is_empty()) else {
        return Err(
            "no transcript named, and no CLAUDE_CODE_SESSION_ID to find it by: pass --transcript"
                .to_owned(),
        );
    };
    let projects = config_dir()?.join("projects");
    let pattern = projects.join("*").join(format!("{id}.jsonl"));
    if transcript_id(&format!("{id}.jsonl")).is_none() {
        return Err(format!("`{id}` is no Claude Code session id"));
    }
    let mut found: Vec<PathBuf> = fs::read_dir(&projects)
        .map_err(|error| format!("{}: {error}", pattern.display()))?
        .flatten()
        .map(|entry| entry.path().join(format!("{id}.jsonl")))
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .collect();
    found.sort();
    match found.as_slice() {
        [] => Err(format!("no transcript matches {}", pattern.display())),
        [one] => check_transcript(one),
        many => Err(format!(
            "{} transcripts match {}: {}",
            many.len(),
            pattern.display(),
            many.iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        )),
    }
}

/// A transcript's session directory: the path without `.jsonl`.
#[must_use]
pub fn session_dir_of(transcript: &Path) -> PathBuf {
    transcript.with_extension("")
}

/// Protocol 2: the run's own `transcript` file, else the session's binding.
///
/// # Errors
/// Fails when neither names a transcript or the path breaks the rules.
pub fn run_transcript(run: &Run) -> Result<PathBuf, String> {
    let written = run.read("transcript");
    if !written.trim().is_empty() {
        return check_transcript(Path::new(written.trim()));
    }
    let (_, key) = run.session();
    match read_binding(&key, &run.epic())? {
        Some(binding) => check_transcript(Path::new(&binding.transcript)),
        None => Err(
            "the transcript is unknown: the run has no transcript file and no binding names one"
                .to_owned(),
        ),
    }
}

/// The session directory to read: `given` as an explicit local override;
/// under protocol 2 the run's transcript; under protocol 1 the newest
/// directory under the current project holding an agent described
/// `description`.
///
/// # Errors
/// Fails when no transcripts can be found or a path breaks the rules.
pub fn find_transcripts(
    run: &Run,
    given: Option<&Path>,
    description: &str,
) -> Result<PathBuf, String> {
    if let Some(dir) = given {
        return Ok(dir.to_path_buf());
    }
    if run.protocol()? == 2 {
        return run_transcript(run).map(|path| session_dir_of(&path));
    }
    find_newest(description)
}

/// The `.meta.json` files of every agent under a session directory.
fn meta_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir.join("subagents")).map_or_default(|entries| {
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".meta.json"))
            })
            .collect()
    })
}

/// One agent under a session directory, as its `.meta.json` gives it.
struct AgentMeta {
    /// The file stem, `agent-<id>`.
    stem: String,
    id: String,
    description: String,
    parent: Option<String>,
    finished: Finished,
}

/// What an agent's `.meta.json` says of its call's end. Claude Code writes
/// no documented field for it: it adds `"finished": true` once the call has
/// ended and omits the key while it runs, so a key renamed or dropped looks
/// like a call still running (#9446).
#[derive(PartialEq, Eq)]
enum Finished {
    /// `"finished": true`.
    Ended,
    /// No `finished` key, or `false`.
    Unmarked,
    /// A `finished` value that is not a boolean, as written.
    Invalid(String),
}

impl Finished {
    fn of(meta: &Value) -> Self {
        match meta.get("finished") {
            Some(Value::Bool(true)) => Self::Ended,
            None | Some(Value::Bool(false)) => Self::Unmarked,
            Some(other) => Self::Invalid(other.to_string()),
        }
    }
}

/// How long an agent with no `"finished": true` may leave its `.meta.json`
/// and transcript unchanged before its end is reported unread rather than
/// read as running: a running agent writes its transcript at every request,
/// and an owner's or fixer's longest foreground call is 170 seconds (#9446).
const QUIET_SECONDS: i64 = 900;

/// Why the end of a fixer with no `"finished": true` is unread: a
/// `finished` value of another type, or the agent's files unchanged for
/// `QUIET_SECONDS` or more as of `now` (seconds since the epoch), which a
/// running agent never leaves them. `None` reads it as running (#9446).
fn unmarked_end(dir: &Path, meta: &AgentMeta, now: i64) -> Option<String> {
    let subagents = dir.join("subagents");
    let changed = [".meta.json", ".jsonl"]
        .iter()
        .filter_map(|suffix| mtime(&subagents.join(format!("{}{suffix}", meta.stem))))
        .max();
    match &meta.finished {
        Finished::Ended => None,
        Finished::Invalid(value) => Some(format!(
            "{}'s .meta.json has `\"finished\": {value}`, not true or false: Claude Code may have changed the key",
            meta.stem
        )),
        // The text is the same at every wait, so its note is logged once.
        Finished::Unmarked => changed
            .filter(|changed| now - changed >= QUIET_SECONDS)
            .map(|_| {
                format!(
                    "{}'s .meta.json has no `\"finished\": true`, yet its files are unchanged for {QUIET_SECONDS} s or more: Claude Code may have renamed or dropped the key, or the agent stopped without it",
                    meta.stem
                )
            }),
    }
}

/// An agent whose `.meta.json` cannot be read or parsed.
struct UnreadMeta {
    /// The file stem, `agent-<id>`.
    stem: String,
    id: String,
    /// The file and why it is unread.
    error: String,
}

/// Every agent's `.meta.json` under a session directory: those read, and
/// those that cannot be read or parsed, kept so that one unrelated broken
/// file leaves the rest readable (#9444).
///
/// # Errors
/// Names a `subagents/` directory that cannot be read.
fn agent_metas(dir: &Path) -> Result<(Vec<AgentMeta>, Vec<UnreadMeta>), String> {
    let subagents = dir.join("subagents");
    let entries =
        fs::read_dir(&subagents).map_err(|error| format!("{}: {error}", subagents.display()))?;
    let (mut metas, mut unread) = (Vec::new(), Vec::new());
    for entry in entries {
        let path = entry
            .map_err(|error| format!("{}: {error}", subagents.display()))?
            .path();
        let Some(stem) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".meta.json"))
        else {
            continue;
        };
        let parsed = fs::read_to_string(&path)
            .map_err(|error| error.to_string())
            .and_then(|text| {
                serde_json::from_str::<Value>(&text).map_err(|error| error.to_string())
            });
        let meta = match parsed {
            Ok(meta) => meta,
            Err(error) => {
                unread.push(UnreadMeta {
                    stem: stem.to_owned(),
                    id: agent_id(stem).to_owned(),
                    error: format!("{}: {error}", path.display()),
                });
                continue;
            }
        };
        let text = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_owned);
        metas.push(AgentMeta {
            stem: stem.to_owned(),
            id: agent_id(stem).to_owned(),
            description: text("description").unwrap_or_default(),
            parent: text("parentAgentId").map(|parent| agent_id(&parent).to_owned()),
            finished: Finished::of(&meta),
        });
    }
    Ok((metas, unread))
}

/// The time of the first timed entry of the transcript `<stem>.jsonl` under
/// a session directory's `subagents/`.
///
/// # Errors
/// Says why the start is not known: `is unread` for a transcript that
/// cannot be opened or fails to read before its first timed entry, invalid
/// UTF-8 included, one naming the `timestamp` key for a transcript read
/// through with no entry holding it, which Claude Code documents no more
/// than its other keys (#9446), and ``` `<time>` is invalid``` for a first
/// time that is not an RFC 3339 timestamp, an empty one included (#9444).
fn started_at(dir: &Path, stem: &str) -> Result<jiff::Timestamp, String> {
    let file = fs::File::open(dir.join("subagents").join(format!("{stem}.jsonl")))
        .map_err(|_| "is unread".to_owned())?;
    let mut first = None;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|_| "is unread".to_owned())?;
        first = serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|entry| entry.get("timestamp")?.as_str().map(str::to_owned));
        if first.is_some() {
            break;
        }
    }
    let time = first.ok_or_else(|| {
        "is unknown: its transcript has no entry with a `timestamp` key, which Claude Code may have renamed or dropped".to_owned()
    })?;
    time.parse::<jiff::Timestamp>()
        .map_err(|_| format!("`{time}` is invalid"))
}

/// The newest agent described `wanted`: the only one, else the one whose
/// transcript started last.
///
/// # Errors
/// Names a directory with no such agent, and one with several whose order
/// cannot be established, a start unread, invalid or tied: the lineage is
/// then uncertain (#9444).
fn newest_described<'a>(
    dir: &Path,
    metas: &'a [AgentMeta],
    wanted: &str,
) -> Result<&'a AgentMeta, String> {
    let matching: Vec<&AgentMeta> = metas
        .iter()
        .filter(|meta| meta.description == wanted)
        .collect();
    match matching.as_slice() {
        [] => Err(format!(
            "{} holds no agent described `{wanted}`",
            dir.display()
        )),
        [only] => Ok(only),
        _ => {
            let mut timed = Vec::new();
            for meta in matching {
                let started = started_at(dir, &meta.stem).map_err(|why| {
                    format!(
                        "{} holds several agents described `{wanted}` and {}'s start {why}",
                        dir.display(),
                        meta.stem
                    )
                })?;
                timed.push((started, meta));
            }
            timed.sort_by_key(|(started, _)| std::cmp::Reverse(*started));
            if timed[0].0 == timed[1].0 {
                return Err(format!(
                    "{} holds several agents described `{wanted}` started at {}",
                    dir.display(),
                    timed[0].0
                ));
            }
            Ok(timed[0].1)
        }
    }
}

/// The descriptions of the agent `id` and of each agent that started it,
/// nearest first, as the session directory `dir` records them (#9734). A `<`
/// in one reads `_`, so that a joined chain gains no agent from it.
///
/// # Errors
/// Names an unreadable `subagents/`, or an agent of the chain it does not
/// hold or that has no description.
pub fn agent_origin(dir: &Path, id: &str) -> Result<Vec<String>, String> {
    let (metas, _) = agent_metas(dir)?;
    let mut chain = Vec::new();
    let mut next = Some(agent_id(id));
    while let Some(id) = next {
        let meta = metas
            .iter()
            .find(|meta| meta.id == id && !meta.description.is_empty())
            .filter(|_| chain.len() < metas.len())
            .ok_or_else(|| format!("{} gives no agent {id}", dir.display()))?;
        chain.push(one_line(&meta.description).replace('<', "_"));
        next = meta.parent.as_deref();
    }
    Ok(chain)
}

/// The brief file the host started the agent `id` with, read from the first
/// message of its transcript under the session directory `dir` (#9734).
pub fn agent_brief(dir: &Path, id: &str) -> Option<String> {
    let path = dir.join(format!("subagents/agent-{}.jsonl", agent_id(id)));
    let first = BufReader::new(fs::File::open(path).ok()?)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
        .find(|entry| entry["type"] == "user" && entry["isMeta"] != Value::Bool(true))?;
    let prompt = text_of(&first["message"]["content"])?;
    prompted_brief(&prompt).map(str::to_owned)
}

/// Whether the round's fixers described `description` have ended: at least
/// `briefs` of them, one a fixer brief, each `"finished": true` in its
/// `.meta.json`, and none running (#9444). Only the run's own lineage
/// counts: the fixers an owner of `step` started, `<step> own[ <k>]`, whose
/// starter is the newest agent described `session <session>`, so an earlier
/// session's or another run's fixer of the same description in the same
/// transcript decides nothing. An agent whose `.meta.json` cannot be read
/// decides nothing either when the readable ones settle the answer. Since
/// Claude Code documents no end field, a fixer of the lineage whose
/// `finished` value is not a boolean, or which shows no `"finished": true`
/// with its files unchanged for `QUIET_SECONDS`, has its end unread, so a
/// key renamed or dropped is named rather than read as a fixer running
/// (#9446).
///
/// # Errors
/// Names a `subagents/` directory that cannot be read, a transcript with no
/// such session agent, several whose order cannot be established, or no
/// owner of `step` under it, and an unread `.meta.json` that may be an agent
/// of the lineage: the starter of an owner of `step` that may be a newer
/// session agent, the starter of a running fixer described `description`,
/// or a missing fixer while fewer than `briefs` have ended, and a fixer of
/// the lineage with its end unmarked as above. The fixer's end is then
/// unread.
pub fn fixers_ended(
    dir: &Path,
    session: u32,
    step: &str,
    description: &str,
    briefs: usize,
) -> Result<bool, String> {
    let (metas, unread) = agent_metas(dir)?;
    let unread_errors = || {
        unread
            .iter()
            .map(|meta| meta.error.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    };
    // A reason the readable files leave the lineage unknown names the unread
    // ones too: one of them may be the agent sought.
    let uncertain = |why: String| {
        if unread.is_empty() {
            why
        } else {
            format!("{why}; {}", unread_errors())
        }
    };
    let unread_of = |id: Option<&str>| id.and_then(|id| unread.iter().find(|meta| meta.id == id));
    let wanted = format!("session {session}");
    let root = newest_described(dir, &metas, &wanted).map_err(uncertain)?;
    let step_owners = || {
        metas
            .iter()
            .filter(|meta| owner_step(&meta.description) == Some(step))
    };
    // An owner of `step` whose starter is unread was started by a session
    // agent that may be newer than `root`, unless it started before it.
    for owner in step_owners() {
        let Some(starter) = unread_of(owner.parent.as_deref()) else {
            continue;
        };
        let older = match (started_at(dir, &starter.stem), started_at(dir, &root.stem)) {
            (Ok(starter), Ok(root)) => starter < root,
            _ => false,
        };
        if !older {
            return Err(format!(
                "{} started owner {} of step {step}: {}",
                starter.stem, owner.stem, starter.error
            ));
        }
    }
    let owners: BTreeSet<&str> = step_owners()
        .filter(|meta| meta.parent.as_deref() == Some(root.id.as_str()))
        .map(|meta| meta.id.as_str())
        .collect();
    if owners.is_empty() {
        return Err(uncertain(format!(
            "{} holds no owner of step {step} that `{wanted}` started",
            dir.display()
        )));
    }
    let described = || metas.iter().filter(|meta| meta.description == description);
    let fixers: Vec<&AgentMeta> = described()
        .filter(|meta| {
            meta.parent
                .as_deref()
                .is_some_and(|parent| owners.contains(parent))
        })
        .collect();
    let now = jiff::Timestamp::now().as_second();
    // One fixer read as running keeps the round waiting; with none, an end
    // left unmarked is named.
    let unmarked: Vec<Option<String>> = fixers
        .iter()
        .filter(|meta| meta.finished != Finished::Ended)
        .map(|meta| unmarked_end(dir, meta, now))
        .collect();
    if unmarked.iter().any(Option::is_none) {
        return Ok(false);
    }
    if let Some(Some(why)) = unmarked.into_iter().next() {
        return Err(why);
    }
    // A running fixer whose starter is unread may be one of the lineage's.
    if let Some((fixer, starter)) = described()
        .filter(|meta| meta.finished != Finished::Ended)
        .find_map(|meta| unread_of(meta.parent.as_deref()).map(|starter| (meta, starter)))
    {
        return Err(format!(
            "{} started running fixer {}: {}",
            starter.stem, fixer.stem, starter.error
        ));
    }
    if fixers.len() >= briefs {
        return Ok(true);
    }
    // A fixer still missing may be an unread one.
    if unread.is_empty() {
        Ok(false)
    } else {
        Err(unread_errors())
    }
}

/// What the files of an agent say of its end.
pub enum AgentEnd {
    Ended,
    Running,
    /// They can't tell, and why.
    Unread(String),
}

/// A session agent, or an agent it or one of its own started.
pub struct SessionAgent {
    pub stem: String,
    /// Its description, then those of the agents above it, nearest first,
    /// without the session agent's unless it is that agent.
    pub chain: Vec<String>,
    /// When its transcript started, when it says.
    pub started: Option<jiff::Timestamp>,
    pub end: AgentEnd,
}

/// The agent described `session <session>` under the session directory `dir`
/// and every agent below it (#9777): none when the transcript is there and
/// shows no such agent. An agent whose `.meta.json` is unread or missing may
/// be any of them, and so may one with no end whose parent is unread or
/// missing, unless its transcript started before the session agent's.
///
/// # Errors
/// Names an unreadable `subagents/`, or a session agent that can't be found.
pub fn agents_of_session(dir: &Path, session: u32) -> Result<Vec<SessionAgent>, String> {
    if !dir.join("subagents").exists() && dir.with_extension("jsonl").is_file() {
        return Ok(Vec::new());
    }
    let (metas, mut unread) = agent_metas(dir)?;
    unread.extend(without_meta(dir, &metas, &unread));
    let wanted = format!("session {session}");
    if unread.is_empty() && !metas.iter().any(|meta| meta.description == wanted) {
        return Ok(Vec::new());
    }
    let root = newest_described(dir, &metas, &wanted)?;
    let started = |stem: &str| started_at(dir, stem).ok();
    let older = |stem: &str| {
        matches!(
            (started(stem), started(&root.stem)),
            (Some(own), Some(root)) if own < root
        )
    };
    let now = jiff::Timestamp::now().as_second();
    let mut agents = Vec::new();
    for meta in &metas {
        let mut chain = vec![meta.description.clone()];
        let mut at = meta;
        while at.id != root.id && chain.len() <= metas.len() {
            let Some(parent) = at
                .parent
                .as_ref()
                .and_then(|id| metas.iter().find(|meta| &meta.id == id))
            else {
                break;
            };
            at = parent;
            if at.id != root.id {
                chain.push(at.description.clone());
            }
        }
        if at.id != root.id {
            let lost = at
                .parent
                .as_ref()
                .filter(|id| !metas.iter().any(|meta| &meta.id == *id))
                .filter(|_| meta.finished != Finished::Ended && !older(&meta.stem));
            if let Some(parent) = lost {
                agents.push(SessionAgent {
                    started: started(&meta.stem),
                    stem: meta.stem.clone(),
                    chain,
                    end: AgentEnd::Unread(format!(
                        "has no end, and the agent {parent} above it has no readable .meta.json"
                    )),
                });
            }
            continue;
        }
        let end = if meta.finished == Finished::Ended {
            AgentEnd::Ended
        } else {
            unmarked_end(dir, meta, now).map_or(AgentEnd::Running, AgentEnd::Unread)
        };
        agents.push(SessionAgent {
            started: started(&meta.stem),
            stem: meta.stem.clone(),
            chain,
            end,
        });
    }
    for meta in unread {
        if !older(&meta.stem) {
            agents.push(SessionAgent {
                started: started(&meta.stem),
                stem: meta.stem,
                chain: vec!["an agent larch can't name".to_owned()],
                end: AgentEnd::Unread(meta.error),
            });
        }
    }
    Ok(agents)
}

/// Each agent under a session directory with a transcript and no `.meta.json`.
fn without_meta(dir: &Path, metas: &[AgentMeta], unread: &[UnreadMeta]) -> Vec<UnreadMeta> {
    super::file_names(&dir.join("subagents"))
        .iter()
        .filter_map(|name| name.strip_suffix(".jsonl"))
        .filter(|stem| stem.starts_with("agent-"))
        .filter(|stem| !metas.iter().any(|meta| meta.stem == *stem))
        .filter(|stem| !unread.iter().any(|meta| meta.stem == *stem))
        .map(|stem| UnreadMeta {
            stem: stem.to_owned(),
            id: agent_id(stem).to_owned(),
            error: "it has no .meta.json".to_owned(),
        })
        .collect()
}

/// The descriptions of every agent under a session directory, read from
/// their `.meta.json` files alone.
#[must_use]
pub fn agent_descriptions(dir: &Path) -> Vec<String> {
    meta_files(dir)
        .iter()
        .map(|path| description_of(path).0)
        .collect()
}

/// Read every agent's files under a session directory, plus the main
/// transcript as the loop driver (`id` `loop`), and name what can't be read
/// (#9526). An agent is found by its transcript or its `.meta.json` alone;
/// what one of the two leaves out is a gap of that agent.
#[must_use]
pub fn agent_files(dir: &Path) -> (Vec<AgentFile>, Vec<String>) {
    let mut files = Vec::new();
    let mut gaps = Vec::new();
    match fs::read(dir.with_extension("jsonl")) {
        Ok(bytes) => files.push(AgentFile {
            id: LOOP_AGENT.to_owned(),
            description: "loop driver".to_owned(),
            transcript: String::from_utf8_lossy(&bytes).into_owned(),
            ..AgentFile::default()
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => gaps.push(format!(
            "the loop driver's transcript is unread: {}",
            error.kind()
        )),
    }
    let mut stems = BTreeSet::new();
    match fs::read_dir(dir.join("subagents")) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let stem = name
                            .strip_suffix(".meta.json")
                            .or_else(|| name.strip_suffix(".jsonl"));
                        stems.extend(stem.map(str::to_owned));
                    }
                    Err(error) => gaps.push(format!(
                        "an agent's directory entry is unread: {}",
                        error.kind()
                    )),
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => gaps.push(format!("the agents' directory is unread: {}", error.kind())),
    }
    files.extend(stems.into_iter().map(|stem| agent_file(dir, stem)));
    (files, gaps)
}

/// One agent's files under a session directory; the gaps name no path.
fn agent_file(dir: &Path, stem: String) -> AgentFile {
    let at = |suffix: &str| dir.join("subagents").join(format!("{stem}{suffix}"));
    let mut gaps = Vec::new();
    let transcript = fs::read(at(".jsonl")).map_or_else(
        |error| {
            gaps.push(format!("its transcript is unread: {}", error.kind()));
            String::new()
        },
        |bytes| String::from_utf8_lossy(&bytes).into_owned(),
    );
    let meta = fs::read(at(".meta.json"))
        .map_err(|error| error.kind().to_string())
        .and_then(|bytes| {
            serde_json::from_slice::<Value>(&bytes).map_err(|_| "malformed".to_owned())
        });
    if let Err(why) = &meta {
        gaps.push(format!("its metadata is unread: {why}"));
    }
    let whole = meta.is_ok();
    let meta = meta.unwrap_or_default();
    let text = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_owned);
    let description = text("description");
    if whole && description.is_none() {
        gaps.push("its metadata has no description".to_owned());
    }
    AgentFile {
        unattributed: description.is_none(),
        // Its files' name stands in, so that a row or a gap names it.
        description: description.unwrap_or_else(|| stem.clone()),
        tool_use: text("toolUseId"),
        parent: text("parentAgentId"),
        transcript,
        gaps,
        id: stem,
    }
}

/// The agents an earlier checkpoint of the session `key` found, by its
/// binding; a binding that can't be read is a gap.
pub fn recorded_agents(key: &str, epic: &str, gaps: &mut Vec<String>) -> Vec<String> {
    let Ok(binding) = read_binding(key, epic) else {
        gaps.push("the session's record of its agents is unread".to_owned());
        return Vec::new();
    };
    binding.map_or_default(|binding| binding.agents)
}

/// A session's priced agents, the loop driver, and the session directory read.
pub struct SessionCosts {
    pub rows: Vec<AgentRow>,
    pub driver: Option<AgentRow>,
    pub dir: PathBuf,
    /// What may be missing that belongs to no one row.
    pub gaps: Vec<String>,
    /// The panel's calls under way, priced once they end.
    pub under_way: Vec<String>,
}

/// Protocol 2's `cli:` rows, what of them is missing, and the calls that are
/// still under way.
#[derive(Default)]
pub struct CliCosts {
    pub rows: Vec<AgentRow>,
    pub gaps: Vec<String>,
    pub under_way: Vec<String>,
}

/// The run's file of the rows its last pricing gave, so that the next keeps
/// what a transcript lost since no longer shows (#9526).
const PRICED_ROWS: &str = "priced-rows.tsv";

/// The rows the run's last pricing gave; a file that can't be read is a gap.
fn priced_rows(run: &Run, gaps: &mut Vec<String>) -> Vec<CostRow> {
    let read = match fs::read_to_string(run.path(PRICED_ROWS)) {
        Ok(text) => parse_costs(&text).map_err(|_| ()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(_) => Err(()),
    };
    match read {
        Ok((costs, bad)) if bad.is_empty() => costs.rows,
        read => {
            gaps.push("the rows of the session's last pricing are unread".to_owned());
            read.map_or_default(|(costs, _)| costs.rows)
        }
    }
}

/// Keep the rows of a pricing for the next.
///
/// # Errors
/// Fails on a file error.
pub fn keep_rows(run: &Run, rows: &[AgentRow]) -> Result<(), String> {
    let (session, key) = run.session();
    run.write(PRICED_ROWS, &render_agents(&key, session, rows, None))
}

/// Whether the run shows that its session started, whatever its transcripts
/// say: it began a step, or an earlier pricing found some spending.
fn has_started(run: &Run) -> bool {
    !run.read("started").trim().is_empty()
        || run
            .read("trip-lines")
            .lines()
            .any(|line| line.starts_with("spend ") && line != "spend 0.00")
}

/// The prices file: `PRICES` when set, else the shipped one.
///
/// # Errors
/// Names a file that cannot be read, or every fault of one that does not parse.
pub fn price_table(settings: &Settings) -> Result<PriceTable, String> {
    match &settings.prices {
        None => PriceTable::shipped().map_err(|why| format!("the shipped prices.tsv: {why}")),
        Some(path) => {
            let text = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
            PriceTable::parse(&text).map_err(|why| format!("{path}: {why}"))
        }
    }
}

/// The prices the run's protocol uses, read once per command: protocol 1
/// the compiled-in table, protocol 2 the prices file.
///
/// # Errors
/// Fails when the run's protocol or its prices file cannot be read.
pub fn pricing(run: &Run, settings: &Settings) -> Result<Pricing, String> {
    if run.protocol()? == 2 {
        price_table(settings).map(Pricing::Table)
    } else {
        Ok(Pricing::Compiled)
    }
}

/// The names of the run's steps, so a step's agent whose description a
/// work's would also have stays the step's (#9184).
///
/// # Errors
/// A state table that cannot be read.
pub fn step_names(run: &Run) -> Result<Vec<String>, String> {
    Ok(run
        .table()?
        .steps
        .into_iter()
        .map(|step| step.name)
        .collect())
}

/// Price the session's agents and the loop driver; under protocol 2 also
/// the panel's CLI calls of the run's steps.
///
/// # Errors
/// Fails on an unpriced model or a non-standard tier, and on a usage file
/// that cannot be read.
pub fn session_costs(
    run: &Run,
    transcripts: Option<&Path>,
    pricing: &Pricing,
) -> Result<SessionCosts, String> {
    let (session, key) = run.session();
    let dir = find_transcripts(run, transcripts, &format!("session {session}"))?;
    let (files, mut gaps) = agent_files(&dir);
    let all = read_agents_in(&files, pricing, &step_names(run)?);
    let recorded = recorded_agents(&key, &run.epic(), &mut gaps);
    let earlier = priced_rows(run, &mut gaps);
    let members = session_kept(&all, session, &recorded, &earlier, false);
    let driver = all.into_iter().find(|row| row.id == LOOP_AGENT);
    // Only the session's own agents can stop it (#9526).
    check_priced(&members.rows)?;
    check_priced(driver.as_slice())?;
    if members == Members::default() && has_started(run) {
        gaps.push(format!("the agent `session {session}` has no files"));
    }
    gaps.extend(members.gaps);
    let mut rows = members.rows;
    let cli = cli_costs(run, pricing)?;
    rows.extend(cli.rows);
    gaps.extend(cli.gaps);
    Ok(SessionCosts {
        rows,
        driver,
        dir,
        gaps,
        under_way: cli.under_way,
    })
}

/// Protocol 2's `cli:` rows (#9183): one per row of each step's
/// `cli-usage.tsv` in the run, read again at each pricing so no row counts
/// twice, and what can't be listed or read. A call left outstanding is settled
/// first, and one whose row can't be written is priced from its record (#9794).
/// A call that ended and left neither is a gap. A step directory that is a link is another run's, whose session
/// counts its calls. Protocol 1 has none.
///
/// # Errors
/// Names a row whose model and billing mode have no price, a work's usage
/// file that cannot be read or parsed, with its line, and a work's call with
/// no row.
pub fn cli_costs(run: &Run, pricing: &Pricing) -> Result<CliCosts, String> {
    let Pricing::Table(table) = pricing else {
        return Ok(CliCosts::default());
    };
    let steps = run.dir.join("steps");
    let mut gaps = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut unread = |error: &std::io::Error| {
        gaps.push(format!("{} are unread: {}", cli::CALLS_GAP, error.kind()));
    };
    match fs::read_dir(&steps) {
        Ok(entries) => {
            for entry in entries {
                match entry.and_then(|entry| Ok((entry.file_type()?, entry.path()))) {
                    Ok((kind, path)) if kind.is_dir() => dirs.push(path),
                    Ok(_) => {}
                    Err(error) => unread(&error),
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => unread(&error),
    }
    dirs.sort();
    let (mut rows, mut under_way) = (Vec::new(), Vec::new());
    let (_, session) = run.session();
    for dir in dirs {
        // A work's call whose row could not be written, or that ended with
        // neither its row nor that said, stops the pricing (#9184).
        let is_work = dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(larch_core::implement_epic::work::is_key);
        if is_work {
            let unrecorded = dir.join(larch_core::implement_epic::work::UNRECORDED_FILE);
            if let Ok(text) = fs::read_to_string(&unrecorded)
                && let Some(line) = text.lines().find(|line| !line.trim().is_empty())
            {
                return Err(format!(
                    "{}: a call has no usage row: {line}",
                    unrecorded.display()
                ));
            }
            if let Some(line) = super::work::left_calling(&dir) {
                return Err(format!(
                    "{}: a call ended with no usage row: {line}",
                    dir.join(larch_core::implement_epic::work::CALLING_FILE)
                        .display()
                ));
            }
        }
        let calls = super::outstanding::settle(&dir);
        under_way.extend(calls.under_way);
        let mut faults = calls.unsettled;
        let path = dir.join(cli::USAGE_FILE);
        let mut usage = Vec::new();
        match calls.usage {
            Ok(text) => {
                let (read, unread) = cli::read_usage(&path.display().to_string(), &text);
                faults.extend(unread);
                usage = read;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => faults.push(format!("{}: {error}", path.display())),
        }
        rows.extend(cli::price_usage(&usage, table)?);
        for call in &calls.unrecorded {
            rows.extend(cli::price_usage(std::slice::from_ref(&call.row), table)?);
        }
        // A work's charge must be known before its next call; a step's is
        // incomplete.
        if is_work && let Some(fault) = faults.first() {
            return Err(fault.clone());
        }
        if !is_work {
            let outstanding = calls.unrecorded.iter().chain(&calls.running);
            faults.extend(super::outstanding::unpriced(
                &dir,
                &session,
                &usage,
                outstanding,
            ));
        }
        let named = |fault| format!("{}: {fault}", cli::CALLS_GAP);
        gaps.extend(faults.into_iter().map(named));
    }
    Ok(CliCosts {
        rows,
        gaps,
        under_way,
    })
}

/// The tripwire inputs of this session.
#[must_use]
pub fn trip_inputs(run: &Run) -> TripInputs {
    let table = run.table().unwrap_or_default();
    let excluded = table
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Reformat)
        .map(|step| step.name.clone())
        .collect();
    let targets: u64 = table
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Skill)
        .filter_map(|step| {
            fs::read_to_string(run.dir.join("steps").join(&step.name).join("targets")).ok()
        })
        .filter_map(|text| text.trim().parse::<u64>().ok())
        .sum();
    TripInputs {
        started: parse_list(&run.read("started")),
        finished: parse_list(&run.read("finished")),
        skill_targets: targets,
        excluded,
        ..TripInputs::default()
    }
}

/// Protocol 2's step inputs of this session (#9354): the steps whose own
/// cost is limited, the earlier sessions' rows `start-run` carried, and
/// whether it carried them only in part.
#[must_use]
pub fn step_inputs(run: &Run) -> StepInputs {
    let table = run.table().unwrap_or_default();
    let steps = table
        .steps
        .iter()
        .filter(|step| !matches!(step.kind, StepKind::Skill | StepKind::Reformat))
        .map(|step| step.name.clone())
        .collect();
    // A file that is there and can't be read, or a line that is no row, leaves
    // the carry partial.
    let read = |name: &str| match fs::read_to_string(run.path(name)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => None,
        text => Some(text.unwrap_or_default()),
    };
    let rows = read(CARRIED_FILE).map(|text| parse_carried(&text));
    let mark = read(CARRIED_PARTIAL_FILE);
    let partial = mark.is_none_or(|mark| !mark.trim().is_empty())
        || rows
            .as_ref()
            .is_none_or(|rows| rows.iter().any(Option::is_none));
    StepInputs {
        steps,
        carried: rows.into_iter().flatten().flatten().collect(),
        partial,
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread priced a session, for the tests of a
    /// wait's pricing times.
    pub static PRICINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Price the session and check the tripwire: the lines and whether it tripped.
/// Protocol 2 adds the `loop` line when the loop driver's row up to `now`
/// (Unix milliseconds) is priced.
///
/// # Errors
/// Fails when the session cannot be priced.
pub fn price_session(
    run: &Run,
    transcripts: Option<&Path>,
    settings: &Settings,
    pricing: &Pricing,
    now: i64,
) -> Result<(Vec<String>, bool), String> {
    #[cfg(test)]
    PRICINGS.with(|count| count.set(count.get() + 1));
    let found = session_costs(run, transcripts, pricing)?;
    let loop_row = if run.protocol()? == 2 {
        Some(super::loop_driver::at_checkpoint(run, pricing, now)?)
    } else {
        None
    };
    keep_rows(run, &found.rows)?;
    let loop_row = loop_row.as_ref().and_then(super::loop_driver::LoopRow::row);
    let trip = judge(run, settings, &found, loop_row);
    Ok((trip.lines, trip.tripped))
}

/// The tripwire over the session's costs at the run's limit, with
/// protocol 2's `loop` line when `loop_row` is given, whose gaps the verdict
/// names and no average holds; its lines kept.
/// Protocol 1 judges version 58's averages; protocol 2 each step's own
/// cost across the run's sessions (#9354).
#[must_use]
pub fn judge(
    run: &Run,
    settings: &Settings,
    found: &SessionCosts,
    loop_row: Option<&AgentRow>,
) -> Trip {
    let limit = limit_cents(run, settings);
    let rows = &found.rows;
    let inputs = TripInputs {
        missing: found.gaps.clone(),
        loop_missing: loop_row.map_or_default(|row| row.gaps.clone()),
        ..trip_inputs(run)
    };
    let mut trip = if run.protocol() == Ok(2) {
        step_tripwire(
            rows,
            &inputs,
            &step_inputs(run),
            limit,
            settings.tripwire_steps,
        )
    } else {
        tripwire(rows, &inputs, limit, settings.tripwire_steps)
    };
    if let Some(row) = loop_row {
        add_loop_line(&mut trip.lines, row.cost);
    }
    keep_lines(run, &trip.lines);
    // Not kept: they say how things are now, not what was spent.
    let calls = found.under_way.iter();
    trip.lines
        .extend(calls.map(|call| format!("under way {call}")));
    trip
}

/// The run's limit in cents: under protocol 2 the run's own `tripwire`
/// file when it holds one, else the setting, else the protocol's default.
#[must_use]
pub fn limit_cents(run: &Run, settings: &Settings) -> u64 {
    if run.protocol() != Ok(2) {
        return settings.tripwire_cents.unwrap_or(V58_TRIPWIRE_CENTS);
    }
    parse_dollars(&run.read(super::ledger::TRIPWIRE))
        .filter(|cents| *cents > 0)
        .or(settings.tripwire_cents)
        .unwrap_or(TRIPWIRE_CENTS)
}

/// Protocol 2: keep the session's last tripwire lines, for `tripwire` and
/// `loop-end` to read without pricing.
pub fn keep_lines(run: &Run, lines: &[String]) {
    if run.protocol() == Ok(2) {
        let _ = run.write("trip-lines", &(lines.join("\n") + "\n"));
    }
}

/// Record a trip, or a session that could not be priced. Protocol 1 writes
/// the empty `tripped` marker. Protocol 2 creates the `tripped` record
/// exclusively with one line, so the first trip is kept whole and a later
/// one leaves it.
///
/// # Errors
/// Fails on a file error other than the record existing.
pub fn keep_trip(run: &Run, line: &str) -> Result<(), String> {
    if run.protocol()? != 2 {
        return run.write("tripped", "\n");
    }
    let path = run.path("tripped");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes())
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Keep the trip of a priced or unpriced session: the verdict's line when
/// it tripped, the reason's first line when unpriced.
///
/// # Errors
/// Fails on a file error.
pub fn keep_priced(run: &Run, priced: &Result<(Vec<String>, bool), String>) -> Result<(), String> {
    match priced {
        Ok((lines, true)) => keep_verdict(run, lines),
        Ok(_) => Ok(()),
        Err(why) => keep_trip(run, &unpriced_trip_line(why)),
    }
}

/// Keep the trip the tripwire's verdict among `lines` names.
///
/// # Errors
/// Fails on a file error.
pub fn keep_verdict(run: &Run, lines: &[String]) -> Result<(), String> {
    let line = kept_trip_record(lines).unwrap_or_else(|| "tripped - unread".to_owned());
    keep_trip(run, &line)
}

/// Protocol 2's `tripwire`: set the run's limit (and its loop's), or read
/// the last pricing's lines.
pub fn tripwire_verb(args: &TripwireArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("tripwire is protocol 2's".to_owned());
    }
    let last: Vec<String> = run.read("trip-lines").lines().map(str::to_owned).collect();
    let Some(text) = &args.set else {
        if last.is_empty() {
            return Ok(Outcome::with_code(
                vec!["tripwire unread: the session has not been priced yet".to_owned()],
                1,
            ));
        }
        let tripped = last
            .iter()
            .any(|line| matches!(parse_trip_line(line), Some(TripLine::Tripped { .. })));
        return Ok(Outcome::with_code(
            last,
            if tripped { EXIT_TRIPWIRE } else { 0 },
        ));
    };
    let Some(cents) = parse_dollars(text).filter(|cents| *cents > 0) else {
        return Ok(Outcome::with_code(
            vec![format!("refused: `{text}` is no positive dollar amount")],
            1,
        ));
    };
    let amount = format!("{}\n", dollars(cents));
    run.write(super::ledger::TRIPWIRE, &amount)?;
    let mut line = format!("limit {} set", dollars(cents));
    if let Some(dir) = super::loop_driver::loop_dir_of(&run) {
        let kept = dir.join(super::ledger::TRIPWIRE);
        super::write_atomic(&kept, &amount)?;
        line = format!("{line} {}", kept.display());
    }
    let mut lines = vec![line];
    // The trip's own figure decides whether it stands: a later reading may
    // have lost some of what it was made from (#9526).
    let record = run.read("tripped");
    let record = record.lines().next().unwrap_or("");
    let mut tripped = kept_trip_figure(record).is_some_and(|figure| figure > cents);
    let again = rejudge(&last, cents);
    // A session that was not priced, or whose record can't be read, stopped
    // for no figure: one that still trips is not told in its place (#9795).
    let other_cause = run.exists("tripped") && kept_trip(record).is_none();
    if tripped || (other_cause && again.as_ref().is_some_and(|trip| trip.tripped)) {
        lines.push(format!("trip kept: {record}"));
    } else {
        larch_adapters::remove_file_if_present(&run.path("tripped"))?;
    }
    if let Some(trip) = again {
        keep_lines(&run, &trip.lines);
        if trip.tripped {
            // The figures trip anew: they are the cause of this stop, unless
            // an earlier record stands.
            keep_verdict(&run, &trip.lines)?;
        }
        lines.extend(trip.lines);
        tripped |= trip.tripped;
    }
    Ok(Outcome::with_code(
        lines,
        if tripped { EXIT_TRIPWIRE } else { 0 },
    ))
}

pub fn price(args: &PriceArgs) -> Verb {
    let settings = Run::settings()?;
    if args.date {
        let table = price_table(&settings)?;
        return Ok(Outcome::ok(vec![table.read_date().to_owned()]));
    }
    let run = Run::open(args.run.as_deref().ok_or("--run is required")?)?;
    let priced = pricing(&run, &settings).and_then(|pricing| {
        price_session(
            &run,
            args.transcripts.as_deref(),
            &settings,
            &pricing,
            Pace::real().now_millis(),
        )
    });
    match priced {
        Ok((lines, tripped)) => Ok(Outcome::with_code(
            lines,
            if tripped { EXIT_TRIPWIRE } else { 0 },
        )),
        Err(why) => Ok(Outcome::with_code(vec![format!("unpriced {why}")], 1)),
    }
}

pub fn context(args: &ContextArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let settings = Run::settings()?;
    let protocol = run.protocol()?;
    if let Some(step) = &args.step {
        if protocol != 2 {
            return Err("context --step is protocol 2's; pass --description".to_owned());
        }
        let reading = owner_context(&run, step, args.transcripts.as_deref())?;
        return Ok(Outcome::ok(vec![format!(
            "{} {} {} {}",
            reading.tier.as_str(),
            reading.tokens,
            reading.requests,
            reading.description
        )]));
    }
    let description = args
        .description
        .as_deref()
        .ok_or("--description or --step is required")?;
    let limit = if args.driver {
        settings.driver_context
    } else {
        settings.context
    };
    let dir = find_transcripts(&run, args.transcripts.as_deref(), description)?;
    let steps = step_names(&run)?;
    let rows = read_agents_in(&agent_files(&dir).0, &pricing(&run, &settings)?, &steps);
    let line = if protocol == 2 && !args.driver {
        measure_tiered(&rows, description, context_tiers(env_var)?, limit, &steps)
    } else {
        measure(&rows, description, limit)
    }
    .ok_or_else(|| format!("no agent described `{description}`"))?;
    if args.driver && line.starts_with("hand-back") {
        if run.protocol()? == 2 {
            // Protocol 2 keeps the first drain's time and context, once.
            if !run.exists("draining") {
                let context = line.split(' ').nth(1).unwrap_or("0");
                run.write(
                    "draining",
                    &format!("{}\t{context}\n", larch_core::implement_epic::utc_now()),
                )?;
            }
        } else {
            run.write("draining", "\n")?;
        }
    }
    Ok(Outcome::ok(vec![line]))
}

/// Protocol 2: read `step`'s owner's context and log the reading as the
/// step's `context` note.
///
/// # Errors
/// Fails with no owner of the step in this session, malformed limits, or
/// transcripts that cannot be read or priced.
pub fn owner_context(run: &Run, step: &str, transcripts: Option<&Path>) -> Result<Context, String> {
    if !is_token(step) {
        return Err(format!("`{step}` is not a step name"));
    }
    let tiers = context_tiers(env_var)?;
    let settings = Run::settings()?;
    let dir = find_transcripts(run, transcripts, &format!("{step} own"))?;
    // Another agent's price or tier has no part in this reading (#9526).
    let rows = read_agents_in(
        &agent_files(&dir).0,
        &pricing(run, &settings)?,
        &step_names(run)?,
    );
    // The run's own session agent, as `checkpoint` finds it: only the
    // owners it started count.
    let starter = session_root(&rows, run.session().0).map(|row| agent_id(&row.id));
    let reading = owner_reading(&rows, step, starter, tiers)
        .ok_or_else(|| format!("no owner of step {step} in this session"))?;
    run.log(
        step,
        &timeline::line(&utc_now(), "note", &reading.to_string()),
    )?;
    Ok(reading)
}

/// The owner's context line at a wait's first call, kept in `kept` so no
/// later call prints it again: `context <verdict> <tokens> <requests>
/// <description>`, logged as `context --step` logs it, or `context unread:
/// <why>`. `None` once `kept` is there.
///
/// # Errors
/// Names a `kept` file that could not be written.
pub(super) fn first_context_line(
    run: &Run,
    step: &str,
    transcripts: Option<&Path>,
    kept: &Path,
) -> Result<Option<String>, String> {
    if kept.exists() {
        return Ok(None);
    }
    let line = match owner_context(run, step, transcripts) {
        Ok(reading) => format!(
            "context {} {} {} {}",
            reading.tier.as_str(),
            reading.tokens,
            reading.requests,
            reading.description
        ),
        Err(why) => format!("context unread: {}", one_line(&why)),
    };
    super::write_atomic(kept, &format!("{line}\n"))?;
    Ok(Some(line))
}

/// Protocol 2's owner wait: at a job's first wait, the owner's context line
/// (kept as `<job>.context` in the step directory), then one `bgjob wait`
/// of at most `AWAIT_SECONDS` with the step directory as its tmpdir, its
/// output unchanged.
pub fn job_wait(args: &JobWaitArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("wait is protocol 2's; wait with bgjob wait".to_owned());
    }
    if !is_token(&args.job) {
        return Err(format!("`{}` is no job name", args.job));
    }
    let settings = Run::settings()?;
    let dir = run.step_dir(&args.step)?;
    let mut lines = Vec::new();
    let kept = dir.join(format!("{}.context", args.job));
    lines.extend(first_context_line(
        &run,
        &args.step,
        args.transcripts.as_deref(),
        &kept,
    )?);
    let arguments: Vec<OsString> = [
        "--step".to_owned(),
        args.job.clone(),
        "--tmpdir".to_owned(),
        dir.display().to_string(),
        "--max-wait-s".to_owned(),
        settings.await_seconds.to_string(),
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    let registry = super::bindings::bgjob_registry_root();
    let (output, code) = crate::bgjob_commands::wait_output_at(&arguments, Some(&registry));
    lines.extend(output.lines().map(str::to_owned));
    Ok(Outcome::with_code(lines, code))
}

/// The newest time of any file in a step directory or one level below it
/// (a `bgjob` directory's status files count as progress), except the
/// deadline and the hand-back.
fn newest_progress(dir: &Path) -> Option<i64> {
    let mut newest = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        if matches!(entry.file_name().to_str(), Some("deadline" | "handback.md")) {
            continue;
        }
        let path = entry.path();
        let inner = if path.is_dir() {
            fs::read_dir(&path)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|child| mtime(&child.path()))
                .max()
        } else {
            None
        };
        newest = newest.max(mtime(&path)).max(inner);
    }
    newest
}

/// The owners the watcher looks at: steps on the running list with a deadline.
fn owners(run: &Run) -> Vec<Owner> {
    parse_list(&run.read("running"))
        .into_iter()
        .filter_map(|step| {
            let dir = run.dir.join("steps").join(&step);
            let deadline = dir.join("deadline");
            let text = fs::read_to_string(&deadline).ok()?;
            let mut words = text.split_whitespace();
            let due = words.next()?.parse().ok()?;
            let minutes = words
                .next()
                .and_then(|word| word.parse().ok())
                .unwrap_or(10);
            let newest = newest_progress(&dir);
            let last_log = fs::read_to_string(dir.join("log.md"))
                .unwrap_or_default()
                .lines()
                .last()
                .unwrap_or("-")
                .to_owned();
            Some(Owner {
                step,
                set_at: mtime(&deadline)?,
                due,
                minutes,
                handback: mtime(&dir.join("handback.md")),
                newest,
                last_log,
            })
        })
        .collect()
}

fn renew(run: &Run, renewals: &[(String, i64)]) -> Result<(), String> {
    for (step, due) in renewals {
        let path = run.dir.join("steps").join(step).join("deadline");
        let minutes = fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.split_whitespace().nth(1).map(str::to_owned))
            .unwrap_or_else(|| "10".to_owned());
        super::write_atomic(&path, &format!("{due} {minutes}\n"))?;
    }
    Ok(())
}

/// One watcher wait of at most `AWAIT_SECONDS`.
///
/// # Errors
/// Fails on a file error.
pub async fn watch_once(
    run: &Run,
    pace: &Pace,
    settings: &Settings,
    transcripts: Option<&Path>,
    winding_down: bool,
) -> Result<Outcome, String> {
    let start = pace.now();
    let two = run.protocol()? == 2;
    // Protocol 2 prices at the wait's start, then every WATCH_SECONDS.
    let mut priced_at = if two { None } else { Some(start) };
    let pricing = pricing(run, settings);
    loop {
        let now = pace.now();
        let last_wake = run.read("last-wake").trim().parse().ok();
        let (event, renewals) = look(
            &owners(run),
            now,
            last_wake,
            i64::try_from(settings.wake_seconds).unwrap_or(600),
        );
        renew(run, &renewals)?;
        match event {
            Event::Handback(step) => return Ok(Outcome::ok(vec![format!("handback {step}")])),
            Event::Late(late) => {
                run.write("last-wake", &format!("{now}\n"))?;
                let lines = late
                    .into_iter()
                    .map(|(step, log)| format!("late {step} {log}"))
                    .collect();
                return Ok(Outcome::with_code(lines, EXIT_LATE));
            }
            Event::Waiting => {}
        }
        let every = i64::try_from(settings.watch_seconds).unwrap_or(60);
        if two && priced_at.is_none_or(|at| now - at >= every) {
            priced_at = Some(now);
            let priced = pricing.as_ref().map_err(Clone::clone).and_then(|pricing| {
                price_session(run, transcripts, settings, pricing, pace.now_millis())
            });
            keep_priced(run, &priced)?;
            if !winding_down {
                match priced {
                    Ok((lines, true)) => return Ok(Outcome::with_code(lines, EXIT_TRIPWIRE)),
                    Ok(_) => {}
                    Err(why) => {
                        return Ok(Outcome::with_code(
                            vec![format!("unpriced {why}")],
                            EXIT_UNPRICED,
                        ));
                    }
                }
            }
        } else if !two && priced_at.is_some_and(|at| now - at >= every) {
            priced_at = Some(now);
            if !run.exists("tripped") {
                let priced = pricing.as_ref().map_err(Clone::clone).and_then(|pricing| {
                    price_session(run, transcripts, settings, pricing, pace.now_millis())
                });
                match priced {
                    Ok((lines, true)) => {
                        run.write("tripped", "\n")?;
                        return Ok(Outcome::with_code(lines, EXIT_TRIPWIRE));
                    }
                    Ok(_) => {}
                    Err(why) => {
                        return Ok(Outcome::with_code(
                            vec![format!("unpriced {why}")],
                            EXIT_UNPRICED,
                        ));
                    }
                }
            }
        }
        if now - start >= i64::try_from(settings.await_seconds).unwrap_or(150) {
            return Ok(Outcome::ok(vec!["watch: waiting".to_owned()]));
        }
        pace.sleep(settings.await_poll).await;
    }
}

pub fn watch(args: &WatchArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if args.tripped && run.protocol()? != 2 {
        return Err("watch --tripped is protocol 2's".to_owned());
    }
    let settings = Run::settings()?;
    let runtime =
        larch_adapters::runtime::LarchRuntime::new().map_err(|error| error.to_string())?;
    runtime.block_on(watch_once(
        &run,
        &Pace::real(),
        &settings,
        args.transcripts.as_deref(),
        args.tripped,
    ))
}
