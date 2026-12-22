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
pub const NO_FOUND: &str = "No found list: the state block has none, so the bugs are unknown.";
