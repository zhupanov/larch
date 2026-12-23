//! `larch audit-epic-run read` (#9216): the epic's records as tab-separated
//! tables, exactly as `/implement-epic` recorded them.
//!
//! [`body::read_body`] reads the epic body's blocks and [`Records::read`] the
//! trusted session comments, both through `/implement-epic`'s own readers.
//! A block or line that can't be used is a [`Fault`] of its session and stops
//! nothing else. `-` in a table always means "not recorded", never "none".
//!
//! * [`body`]: the `plan` and `state` blocks, their overflow parts put back.
//! * [`costs`]: a costs comment of either protocol, by column name.
//! * [`anomalies`]: the issue an anomaly was filed as.
//! * [`evidence`]: the ids a figure or a proposal cites.
//! * [`forge_part`]: what became of what the run filed and merged.
//! * [`mentions`]: the issues and epics a GitHub text names and closes.
//! * [`rounds`]: the round files of one step.
//! * [`skill_part`]: what changed in the skill since each session.
//! * [`transcripts`]: the drivers', owners' and skill-step agents' transcripts
//!   on this machine, and [`shell`] what the commands in them ran.
//!
//! Comment text is untrusted data: it is parsed against fixed grammars and
//! rendered as one-line cells, never interpreted.

pub mod anomalies;
pub mod body;
pub mod costs;
pub mod evidence;
pub mod forge_part;
pub mod mentions;
pub mod rounds;
pub mod shell;
pub mod skill_part;
pub mod transcripts;

use crate::implement_epic::{
    forge::Comment,
    ledger::is_session_id,
    records::{Anomaly, Fault, Gathered, bad_lines_fault, gather, named_rows, parse_anomalies},
    reports::{HANDBACK_COLUMNS, HANDBACK_FENCE, REPORT_COLUMNS, REPORT_FENCE, section_tables},
    table::{one_line, render_found_for, render_moved, render_waiting},
    timeline::{Entry, parse_timeline_for},
    utc_seconds,
};
use body::{Body, State};
use costs::{AGENT_COLUMNS, CostsRead, SessionCosts, cell, read_costs};
use evidence::{Evidence, anomaly_id, block_id, render_evidence};
use forge_part::ForgePart;
use skill_part::SkillPart;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::Path,
};
use transcripts::{
    DriverTables, Found,
    agents::{self, AgentTables, Counted},
};

/// The directory that holds each session's joined text. `read` claims a run
/// directory by making it, so a second `read` is refused.
pub const SESSIONS_DIR: &str = "sessions";
pub const SESSIONS_FILE: &str = "sessions.tsv";
pub const AGENTS_FILE: &str = "agents.tsv";
pub const TIMELINE_FILE: &str = "timeline.tsv";
pub const STATE_TEXT: &str = "state.md";
pub const EVIDENCE_FILE: &str = "evidence.tsv";
/// The accounts that wrote the trusted session comments, for `rounds`.
pub const ACCOUNTS_FILE: &str = "accounts.tsv";

/// `sessions.tsv`'s columns.
pub const SESSION_COLUMNS: [&str; 22] = [
    "session",
    "protocol",
    "loop",
    "number",
    "started",
    "ended",
    "version",
    "projection",
    "source",
    "requests",
    "over200k",
    "rewrites",
    "driver",
    "agents",
    "total",
    "steps_finished",
    "average_finished",
    "steps_started",
    "average_started",
    "targets_counted",
    "average_targets",
    "note",
];
pub const CHECKPOINT_COLUMNS: [&str; 6] = [
    "session", "time", "requests", "context", "dollars", "finished",
];
pub const DRAIN_COLUMNS: [&str; 3] = ["session", "time", "context"];

/// Split `name`'s lines into its header and its rows, once the header names
/// the column `key`, which every row is told by, and no column twice.
///
/// # Errors
/// Says what the header lacks: rows read under it would lose what they are.
fn split_table<'a>(
    name: &str,
    lines: &'a [&'a str],
    key: &str,
) -> Result<(&'a str, &'a [&'a str]), String> {
    let Some((header, rows)) = lines.split_first() else {
        return Err(format!("`{name}` has no header"));
    };
    let columns: Vec<&str> = header.split('\t').collect();
    let distinct: BTreeSet<&str> = columns.iter().copied().collect();
    let why = if !distinct.contains(key) {
        format!("names no `{key}` column")
    } else if distinct.len() < columns.len() {
        "names a column twice".to_owned()
    } else {
        return Ok((header, rows));
    };
    let shown: String = one_line(header).chars().take(80).collect();
    Err(format!(
        "`{name}`'s header `{shown}` {why}, so its {} row(s) can't be read",
        rows.len()
    ))
}

/// One session, read from its joined comments.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Session {
    pub key: String,
    /// 1 or 2, by the form of its costs comment, else of its key.
    pub protocol: u8,
    /// Its blocks' joined text and comment ids, by block name.
    pub blocks: Vec<(String, String, Vec<String>)>,
    pub costs: Option<SessionCosts>,
    /// `None` without a readable timeline comment.
    pub timeline: Option<Vec<Entry>>,
    /// Protocol 2's hand-backs and gathered reports, if it logged the section.
    pub skill_steps: Option<[Vec<Vec<String>>; 2]>,
    /// `None` without a readable anomalies comment.
    pub anomalies: Option<Vec<Anomaly>>,
    /// What its drivers' transcripts say, once [`Records::read_transcripts`] ran.
    pub transcripts: DriverTables,
    /// The same of its owners and skill-step agents.
    pub agent_transcripts: AgentTables,
    pub faults: Vec<Fault>,
}

impl Session {
    /// Whether any of its blocks gave a record, or read whole.
    #[must_use]
    pub fn is_readable(&self) -> bool {
        let bad = |name: &str| self.faults.iter().any(|fault| fault.block == name);
        self.costs
            .as_ref()
            .is_some_and(|costs| costs.has_record() || !bad("costs"))
            || self
                .timeline
                .as_ref()
                .is_some_and(|entries| !entries.is_empty() || !bad("timeline"))
            || self
                .skill_steps
                .iter()
                .flatten()
                .any(|rows| !rows.is_empty())
            || self
                .anomalies
                .as_ref()
                .is_some_and(|entries| !entries.is_empty() || !bad("anomalies"))
    }

    fn read(key: &str, gathered: &Gathered) -> Self {
        let mut session = Self {
            key: key.to_owned(),
            protocol: if is_session_id(key) { 2 } else { 1 },
            faults: gathered
                .faults
                .iter()
                .filter(|fault| fault.session == key)
                .cloned()
                .collect(),
            ..Self::default()
        };
        let blocks = &gathered.sessions[key];
        session.blocks = blocks
            .iter()
            .map(|(name, joined)| (name.clone(), joined.text.clone(), joined.comments.clone()))
            .collect();
        match blocks
            .get("costs")
            .map(|joined| read_costs(key, &joined.text))
        {
            Some(Ok(CostsRead { costs, bad, broken })) => {
                session.protocol = if costs.old { 1 } else { 2 };
                session.broken("costs", broken);
                session.faults.extend(bad_lines_fault(key, "costs", &bad));
                session.costs = Some(costs);
            }
            Some(Err(why)) => {
                session
                    .faults
                    .push(Fault::new(key, "costs", format!("malformed: {why}"), true));
            }
            None => session.missing(
                "costs",
                "no costs comment: the session never finished a priced checkpoint",
            ),
        }
        match blocks.get("timeline") {
            Some(joined) => session.read_timeline(&joined.text),
            // A checkpoint skips an empty timeline comment, so a session whose
            // costs hold one logged nothing (#9396). A timeline `gather` could
            // not read stays unread.
            None if session.checkpointed() && !session.has_unreadable("timeline") => {
                session.timeline = Some(Vec::new());
            }
            None => session.missing(
                "timeline",
                "no timeline comment: the session logged nothing or never checkpointed",
            ),
        }
        if let Some(joined) = blocks.get("anomalies") {
            let (entries, bad) = parse_anomalies(&joined.text);
            session
                .faults
                .extend(bad_lines_fault(key, "anomalies", &bad));
            let mut kept: Vec<Anomaly> = Vec::new();
            for entry in entries {
                if kept.iter().any(|other| other.entry == entry.entry) {
                    session.faults.push(Fault::new(
                        key,
                        "anomalies",
                        format!("{} is there twice; the first is kept", entry.entry),
                        false,
                    ));
                } else {
                    kept.push(entry);
                }
            }
            session.anomalies = Some(kept);
        }
        session
    }

    /// A block with no comment at all; one `gather` could not join already
    /// has its fault.
    fn missing(&mut self, block: &str, why: &str) {
        if !self.has_unreadable(block) {
            self.faults.push(Fault::new(&self.key, block, why, true));
        }
    }

    /// Whether its readable costs hold a checkpoint: `record-session` alone
    /// may have written them.
    fn checkpointed(&self) -> bool {
        self.costs
            .as_ref()
            .is_some_and(|costs| !costs::checkpoint_rows(costs).is_empty())
    }

    /// Whether a comment of `block` is there and can't be read.
    fn has_unreadable(&self, block: &str) -> bool {
        self.faults
            .iter()
            .any(|fault| fault.block == block && fault.unreadable)
    }

    /// A fault of `block` for each table in it that can't be read.
    fn broken(&mut self, block: &str, whys: Vec<String>) {
        let faults = whys
            .into_iter()
            .map(|why| Fault::new(&self.key, block, why, false));
        self.faults.extend(faults);
    }

    fn read_timeline(&mut self, text: &str) {
        let (entries, mut bad) = parse_timeline_for(text, self.protocol);
        self.timeline = Some(entries);
        if let Some(section) = section_tables(text).filter(|_| self.protocol == 2) {
            let mut tables: [Vec<Vec<String>>; 2] = Default::default();
            let mut broken: Vec<String> = section
                .unclosed
                .iter()
                .map(|info| format!("`{info}` is never closed, so its rows can't be read"))
                .collect();
            // Its writer always writes both.
            broken.extend(
                [HANDBACK_FENCE, REPORT_FENCE]
                    .into_iter()
                    .filter(|fence| {
                        let closed = section.tables.iter().map(|(info, _)| info);
                        !closed.chain(&section.unclosed).any(|info| info == fence)
                    })
                    .map(|fence| format!("its skill steps have no `{fence}`")),
            );
            for (info, table) in section.tables {
                let (slot, columns): (_, &[&str]) = match info.as_str() {
                    HANDBACK_FENCE => (0, &HANDBACK_COLUMNS),
                    REPORT_FENCE => (1, &REPORT_COLUMNS),
                    _ => continue,
                };
                let lines: Vec<&str> = table.lines().collect();
                if let Err(why) = split_table(&info, &lines, columns[0]) {
                    broken.push(why);
                    continue;
                }
                tables[slot].extend(named_rows(&lines, &mut bad).iter().map(|row| {
                    columns
                        .iter()
                        .map(|name| cell(row, name).to_owned())
                        .collect()
                }));
            }
            self.skill_steps = Some(tables);
            self.broken("timeline", broken);
        }
        self.faults
            .extend(bad_lines_fault(&self.key, "timeline", &bad));
    }
}

/// Everything `read` read of one epic.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Records {
    pub body: Body,
    pub gathered: Gathered,
    /// Oldest first.
    pub sessions: Vec<Session>,
}

/// The first line of every table `read` can write, by file name: a reader of
/// the run directory refuses a table with another.
#[must_use]
pub fn table_headers() -> BTreeMap<String, String> {
    Records::default()
        .files(&ForgePart::default(), &SkillPart::default())
        .into_iter()
        .filter(|(name, _)| {
            Path::new(name)
                .extension()
                .is_some_and(|kind| kind == "tsv")
        })
        .map(|(name, text)| (name, text.lines().next().unwrap_or_default().to_owned()))
        .collect()
}

/// A table's text: `columns`, then each row with every cell on one line and
/// an empty one as `-`.
fn table(columns: &[&str], rows: impl IntoIterator<Item = Vec<String>>) -> String {
    let mut text = columns.join("\t") + "\n";
    for row in rows {
        let cells: Vec<String> = row
            .iter()
            .map(|cell| {
                let cell = one_line(cell);
                if cell.is_empty() {
                    "-".to_owned()
                } else {
                    cell
                }
            })
            .collect();
        let _ = writeln!(text, "{}", cells.join("\t"));
    }
    text
}

/// A count, or `none` when nothing was there to count.
fn or_none(present: bool, count: usize) -> String {
    if present {
        count.to_string()
    } else {
        "none".to_owned()
    }
}

/// `anomalies.tsv`'s rows of one session, each issue's state from `part`.
fn anomaly_rows(session: &Session, part: &ForgePart) -> Vec<Vec<String>> {
    session
        .anomalies
        .iter()
        .flatten()
        .map(|entry| {
            let mut row = vec![
                entry.entry.clone(),
                entry.what.clone(),
                entry.place.clone(),
                entry.instead.clone(),
            ];
            row.extend(anomalies::filed_cells(entry, part.anomaly_state(entry)));
            row
        })
        .collect()
}

/// `agents.tsv`'s rows of one session.
fn agent_rows(session: &Session) -> Vec<Vec<String>> {
    session
        .costs
        .iter()
        .flat_map(SessionCosts::charged)
        .map(|row| {
            AGENT_COLUMNS
                .iter()
                .map(|(_, column)| cell(row, column).to_owned())
                .collect()
        })
        .collect()
}

impl Records {
    /// Read the session comments, given oldest first, beside the read body.
    #[must_use]
    pub fn read(body: Body, comments: &[Comment]) -> Self {
        let gathered = gather(comments);
        // A key leads with its start time, and a version-58 key is a prefix
        // of a protocol-2 key of the same second, so key order is time order.
        let sessions = gathered
            .sessions
            .keys()
            .map(|key| Session::read(key, &gathered))
            .collect();
        Self {
            body,
            gathered,
            sessions,
        }
    }

    /// Read each session's transcripts, as `find` finds them on this machine.
    /// `limit` is the context at which a session agent drains.
    pub fn read_transcripts(&mut self, epic: &str, limit: u64, find: impl Fn(&Session) -> Found) {
        let agents: BTreeSet<&str> = self
            .sessions
            .iter()
            .filter_map(transcripts::session_agent)
            .collect();
        let read: Vec<_> = self
            .sessions
            .iter()
            .map(|session| {
                let found = find(session);
                (
                    DriverTables::read(session, &found, epic, &agents, limit),
                    AgentTables::read(session, &found),
                )
            })
            .collect();
        for (session, ((tables, faults), agents)) in self.sessions.iter_mut().zip(read) {
            session.transcripts = tables;
            session.agent_transcripts = agents;
            session.faults.extend(faults);
        }
    }

    /// Every fault: the body's, the comments' that name no session, then each
    /// session's.
    fn faults(&self) -> Vec<&Fault> {
        self.body
            .faults
            .iter()
            .chain(
                self.gathered
                    .faults
                    .iter()
                    .filter(|fault| fault.session == "-"),
            )
            .chain(self.sessions.iter().flat_map(|session| &session.faults))
            .collect()
    }

    /// `table` with `session` first, over every session's `rows`.
    fn by_session(&self, columns: &[&str], rows: impl Fn(&Session) -> Vec<Vec<String>>) -> String {
        table(
            columns,
            self.sessions.iter().flat_map(|session| {
                rows(session).into_iter().map(|mut row| {
                    row.insert(0, session.key.clone());
                    row
                })
            }),
        )
    }

    fn evidence(&self) -> Vec<Evidence> {
        let mut items: Vec<Evidence> = self
            .body
            .parts
            .iter()
            .rev()
            .map(|(name, comments)| Evidence {
                id: (*name).to_owned(),
                session: "-".to_owned(),
                comments: comments.clone(),
            })
            .collect();
        for session in &self.sessions {
            for (name, _, comments) in &session.blocks {
                items.push(Evidence {
                    id: block_id(name, &session.key),
                    session: session.key.clone(),
                    comments: comments.clone(),
                });
                if name == "anomalies" {
                    items.extend(session.anomalies.iter().flatten().map(|entry| Evidence {
                        id: anomaly_id(&session.key, &entry.entry),
                        session: session.key.clone(),
                        comments: comments.clone(),
                    }));
                }
            }
        }
        items
    }

    /// Every file `read` writes, by its path in the run directory.
    ///
    /// An unreadable state block leaves its four tables out: an empty one
    /// would say the run had no steps.
    #[must_use]
    pub fn files(&self, part: &ForgePart, skill: &SkillPart) -> Vec<(String, String)> {
        let mut files: Vec<(String, String)> = Vec::new();
        for (name, text) in &self.body.texts {
            files.push((format!("{name}.md"), text.clone()));
        }
        for session in &self.sessions {
            // A session key is digits, letters and `-`: a safe name.
            for (name, text, _) in &session.blocks {
                files.push((
                    format!("{SESSIONS_DIR}/{}/{name}.md", session.key),
                    text.clone(),
                ));
            }
        }
        let empty = Box::default();
        let state = match &self.body.state {
            State::Read(state) => Some(state),
            State::None => Some(&empty),
            State::Unreadable => None,
        };
        if let Some(state) = state {
            files.extend([
                ("state.tsv".to_owned(), state.table.render_for(2)),
                ("waiting.tsv".to_owned(), render_waiting(&state.waiting)),
                ("found.tsv".to_owned(), render_found_for(&state.found, 2)),
                ("moved.tsv".to_owned(), render_moved(&state.moved)),
            ]);
        }
        files.push(("anomalies.md".to_owned(), self.anomalies_text()));
        let mut file = |name: &str, text: String| files.push((name.to_owned(), text));
        file(
            "ignored.tsv",
            table(
                &["comment", "author", "block"],
                self.gathered.ignored.iter().map(|ignored| {
                    vec![
                        ignored.comment.clone(),
                        ignored.author.clone(),
                        ignored.block.clone(),
                    ]
                }),
            ),
        );
        file(
            ACCOUNTS_FILE,
            table(
                &["account"],
                self.gathered
                    .accounts
                    .iter()
                    .map(|account| vec![account.clone()]),
            ),
        );
        file(
            "faults.tsv",
            table(
                &["session", "block", "unreadable", "why"],
                self.faults().into_iter().map(|fault| {
                    vec![
                        fault.session.clone(),
                        fault.block.clone(),
                        if fault.unreadable { "yes" } else { "no" }.to_owned(),
                        fault.why.clone(),
                    ]
                }),
            ),
        );
        for (name, text) in self
            .session_tables(part)
            .into_iter()
            .chain(self.transcript_tables())
            .chain(self.agent_transcript_tables())
            .chain(part.tables())
            .chain(skill.tables())
        {
            file(name, text);
        }
        file(EVIDENCE_FILE, render_evidence(&self.evidence()));
        files
    }

    /// The tables with a row's session in its first column.
    fn session_tables(&self, part: &ForgePart) -> [(&'static str, String); 8] {
        let agent_columns: Vec<&str> = std::iter::once("session")
            .chain(AGENT_COLUMNS.iter().map(|(name, _)| *name))
            .collect();
        let led = |columns: &[&'static str]| -> Vec<&'static str> {
            std::iter::once("session")
                .chain(columns.iter().copied())
                .collect()
        };
        let skill_rows = |slot: usize| {
            move |session: &Session| {
                session
                    .skill_steps
                    .as_ref()
                    .map_or_default(|tables| tables[slot].clone())
            }
        };
        [
            (
                SESSIONS_FILE,
                self.by_session(&SESSION_COLUMNS, |session| {
                    let old = session.protocol == 1;
                    let mut row = vec![session.protocol.to_string()];
                    row.extend(costs::session_figures(
                        &session.key,
                        session.costs.as_ref(),
                        old,
                    ));
                    vec![row]
                }),
            ),
            (AGENTS_FILE, self.by_session(&agent_columns, agent_rows)),
            (
                "checkpoints.tsv",
                self.by_session(&CHECKPOINT_COLUMNS, |session| {
                    session
                        .costs
                        .as_ref()
                        .map_or_default(costs::checkpoint_rows)
                }),
            ),
            (
                "drains.tsv",
                self.by_session(&DRAIN_COLUMNS, |session| {
                    session.costs.as_ref().map_or_default(costs::drain_rows)
                }),
            ),
            (
                TIMELINE_FILE,
                self.by_session(&["session", "label", "time", "phase", "text"], |session| {
                    session
                        .timeline
                        .iter()
                        .flatten()
                        .map(|entry| {
                            vec![
                                entry.label.clone(),
                                utc_seconds(entry.time),
                                entry.phase.clone(),
                                entry.text.clone(),
                            ]
                        })
                        .collect()
                }),
            ),
            (
                "skill-steps.tsv",
                self.by_session(&led(&HANDBACK_COLUMNS), skill_rows(0)),
            ),
            (
                "skill-reports.tsv",
                self.by_session(&led(&REPORT_COLUMNS), skill_rows(1)),
            ),
            (
                "anomalies.tsv",
                self.by_session(
                    &[
                        "session", "anomaly", "what", "where", "instead", "filed", "state", "why",
                    ],
                    |session| anomaly_rows(session, part),
                ),
            ),
        ]
    }

    /// The tables the drivers' transcripts give.
    fn transcript_tables(&self) -> [(&'static str, String); 6] {
        let led = |columns: &[&'static str]| -> Vec<&'static str> {
            std::iter::once("session")
                .chain(columns.iter().copied())
                .collect()
        };
        [
            (
                "contexts.tsv",
                self.by_session(&led(&transcripts::CONTEXT_COLUMNS), |session| {
                    session.transcripts.contexts.clone()
                }),
            ),
            (
                "compactions.tsv",
                self.by_session(&led(&transcripts::COMPACTION_COLUMNS), |session| {
                    session.transcripts.compactions.clone()
                }),
            ),
            (
                "drivers.tsv",
                self.by_session(&led(&transcripts::DRIVER_COLUMNS), |session| {
                    session.transcripts.drivers.clone()
                }),
            ),
            (
                "messages.tsv",
                self.by_session(&led(&transcripts::MESSAGE_COLUMNS), |session| {
                    session.transcripts.messages.clone()
                }),
            ),
            (
                "loop-turns.tsv",
                self.by_session(&led(&transcripts::TURN_COLUMNS), |session| {
                    session.transcripts.turns.clone()
                }),
            ),
            (
                "loop-requests.tsv",
                self.by_session(&led(&transcripts::REQUEST_COLUMNS), |session| {
                    session.transcripts.requests.clone()
                }),
            ),
        ]
    }

    /// The tables the owners' and skill-step agents' transcripts give.
    fn agent_transcript_tables(&self) -> [(&'static str, String); 4] {
        [
            (
                "owner-contexts.tsv",
                self.by_session(&agents::CONTEXT_COLUMNS, |session| {
                    session.agent_transcripts.contexts.clone()
                }),
            ),
            (
                "owner-gaps.tsv",
                self.by_session(&agents::GAP_COLUMNS, |session| {
                    session.agent_transcripts.gaps.clone()
                }),
            ),
            (
                "skill-handoffs.tsv",
                self.by_session(&agents::HANDOFF_COLUMNS, |session| {
                    session.agent_transcripts.handoffs.clone()
                }),
            ),
            (
                "notices.tsv",
                self.by_session(&agents::NOTICE_COLUMNS, |session| {
                    session.agent_transcripts.notices.clone()
                }),
            ),
        ]
    }

    fn anomalies_text(&self) -> String {
        let mut text = String::new();
        for session in &self.sessions {
            for (_, block, _) in session
                .blocks
                .iter()
                .filter(|(name, _, _)| name == "anomalies")
            {
                let _ = write!(
                    text,
                    "#### Session {}\n\n{}\n\n",
                    session.key,
                    block.trim_end()
                );
            }
        }
        text
    }

    /// The line `<name> <read> of <all>` of the agents `of` counts.
    fn found_agents(&self, name: &str, of: impl Fn(&AgentTables) -> Counted) -> String {
        let counts = || {
            self.sessions
                .iter()
                .map(|session| of(&session.agent_transcripts))
        };
        format!(
            "{name} {} of {}",
            counts().map(|counted| counted.read).sum::<usize>(),
            counts().map(|counted| counted.all).sum::<usize>()
        )
    }

    /// The lines between `epic` and the forge part's, in order.
    #[must_use]
    pub fn counts(&self) -> Vec<String> {
        let costs = || {
            self.sessions
                .iter()
                .filter_map(|session| session.costs.as_ref())
        };
        let protocols: BTreeSet<String> = self
            .sessions
            .iter()
            .map(|session| session.protocol.to_string())
            .collect();
        let steps: BTreeSet<&str> = self
            .sessions
            .iter()
            .flat_map(|session| session.timeline.iter().flatten())
            .map(|entry| entry.label.as_str())
            .filter(|label| *label != "run")
            .collect();
        let anomalies = || {
            self.sessions
                .iter()
                .filter_map(|session| session.anomalies.as_ref())
        };
        let handbacks = || {
            self.sessions
                .iter()
                .filter_map(|session| session.skill_steps.as_ref())
        };
        vec![
            format!("sessions {}", self.sessions.len()),
            format!(
                "protocols {}",
                if protocols.is_empty() {
                    "none".to_owned()
                } else {
                    protocols.into_iter().collect::<Vec<_>>().join(",")
                }
            ),
            format!("ignored {}", self.gathered.ignored.len()),
            format!("faults {}", self.faults().len()),
            format!(
                "agents {}",
                costs().map(|costs| costs.charged().count()).sum::<usize>()
            ),
            format!(
                "checkpoints {}",
                costs()
                    .map(|costs| costs::checkpoint_rows(costs).len())
                    .sum::<usize>()
            ),
            match &self.body.state {
                State::Read(state) => format!("steps {}", state.table.steps.len()),
                State::None => "steps none".to_owned(),
                State::Unreadable => "steps ?".to_owned(),
            },
            format!(
                "timeline {}",
                or_none(
                    self.sessions
                        .iter()
                        .any(|session| session.timeline.is_some()),
                    steps.len()
                )
            ),
            format!(
                "anomalies {}",
                or_none(
                    anomalies().next().is_some(),
                    anomalies().map(Vec::len).sum()
                )
            ),
            format!(
                "skill-steps {}",
                or_none(
                    handbacks().next().is_some(),
                    handbacks().map(|[handbacks, _]| handbacks.len()).sum()
                )
            ),
            format!(
                "bindings {} of {}",
                self.sessions
                    .iter()
                    .filter(|session| session.transcripts.is_bound)
                    .count(),
                self.sessions.len()
            ),
            format!(
                "transcripts {} of {}",
                self.sessions
                    .iter()
                    .map(|session| session.transcripts.read)
                    .sum::<usize>(),
                self.sessions
                    .iter()
                    .map(|session| session.transcripts.bound)
                    .sum::<usize>()
            ),
            self.found_agents("owners", |tables| tables.owners),
            self.found_agents("skill-agents", |tables| tables.skill_agents),
        ]
    }

    /// `audit` with a readable session; `nothing-to-audit` when the epic has
    /// no marked session comment at all; else `nothing-readable`.
    #[must_use]
    pub fn verdict(&self) -> &'static str {
        if self.sessions.iter().any(Session::is_readable) {
            "verdict audit"
        } else if self.gathered == Gathered::default() {
            "verdict nothing-to-audit"
        } else {
            "verdict nothing-readable"
        }
    }
}
