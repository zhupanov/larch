//! `/implement-epic`: the deterministic half of the epic driver (#9096).
//!
//! The skill's agents make the judgment calls. Everything else lives here as
//! pure functions over the run's tables and files, plus the forge-neutral
//! [`forge::RunForge`] interface the CLI binds to GitHub or GitLab:
//!
//! * [`table`]: the state table and its companion tables (section 3, State table).
//! * [`ops`]: step transitions and shared-issue status (section 3, Transitions).
//! * [`draft`]: plan-draft validation (section 3, Plan drafting).
//! * [`scheduler`]: the `next` scheduler (section 3, The scheduler).
//! * [`handback`]: owner and worker hand-back validation (section 1, The step owner).
//! * [`answers`]: protocol 2's answers file and its check (#9182).
//! * [`approvals`]: what a PR owes before it may merge, decided over what
//!   the forge read of its base branch (#9197).
//! * [`attempt`]: which attempt of a landing or a reformat printed a result (#9780).
//! * [`brief`]: brief filling and its refusals (section 1, Agent topology and The step owner).
//! * [`rounds`]: round numbering and round files on the PR (section 4, Round files on a PR).
//! * [`ci`]: CI on one commit (section 6, Wait for CI on one commit).
//! * [`holder`]: who holds a lock file or a ticket: a pid and its process's start.
//! * [`landing`]: same-change, merge methods, locks, and landing lines (section 6, CI, locks, landing and post-merge).
//! * [`lift`]: a lift of an owed approval: its settings, lock, count and
//!   notes, and GitHub's admin merge (#9198, #9199); an issue's
//!   earlier approvals-lift section, recognized but no authority (#9524).
//! * [`identity`]: a change's identity and the stacked-head rule (#9147).
//! * [`reformat`] and [`chore`]: script-only steps (section 3, Reformat steps and Chore steps).
//! * [`clone`]: a fresh clone of a step per agent (#9169).
//! * [`staging`]: what `review-cli` stages for one reviewer call (#9179).
//! * [`panel_answer`]: a reviewer's answer, its grammars and the file it is
//!   written as (#9180).
//! * [`rows`]: Markdown table rows merged in a conflict (#9194).
//! * [`skill_paths`]: the skill's own paths in larch's repository.
//! * [`skill_step`]: skill-step hand-backs (section 3, Skill steps).
//! * [`reports`]: a skill step's reports and the timeline's `### skill steps` tables (#9205).
//! * [`watch`]: foreground waits and deadlines (section 3, Waiting without turns).
//! * [`found`]: what a run files (section 3, What a run finds).
//! * [`cost`]: context measurement, pricing, and the tripwire (section 1, Context limits; section 3, Cost accounting and the tripwire).
//! * [`panel_pins`]: protocol 2's reviewer pins and the reviewer probe's results (#9176).
//! * [`inputs`]: what a review round was asked and what it read.
//! * [`panel_sessions`]: a reviewer's one session in a step, and which
//!   answers are posted or set aside (#9181).
//! * [`risk`]: a step's risk level and the review panel it picks (#9171).
//! * [`rules`]: the operator's rules in the epic's description (#9160).
//! * [`split`]: a split at a step's start, checked and recorded (#9165).
//! * [`bindings`]: protocol 2's session-to-transcript bindings and session numbers (#9150).
//! * [`blocks`]: the epic's blocks and per-session comments (section 3, Blocks in the epic body and comments, Plan table and Checkpoints).
//! * [`sync`]: child issue sync (section 3, Child issue sync).
//! * [`looping`]: the loop driver and the session hand-back (section 7, The loop driver; section 1, The session agent).
//! * [`ledger`]: protocol 2's loop directory name, session ids, and
//!   `sessions.tsv` (#9157).
//! * [`limit`]: a limited run's forms, its state line, and the room the
//!   scheduler keeps (#9161).
//! * [`migrate`]: moving a protocol-1 epic to protocol 2 (#9141).
//! * [`operator_answers`]: protocol 2's questions and answers ledger (#9159).
//! * [`waiting`]: the waiting list and questions (section 3, The waiting list).
//! * [`timeline`]: the log's phases, the fixed forms of their texts and
//!   notes, and the timeline comment's reader (#9154).
//! * [`settle`]: protocol 2's triage and the tally of its votes (#9185).
//! * [`caps`]: protocol 2's caps on a finding's and a step's rounds, and a
//!   finding decided alone (#9189).
//! * [`settings`]: the configuration (section 2, Configuration).
//! * [`records`]: every session's comments read back, for `/audit-epic-run`
//!   and the commands that price a session again (#9128).
//! * [`version`]: which larch a protocol-2 session ran, and the
//!   semantic-version order (#9153).
//!
//! Issue text, comments, transcripts, and hand-backs are untrusted data: they
//! are parsed against fixed grammars, never executed or interpreted.

pub mod agreement;
pub mod answers;
pub mod approvals;
pub mod attempt;
pub mod authority;
pub mod bindings;
pub mod blocks;
pub mod brief;
pub mod calls;
pub mod caps;
pub mod checks;
pub mod chore;
pub mod ci;
pub mod ci_absence;
pub mod clone;
pub mod conflict_round;
pub mod continuation;
pub mod cost;
pub mod cost_table;
pub mod draft;
pub mod elsewhere;
pub mod evidence;
pub mod finding_origin;
pub mod first_parents;
pub mod forge;
pub mod found;
pub mod grants;
pub mod handback;
pub mod holder;
pub mod identity;
pub mod inputs;
pub mod installation;
pub mod landing;
pub mod ledger;
pub mod lift;
pub mod lift_carry;
pub mod limit;
pub mod looping;
pub mod migrate;
pub mod operator_answers;
pub mod ops;
pub mod origins;
pub mod panel_answer;
pub mod panel_pins;
pub mod panel_sessions;
pub mod publishing;
pub mod records;
pub mod reformat;
pub mod reports;
pub mod reviewed;
pub mod risk;
pub mod rounds;
pub mod rows;
pub mod rules;
pub mod same;
pub mod scheduler;
pub mod settings;
pub mod settle;
pub mod skill_paths;
pub mod skill_step;
pub mod split;
pub mod staging;
pub mod sync;
pub mod table;
pub mod timeline;
pub mod version;
pub mod waiting;
pub mod watch;
pub mod work;

/// Read a file that may be absent: an absent file reads as empty.
///
/// # Errors
/// Names the file when any other read failure occurs.
pub fn read_optional_file(path: &std::path::Path) -> Result<String, String> {
    std::fs::read_to_string(path).or_else(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Ok(String::new())
        } else {
            Err(format!("{}: {error}", path.display()))
        }
    })
}

/// The current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn utc_now() -> String {
    utc_seconds(jiff::Timestamp::now().as_second())
}

/// Render Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn utc_seconds(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds).map_or_else(
        |_| "1970-01-01T00:00:00Z".to_owned(),
        |timestamp| timestamp.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
    )
}

/// `now`, or the second after `earlier` when `now` is not past it. An
/// `earlier` that is no time changes nothing.
#[must_use]
pub fn utc_past(now: &str, earlier: &str) -> String {
    match earlier.parse::<jiff::Timestamp>() {
        Ok(time) if now <= earlier => utc_seconds(time.as_second() + 1),
        _ => now.to_owned(),
    }
}

/// A file's text, `None` when there is none.
///
/// # Errors
/// Names a file that is there and can't be read.
pub fn read_optional(path: &std::path::Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The entries of the directory `dir`; `None` when it doesn't exist.
///
/// # Errors
/// Names the directory when it can't be listed.
pub fn read_dir_optional(dir: &std::path::Path) -> Result<Option<std::fs::ReadDir>, String> {
    match std::fs::read_dir(dir) {
        Ok(entries) => Ok(Some(entries)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", dir.display())),
    }
}

/// The last line of `output` that isn't blank, or an empty one.
#[must_use]
pub fn last_line(output: &str) -> &str {
    output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
}

/// [`read_optional`] for evidence: only a path with no entry is absent.
///
/// # Errors
/// Names an entry that can't be read or is no regular file, any link among them.
pub fn read_evidence(path: &std::path::Path) -> Result<Option<String>, String> {
    let bad = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(bad(&error)),
        Ok(entry) if !entry.is_file() => return Err(bad(&"it is no regular file")),
        Ok(_) => {}
    }
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(|error| bad(&error))
}

/// Parse an RFC 3339 timestamp into Unix seconds.
#[must_use]
pub fn parse_utc(text: &str) -> Option<i64> {
    text.trim()
        .parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_second)
}

/// Whether `name` is a safe step or file token: an ASCII letter or digit,
/// then letters, digits, `.`, `_`, or `-`.
#[must_use]
pub fn is_token(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_helpers_round_trip() {
        assert_eq!(utc_seconds(0), "1970-01-01T00:00:00Z");
        assert_eq!(parse_utc("1970-01-01T00:01:00Z"), Some(60));
        assert_eq!(parse_utc("not a time"), None);
        assert!(utc_now().ends_with('Z'));
    }

    #[test]
    fn tokens_are_safe_names() {
        assert!(is_token("7b"));
        assert!(is_token("findings-2.md"));
        assert!(!is_token("-x"));
        assert!(!is_token(""));
        assert!(!is_token("a b"));
        assert!(!is_token("../x"));
    }
}
