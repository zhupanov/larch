//! How a session ended, by what its records show, and how a tripped tripwire
//! reads.

use crate::implement_epic::{cost::TripLine, records::Costs, work};

/// How a session ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ending {
    Broken,
    Done,
    Tripwire,
    Drained,
    Limit,
    Blocked,
}

impl Ending {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Broken => "broken",
            Self::Done => "done",
            Self::Tripwire => "tripwire",
            Self::Drained => "drained",
            Self::Limit => "limit",
            Self::Blocked => "blocked",
        }
    }
}

/// The record that a session agent went over its context limit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Drain {
    /// Protocol 2's drain line.
    At { time: String, tokens: String },
    /// Protocol 1's `context <tokens> over` line.
    Context(u64),
    /// Protocol 1's last driver line, in a record from before its context line.
    Driver { tokens: u64, limit: u64 },
}

impl Drain {
    /// What a protocol-1 costs comment records of it.
    #[must_use]
    pub fn of_protocol_1(costs: &Costs, limit: u64) -> Option<Self> {
        if let Some((tokens, over)) = costs.context {
            return over.then_some(Self::Context(tokens));
        }
        let tokens = costs.driver.last()?.tokens;
        (tokens >= limit).then_some(Self::Driver { tokens, limit })
    }

    fn why(&self) -> String {
        match self {
            Self::At { time, tokens } => {
                format!("the session agent drained at {time}, at {tokens} tokens")
            }
            Self::Context(tokens) => format!("the session agent reached {tokens} tokens"),
            Self::Driver { tokens, limit } => {
                format!("the last driver line shows {tokens} tokens, at least the {limit} limit")
            }
        }
    }
}

/// What the records show of a session's end.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Signs<'a> {
    /// One of its comments is missing or unreadable.
    pub unreadable: bool,
    /// It is the epic's last session.
    pub last: bool,
    /// The epic is open.
    pub open: bool,
    /// Its costs comment's last tripwire line.
    pub trip: Option<&'a TripLine>,
    pub drain: Option<Drain>,
    /// The `--limit` of the run whose steps all started, with none under way.
    pub limit: Option<usize>,
}

/// How the session ended, and why: the first rule that matches.
#[must_use]
pub fn ending(signs: &Signs<'_>) -> (Ending, String) {
    if signs.unreadable {
        let why = "a block is missing or unreadable (see its faults)";
        return (Ending::Broken, why.to_owned());
    }
    if signs.last && !signs.open {
        let why = "the last session, and the epic is closed";
        return (Ending::Done, why.to_owned());
    }
    if let Some(TripLine::Tripped { which, figure }) = signs.trip {
        let why = if is_average(which) {
            format!("the {which} average was {figure} USD per step")
        } else {
            own_cost(which, figure)
        };
        return (Ending::Tripwire, why);
    }
    if let Some(drain) = &signs.drain {
        return (Ending::Drained, drain.why());
    }
    if let Some(n) = signs.limit.filter(|_| signs.last) {
        let why = format!("the run started its {n} steps and none is under way (--limit {n})");
        return (Ending::Limit, why);
    }
    let why = if signs.last {
        "the epic is open and no later session ran: blocked, denied, or still running"
    } else {
        "it neither drained nor broke, and a later session ran"
    };
    (Ending::Blocked, why.to_owned())
}

/// Whether a tripped line gives an average, rather than what one step or work
/// cost (#9354).
fn is_average(which: &str) -> bool {
    ["finished", "started", "skills"].contains(&which)
}

fn own_cost(which: &str, figure: &str) -> String {
    let what = if work::is_key(which) { "work" } else { "step" };
    format!("{what} {which} cost {figure} USD")
}

/// The tripwire's outcome in a session, from its last tripwire line.
#[must_use]
pub fn tripwire(trip: Option<&TripLine>) -> String {
    match trip {
        None => "not recorded".to_owned(),
        Some(TripLine::Ok) => "ok".to_owned(),
        Some(TripLine::CantTell { missing }) => format!("can't tell: {missing}"),
        Some(TripLine::Tripped { which, figure }) if is_average(which) => {
            format!("tripped: {which} average {figure} USD")
        }
        Some(TripLine::Tripped { which, figure }) => {
            format!("tripped: {}", own_cost(which, figure))
        }
    }
}
