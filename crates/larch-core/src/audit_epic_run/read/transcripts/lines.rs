//! A Claude Code transcript, read line by line: its requests as
//! `/implement-epic` prices them, and what each line added to the context.

use crate::implement_epic::cost::{
    NOTICE_KIND, Request, SYNTHETIC, driver::millis, read_request, request_id,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Whose transcript it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Driver {
    Loop,
    /// The session agent, or any agent another started.
    Session,
}

impl Driver {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Loop => "loop",
            Self::Session => "session",
        }
    }
}

/// What filled a context; the order of `contexts.tsv`'s columns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Operator,
    Agents,
    Handbacks,
    Text,
    Calls,
    Results,
    Harness,
}

/// How many [`Source`]s there are.
pub const SOURCES: usize = 7;

/// Who sent a message the transcript's agent did not write itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sender {
    /// The operator; in a session agent's transcript, whoever started it is
    /// [`Self::Agent`].
    Operator,
    Agent,
    /// An agent's hand-back.
    Handback,
    /// The harness, about a background task.
    Notice,
    /// The harness, otherwise.
    Harness,
}

impl Sender {
    const fn source(self) -> Source {
        match self {
            Self::Operator => Source::Operator,
            Self::Agent => Source::Agents,
            Self::Handback => Source::Handbacks,
            Self::Notice | Self::Harness => Source::Harness,
        }
    }
}

/// What one block or message of a line added to the context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Addition<'a> {
    pub source: Source,
    pub characters: usize,
    /// The call it is the result of.
    pub result_of: Option<&'a str>,
}

/// One line that is a JSON object.
#[derive(Debug)]
pub struct Line {
    pub entry: Value,
    /// Unix milliseconds.
    pub time: Option<i64>,
    /// The request the line belongs to, by its index.
    pub request: Option<usize>,
}

/// One request and the lines it runs over.
#[derive(Debug)]
pub struct Sent {
    pub usage: Request,
    pub first: usize,
    pub last: usize,
}

/// One tool call.
#[derive(Debug)]
pub struct Call {
    pub name: String,
    pub input: Value,
}

impl Call {
    /// Whether it starts an agent.
    #[must_use]
    pub fn is_agent(&self) -> bool {
        matches!(self.name.as_str(), "Agent" | "Task")
    }

    #[must_use]
    pub fn input(&self, name: &str) -> &str {
        self.input.get(name).and_then(Value::as_str).unwrap_or("")
    }

    /// Whether the call asked to run in the background.
    #[must_use]
    pub fn is_background(&self) -> bool {
        is_set(&self.input, "run_in_background")
    }
}

/// A transcript, read whole.
#[derive(Debug, Default)]
pub struct Transcript {
    pub lines: Vec<Line>,
    pub requests: Vec<Sent>,
    /// Every tool call by its id.
    pub calls: HashMap<String, Call>,
}

fn text_of<'a>(entry: &'a Value, pointer: &str) -> &'a str {
    entry.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

fn is_set(entry: &Value, name: &str) -> bool {
    entry.get(name).and_then(Value::as_bool) == Some(true)
}

/// The blocks of a message whose content is a list.
fn blocks(entry: &Value) -> impl Iterator<Item = &Value> {
    entry
        .pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn block_type(block: &Value) -> &str {
    text_of(block, "/type")
}

/// The text of a content that is a string or a list of blocks; any other
/// block, an image say, has none.
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block_type(block) == "text")
            .map(|block| text_of(block, "/text"))
            .collect(),
        _ => String::new(),
    }
}

fn characters(text: &str) -> usize {
    text.chars().count()
}

/// Text Claude Code writes in the operator's place, with no origin.
fn is_harness_text(text: &str) -> bool {
    [
        "[Request interrupted by user",
        "<local-command-",
        "<bash-stdout>",
    ]
    .iter()
    .any(|start| text.starts_with(start))
}

fn sender(driver: Driver, origin: Option<&Value>, meta: bool, text: &str) -> Sender {
    let origin = origin.unwrap_or(&Value::Null);
    match origin.get("kind").and_then(Value::as_str) {
        Some("human") => Sender::Operator,
        Some("peer") if is_set(origin, "handback") => Sender::Handback,
        Some("peer" | "coordinator") => Sender::Agent,
        Some(NOTICE_KIND) => Sender::Notice,
        Some(_) => Sender::Harness,
        None if meta || is_harness_text(text) => Sender::Harness,
        None if driver == Driver::Loop => Sender::Operator,
        None => Sender::Agent,
    }
}

impl Line {
    /// The line's time to the nanosecond, as Unix nanoseconds.
    #[must_use]
    pub fn nanos(&self) -> Option<i128> {
        text_of(&self.entry, "/timestamp")
            .trim()
            .parse::<jiff::Timestamp>()
            .ok()
            .map(jiff::Timestamp::as_nanosecond)
    }

    /// The message the line brings in, as its sender and its text: a prompt,
    /// or a queued command. A tool result is none.
    #[must_use]
    pub fn message(&self, driver: Driver) -> Option<(Sender, String)> {
        let entry = &self.entry;
        let meta = is_set(entry, "isMeta");
        match text_of(entry, "/type") {
            "user" => {
                let text = content_text(entry.pointer("/message/content")?);
                let beside_result = blocks(entry).any(|block| block_type(block) == "tool_result");
                // An image alone is a message, though it adds no characters.
                let is_message = !text.is_empty()
                    || blocks(entry)
                        .any(|block| !matches!(block_type(block), "text" | "tool_result"))
                    || (text_of(entry, "/origin/kind") == "human" && !beside_result);
                if !is_message {
                    return None;
                }
                let sender = if is_set(entry, "isCompactSummary") {
                    Sender::Harness
                } else {
                    sender(driver, entry.get("origin"), meta || beside_result, &text)
                };
                Some((sender, text))
            }
            "attachment" if text_of(entry, "/attachment/type") == "queued_command" => {
                let attachment = entry.get("attachment")?;
                let text = content_text(attachment.get("prompt")?);
                let sender = match sender(
                    driver,
                    attachment.get("origin"),
                    meta || is_set(attachment, "isMeta"),
                    &text,
                ) {
                    _ if attachment.get("origin").is_none()
                        && text_of(attachment, "/commandMode") == NOTICE_KIND =>
                    {
                        Sender::Notice
                    }
                    sender => sender,
                };
                Some((sender, text))
            }
            _ => None,
        }
    }

    /// The line's origin's `from`: the agent that sent it.
    #[must_use]
    pub fn from(&self) -> &str {
        match text_of(&self.entry, "/origin/from") {
            "" => text_of(&self.entry, "/attachment/origin/from"),
            from => from,
        }
    }

    /// The tool results the line brings in: the call's id, and the text.
    pub fn results(&self) -> impl Iterator<Item = (&str, String)> {
        let user = text_of(&self.entry, "/type") == "user";
        blocks(&self.entry)
            .filter(move |block| user && block_type(block) == "tool_result")
            .map(|block| {
                (
                    text_of(block, "/tool_use_id"),
                    content_text(block.get("content").unwrap_or(&Value::Null)),
                )
            })
    }

    /// The ids of the tool calls the line makes.
    pub fn calls(&self) -> impl Iterator<Item = &str> {
        let made = text_of(&self.entry, "/type") == "assistant";
        blocks(&self.entry)
            .filter(move |block| made && block_type(block) == "tool_use")
            .map(|block| text_of(block, "/id"))
    }

    /// The texts the agent wrote on the line.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let own = text_of(&self.entry, "/type") == "assistant";
        blocks(&self.entry)
            .filter(move |block| own && block_type(block) == "text")
            .map(|block| text_of(block, "/text"))
    }

    /// The ids of the calls whose results the line says failed.
    pub fn failed_calls(&self) -> impl Iterator<Item = &str> {
        blocks(&self.entry)
            .filter(|block| is_set(block, "is_error"))
            .map(|block| text_of(block, "/tool_use_id"))
    }

    /// Whether the line's result of `call`, whose text is `text`, says that
    /// the harness put the call in the background: a command it moved there,
    /// or an agent it launched there. The words count only for the tool the
    /// harness says them of, and on a line with no `toolUseResult`, since any
    /// output may quote them.
    #[must_use]
    pub fn is_backgrounded(&self, call: &Call, text: &str) -> bool {
        let moved = || {
            text.lines().any(|line| {
                line.starts_with("Command ") && line.contains("was moved to the background")
            })
        };
        !text_of(&self.entry, "/toolUseResult/backgroundTaskId").is_empty()
            || text_of(&self.entry, "/toolUseResult/status") == "async_launched"
            || (self.entry.get("toolUseResult").is_none()
                && ((call.is_agent() && self.is_launch(text)) || (call.name == "Bash" && moved())))
    }

    #[must_use]
    pub fn is_compaction(&self) -> bool {
        text_of(&self.entry, "/type") == "system"
            && text_of(&self.entry, "/subtype") == "compact_boundary"
    }

    /// The id a started agent was given, on the result of the call.
    #[must_use]
    pub fn started_agent(&self) -> &str {
        text_of(&self.entry, "/toolUseResult/agentId")
    }

    /// Whether the line only says that a started agent runs on its own.
    fn is_launch(&self, text: &str) -> bool {
        text_of(&self.entry, "/toolUseResult/status") == "async_launched"
            || text.starts_with("Async agent launched")
    }

    /// Whether `text`, the line's result of the agent call `id`, is the
    /// hand-back of an agent that ran in the foreground: it neither only says
    /// that the agent was launched, nor that the call failed.
    #[must_use]
    pub fn is_foreground_handback(&self, id: &str, text: &str) -> bool {
        self.failed_calls().all(|failed| failed != id) && !self.is_launch(text)
    }

    /// What the line added to the context, one for each block or message.
    #[must_use]
    pub fn additions(&self, driver: Driver, calls: &HashMap<String, Call>) -> Vec<Addition<'_>> {
        let mut added = Vec::new();
        let mut add = |source, characters| {
            added.push(Addition {
                source,
                characters,
                result_of: None,
            });
        };
        let entry = &self.entry;
        match text_of(entry, "/type") {
            "assistant" => {
                for block in blocks(entry) {
                    match block_type(block) {
                        "text" => add(Source::Text, characters(text_of(block, "/text"))),
                        "tool_use" => add(
                            Source::Calls,
                            block
                                .get("input")
                                .map_or(0, |input| characters(&input.to_string())),
                        ),
                        _ => {}
                    }
                }
            }
            "user" => {
                added.extend(self.results().map(|(id, text)| {
                    let agent = calls.get(id).is_some_and(Call::is_agent);
                    let source = if agent && !self.is_launch(&text) {
                        Source::Handbacks
                    } else {
                        Source::Results
                    };
                    Addition {
                        source,
                        characters: characters(&text),
                        result_of: Some(id),
                    }
                }));
            }
            "attachment" => {
                let kind = text_of(entry, "/attachment/type");
                let uncounted = kind == "queued_command"
                    || kind == "prompt_snapshot"
                    || kind.starts_with("deferred_tools");
                if let Some(attachment) = entry.get("attachment").filter(|_| !uncounted) {
                    add(Source::Harness, characters(&attachment.to_string()));
                }
            }
            _ => {}
        }
        if let Some((sender, text)) = self.message(driver) {
            added.push(Addition {
                source: sender.source(),
                characters: characters(&text),
                result_of: None,
            });
        }
        added
    }
}

impl Transcript {
    /// Whether `entry`, a line of `request`, is one already read, written
    /// again: each of its blocks was read on a line of the request, and more
    /// than their text tells it. A response may say the same text twice, but
    /// it never gives a block's own id or signature twice, nor starts over
    /// after a message to it.
    fn repeats(&self, request: usize, entry: &Value) -> bool {
        let sent = &self.requests[request];
        let read = &self.lines[sent.first..];
        let known = |block: &Value| {
            read.iter()
                .filter(|line| line.request == Some(request))
                .flat_map(|line| blocks(&line.entry))
                .any(|known| known == block)
        };
        let marked = |block: &Value| {
            ["/id", "/signature"]
                .iter()
                .any(|mark| !text_of(block, mark).is_empty())
        };
        let prompted = || {
            self.lines[sent.last..].iter().any(|line| {
                line.message(Driver::Loop)
                    .is_some_and(|(sender, _)| sender != Sender::Harness)
            })
        };
        blocks(entry).next().is_some()
            && blocks(entry).all(known)
            && (blocks(entry).any(marked) || prompted())
    }

    /// Read a transcript; `None` when no line of it is a JSON object. What
    /// Claude Code writes in the agent's place, an API error say, is skipped.
    #[must_use]
    pub fn read(text: &str) -> Option<Self> {
        let mut read = Self::default();
        let mut found = false;
        let mut uuids = HashSet::new();
        let mut known = HashSet::new();
        // The request whose lines are being read.
        let mut open: Option<usize> = None;
        for line in text.lines() {
            let Ok(entry @ Value::Object(_)) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            found = true;
            if text_of(&entry, "/message/model") == SYNTHETIC {
                continue;
            }
            if let Some(uuid) = entry.get("uuid").and_then(Value::as_str)
                && !uuids.insert(uuid.to_owned())
            {
                continue;
            }
            let at = read.lines.len();
            let mut line = Line {
                time: millis(text_of(&entry, "/timestamp")),
                request: None,
                entry,
            };
            if line.is_compaction() {
                open = None;
            } else if text_of(&line.entry, "/type") == "assistant" {
                if let Some(id) = request_id(&line.entry, true) {
                    if known.contains(id) {
                        // A line of an earlier request, or of this one,
                        // written again counts for nothing.
                        let Some(request) = open.filter(|open| {
                            read.requests[*open].usage.id == id && !read.repeats(*open, &line.entry)
                        }) else {
                            continue;
                        };
                        read.requests[request].last = at;
                        line.request = Some(request);
                    } else if let Some(usage) = read_request(&line.entry, true) {
                        known.insert(id.to_owned());
                        open = Some(read.requests.len());
                        line.request = open;
                        read.requests.push(Sent {
                            usage,
                            first: at,
                            last: at,
                        });
                    }
                }
                for block in blocks(&line.entry).filter(|block| block_type(block) == "tool_use") {
                    read.calls.insert(
                        text_of(block, "/id").to_owned(),
                        Call {
                            name: text_of(block, "/name").to_owned(),
                            input: block.get("input").cloned().unwrap_or_default(),
                        },
                    );
                }
            }
            read.lines.push(line);
        }
        found.then_some(read)
    }
}
