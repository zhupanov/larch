//! The fixed sentences: what a section says in place of a table that can't be
//! computed. Each names what is missing in larch's own terms.

pub const NONE: &str = "None.";
pub const NO_SESSIONS: &str = "No session in the epic: no run of /implement-epic has recorded one, so there is nothing to count.";
pub const NO_COST_ROWS: &str = "No cost row in the sessions covered: no costs comment of theirs gave one, so there is nothing to price.";
pub const NO_COSTS: &str = "No session has a readable costs block.";
pub const NO_RECURRING: &str = "None: no anomaly shows in two or more sessions.";
pub const NO_REDONE: &str =
    "None: no step got a new owner right after a drained or broken session it was under way in.";
pub const NO_STALLED: &str = "None: no step shows in 3 or more sessions.";
pub const STEP_KINDS: &str =
    "Step kinds come from the final state table; `run` is the loop driver and session agents.";
pub const NO_STATE: &str = "No state block in the epic: no run of /implement-epic has written one, so there are no steps to charge, and no review figures.";
pub const STATE_UNREAD: &str =
    "The epic's state block can't be read, so there are no steps to charge, and no review figures.";
pub const NO_SKILL_STATE: &str = "No state in the epic: no skill step to read.";
pub const SKILL_STATE_UNREAD: &str = "The epic's state block can't be read: no skill step to read.";
pub const NO_SKILL_STEP: &str = "No skill step in the state.";
pub const NO_FOUND: &str = "No found list: the state block has none, so the bugs are unknown.";
pub const NO_TIMELINE: &str = "No timeline in the epic: no checkpoint has recorded a step owner's log, so the steps' phases and their durations are unknown.";
pub const NO_WAITS: &str = "No wait line in the timeline: the pipelines' times are unknown.";
pub const NO_LANDING: &str =
    "No landing took a lock in the timeline: the pipelines a landing waited on are unknown.";
pub const NO_CONFLICT: &str = "No note `landing: ends conflict <PR>: <why>` in the timeline: no landing ended in conflict, or each was logged before the note existed; paths and resolution unknown.";
pub const NO_REQUEST: &str =
    "No lock request by its waiter in the timeline: the overtakes are unknown.";
pub const NO_MERGED: &str = "No merged line in the timeline: the run's merges into each default branch, and others' meanwhile, are unknown.";
pub const NO_CHECKPOINTS: &str = "No checkpoint lines: the pauses are unknown.";
pub const NONE_ASKED: &str = "None asked.";
pub const NO_QUESTIONS: &str =
    "No timeline in the epic: the questions to the operator are unknown.";
pub const ONE_SESSION: &str = "None: fewer than two sessions ran the steps.";
pub const FIRST_SESSIONS: &str = "None: these sessions are the first that ran the steps.";
pub const NOTHING_AGAINST: &str = "One session covered: nothing to compare it with.";
pub const NO_WORK: &str = "None asked, and no agent's work names a question.";
pub const NO_WORK_KNOWN: &str =
    "No timeline in the epic, and no agent's work names a question: the questions are unknown.";
pub const NO_ANOMALIES: &str = "No anomalies recorded in the epic: no session logged one, or the run predates the record. The anomalies are unknown.";
pub const NO_COVERED_ANOMALY: &str = "None in the sessions covered.";
pub const NO_ANOMALIES_TABLE: &str = "Unknown: the audit was read before the anomalies were.";
pub const NO_SKILL_TABLE: &str = "Unknown: the audit was read before the sessions' skills were.";
pub const NO_COMMITS_TABLE: &str = "Unknown: the audit was read before the skill's commits were.";
pub const COMMITS_UNREAD: &str =
    "Unknown: the upstream repository couldn't answer for the skill's commits.";
pub const NO_MARK_EVIDENCE: &str =
    "unknown for these sessions: no mark evidence, read the epic again";
pub const MARKS_UNKNOWN: &str =
    "Unknown: the commits' marks are unknown for these sessions, read the epic again.";
pub const NO_LOOK_ISSUE: &str = "None: no commit marked worth a look closes or names an issue.";
pub const NO_ISSUES_TABLE: &str = "Unknown: the audit was read before the issues' states were.";

/// The anomalies comments of `keys` can't be read.
#[must_use]
pub fn anomalies_unread(keys: &str) -> String {
    format!("Unknown: the anomalies of {keys}, whose anomalies comment can't be read.")
}

pub const NO_CONTEXTS: &str = "No contexts table: read ran before it read the drivers' transcripts, so what filled the contexts is unknown.";
pub const NO_COMPACTIONS: &str = "No compactions table: read ran before it read the drivers' transcripts, so the compactions are unknown.";
pub const NO_DRIVERS: &str = "No drivers table: read ran before it read the drivers' transcripts, so the openings and drains are unknown.";
pub const NO_LOOP: &str = "None: no session ran under the loop driver.";
pub const NO_LOOP_REQUESTS: &str = "No table of the loop driver's turns or requests: read ran before it read the drivers' transcripts, so what they were spent on is unknown.";
pub const NO_LOOP_TURNS: &str = "No table of the loop driver's turns or requests: read ran before it read the drivers' transcripts, so the operator's messages are unknown.";
pub const NO_OPERATOR_TURN: &str = "None: no turn of the operator's in any loop driver's interval.";
pub const NO_VERSIONS: &str = "No skills table: read ran before it read each session's skill version, so the versions are unknown.";

/// `--session` left out every skill step of the state.
#[must_use]
pub fn no_selected_skill_step(keys: &str) -> String {
    format!(
        "None of the state's skill steps was worked in {keys}: no agent of theirs was charged to one, and they recorded no hand-back or report of one."
    )
}

/// No step the agents of `keys` were charged to is in the timeline.
#[must_use]
pub fn no_selected_step(keys: &str) -> String {
    format!(
        "None of the steps the agents of {keys} were charged to has a line in the epic's timeline, so their phases and their durations are unknown."
    )
}

/// `--session` left out all `lines` wait lines and forge-timed pipeline lines.
#[must_use]
pub fn no_covered_wait(lines: usize) -> String {
    format!(
        "None of the timeline's {lines} wait lines and pipeline lines timed by the forge fell in the sessions covered: each fell in another session, or before any."
    )
}

/// None of the `requests` for a landing lock has a known end.
#[must_use]
pub fn no_ended_request(requests: usize) -> String {
    format!(
        "Unknown: none of the {requests} requests by their waiter has a known end, so none could be compared."
    )
}

/// None of the `requests` with a known end overtook another.
#[must_use]
pub fn no_overtake(requests: usize) -> String {
    format!(
        "None: of the {requests} requests by their waiter with a known end, none took the lock before a request of its project that asked earlier."
    )
}

/// What follows either when `requests` more have no known end.
#[must_use]
pub fn compared_with_none(requests: usize) -> String {
    format!(" The {requests} below, with no known end, were compared with none.")
}
