//! A Claude Code transcript, read line by line: its requests as
//! `/implement-epic` prices them, and what each line added to the context.

use crate::implement_epic::cost::{NOTICE_KIND, Request, driver::millis, read_request, request_id};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Whose transcript it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Driver {
    Loop,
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

/// One line that is a JSON object.
#[derive(Debug)]
pub struct Line {
    pub entry: Value,
    /// Unix milliseconds.
    pub time: Option<i64>,
    /// The request the line belongs to, by its index.
    pub request: Option<usize>,
    /// A line of an earlier request, written again: it counts for nothing.
    replayed: bool,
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
    /// The message the line brings in, as its sender and its text: a prompt,
    /// or a queued command. A tool result is none.
    #[must_use]
    pub fn message(&self, driver: Driver) -> Option<(Sender, String)> {
        let entry = &self.entry;
        let meta = is_set(entry, "isMeta");
        match text_of(entry, "/type") {
            "user" => {
                let text = content_text(entry.pointer("/message/content")?);
                if text.is_empty() {
                    return None;
                }
                let beside_result = blocks(entry).any(|block| block_type(block) == "tool_result");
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
        let made = !self.replayed && text_of(&self.entry, "/type") == "assistant";
        blocks(&self.entry)
            .filter(move |block| made && block_type(block) == "tool_use")
            .map(|block| text_of(block, "/id"))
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

    /// The characters the line added to the context, by source.
    pub fn add_to(
        &self,
        driver: Driver,
        calls: &HashMap<String, Call>,
        added: &mut [usize; SOURCES],
    ) {
        let mut add = |source: Source, count: usize| added[source as usize] += count;
        let entry = &self.entry;
        match text_of(entry, "/type") {
            "assistant" if !self.replayed => {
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
                for (id, text) in self.results() {
                    let agent = calls.get(id).is_some_and(Call::is_agent);
                    let source = if agent && !self.is_launch(&text) {
                        Source::Handbacks
                    } else {
                        Source::Results
                    };
                    add(source, characters(&text));
                }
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
            add(sender.source(), characters(&text));
        }
    }
}

impl Transcript {
    /// Read a transcript; `None` when no line of it is a JSON object.
    #[must_use]
    pub fn read(text: &str) -> Option<Self> {
        let mut read = Self::default();
        let mut uuids = HashSet::new();
        let mut known = HashSet::new();
        // The request whose lines are being read.
        let mut open: Option<usize> = None;
        for line in text.lines() {
            let Ok(entry @ Value::Object(_)) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(uuid) = entry.get("uuid").and_then(Value::as_str)
                && !uuids.insert(uuid.to_owned())
            {
                continue;
            }
            let at = read.lines.len();
            let mut line = Line {
                time: millis(text_of(&entry, "/timestamp")),
                request: None,
                replayed: false,
                entry,
            };
            if line.is_compaction() {
                open = None;
            } else if text_of(&line.entry, "/type") == "assistant" {
                if let Some(id) = request_id(&line.entry, true) {
                    if known.contains(id) {
                        line.request = open.filter(|open| read.requests[*open].usage.id == id);
                        line.replayed = line.request.is_none();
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
                if let Some(request) = line.request {
                    read.requests[request].last = at;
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
        (!read.lines.is_empty()).then_some(read)
    }
}
