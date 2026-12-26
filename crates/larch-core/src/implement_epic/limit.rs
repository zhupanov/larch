//! A limited run (`--limit <n>`, #9161), protocol 2 only.
//!
//! The forms of the limit, the state block's limit line, which `step start`
//! counts, and the room the scheduler keeps so that every counted step can
//! merge.
//!
//! Every function here is pure; the CLI owns the loop's and the run's files.

use super::is_token;
use super::table::{StateTable, Step, StepKind, StepState, reference_step};
use std::collections::BTreeSet;

/// A run's limit: at most `n` steps started from `todo` since `since`, the
/// limited run's first start (`YYYYMMDDTHHMMSSZ`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunLimit {
    pub n: usize,
    pub since: String,
}

/// The skill's `--limit` value: `[1-9][0-9]*`.
///
/// # Errors
/// Names the value and the form it wants.
pub fn parse_count(value: &str) -> Result<usize, String> {
    let well_formed = value.as_bytes().first().is_some_and(|first| *first != b'0')
        && value.bytes().all(|byte| byte.is_ascii_digit());
    well_formed
        .then(|| value.parse::<usize>().ok())
        .flatten()
        .ok_or_else(|| format!("--limit is {value}: want a number of steps, 1 or more"))
}

/// Whether `text` is a start time `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn is_since(text: &str) -> bool {
    text.len() == 16 && super::blocks::key_started(text).is_some()
}

impl RunLimit {
    /// Parse `start-run`'s `--limit <n>/<since>`.
    ///
    /// # Errors
    /// Names the value and the form it wants.
    pub fn parse(value: &str) -> Result<Self, String> {
        let refused = || format!("--limit is {value}: want <n>/<since>");
        let (count, since) = value.split_once('/').ok_or_else(refused)?;
        let n = parse_count(count).map_err(|_| refused())?;
        if !is_since(since) {
            return Err(refused());
        }
        Ok(Self {
            n,
            since: since.to_owned(),
        })
    }

    /// `<n>/<since>`.
    #[must_use]
    pub fn render(&self) -> String {
        format!("{}/{}", self.n, self.since)
    }
}

/// The limit and its counted steps, as the state block keeps them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StateLimit {
    pub limit: RunLimit,
    pub started: Vec<String>,
}

/// The line under the state block's limit line.
pub const LIMIT_NOTE: &str = "(this run, `/implement-epic --limit`, starts at most that many steps: each it has started counts, a blocked or dropped one too, and none that was under way when it began)";

pub(crate) const PREFIX: &str = "Limit: ";

/// The state block's two limit lines, each ending in a line break.
#[must_use]
pub fn render_state_lines(kept: &StateLimit) -> String {
    let started = if kept.started.is_empty() {
        "-".to_owned()
    } else {
        kept.started.join(", ")
    };
    format!(
        "{PREFIX}{} steps from {}; started: {started}\n{LIMIT_NOTE}\n",
        kept.limit.n, kept.limit.since
    )
}

/// The limit line of a `state` block's content, read before its first
/// table; `None` without one or with one of another form.
#[must_use]
pub fn read_state_line(content: &str) -> Option<StateLimit> {
    state_line(content).ok().flatten()
}

/// [`read_state_line`], a malformed line told from none.
///
/// # Errors
/// Gives a malformed limit line and its note as they stand, or the note alone
/// when the line above it is gone.
pub fn state_line(content: &str) -> Result<Option<StateLimit>, String> {
    let kept: Vec<&str> = content
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with("```"))
        .filter(|line| line.starts_with(PREFIX.trim_end()) || *line == LIMIT_NOTE)
        .collect();
    kept.first().map_or(Ok(None), |line| {
        parse_state_line(line)
            .map(Some)
            .ok_or_else(|| kept.join("\n"))
    })
}

fn parse_state_line(line: &str) -> Option<StateLimit> {
    let line = line.strip_prefix(PREFIX)?;
    let (head, started) = line.split_once("; started: ")?;
    let (count, since) = head.split_once(" steps from ")?;
    let limit = RunLimit::parse(&format!("{count}/{since}")).ok()?;
    let started: Vec<String> = if started.trim() == "-" {
        Vec::new()
    } else {
        started
            .split(", ")
            .map(|name| name.trim().to_owned())
            .collect()
    };
    if !started.iter().all(|name| is_token(name)) {
        return None;
    }
    Some(StateLimit { limit, started })
}

/// Whether `step start` of `step` counts against a limit: a step started
/// from `todo` that is no chore and no person step.
#[must_use]
pub fn counts_at_start(step: &Step) -> bool {
    step.state == StepState::Todo && !matches!(step.kind, StepKind::Chore | StepKind::Person)
}

/// The first step the run started from `todo` that `counted` lacks.
///
/// That is a step on the run's `started` list, under way or past it in
/// `table`, and still `todo` in, or not yet in, the `saved` table of the
/// epic's description.
#[must_use]
pub fn uncounted_start<'a>(
    table: &'a StateTable,
    saved: Option<&StateTable>,
    started: &[String],
    counted: &[String],
) -> Option<&'a str> {
    let saved = saved?;
    table
        .steps
        .iter()
        .filter(|step| {
            step.state != StepState::Todo
                && !matches!(step.kind, StepKind::Chore | StepKind::Person)
                && started.contains(&step.name)
                && !counted.contains(&step.name)
        })
        .find(|step| {
            saved
                .get(&step.name)
                .is_none_or(|kept| kept.state == StepState::Todo)
        })
        .map(|step| step.name.as_str())
}

/// One `next` pass's room under a limit: what is left of `n`, and the steps
/// already paid for, counted or reserved.
pub struct Room<'a> {
    table: &'a StateTable,
    spent: BTreeSet<&'a str>,
    reserved: BTreeSet<&'a str>,
    /// The uncounted steps under way whose owed steps didn't fit: none can
    /// merge within the limit.
    stranded: BTreeSet<&'a str>,
    spare: usize,
    /// A step was held for want of room this pass.
    pub held: bool,
}

impl<'a> Room<'a> {
    /// The pass's room: `n` less the counted steps and the fresh ones on the
    /// running list (a scripted job started before its count), less the room
    /// each of those not finished needs to merge, then the room each other
    /// step under way (`doing`, `review` or `agreed`) needs, when it fits: an
    /// uncounted step whose owed steps don't fit reserves none, and they cost
    /// as fresh steps; it is stranded, unable to merge within the limit. The
    /// counted steps come first, since their owed steps fitted when they
    /// started, so no uncounted step takes their room.
    #[must_use]
    pub fn new(
        table: &'a StateTable,
        n: usize,
        counted: &'a [String],
        running: &BTreeSet<&str>,
    ) -> Self {
        let mut room = Self {
            table,
            spent: counted.iter().map(String::as_str).collect(),
            reserved: BTreeSet::new(),
            stranded: BTreeSet::new(),
            spare: 0,
            held: false,
        };
        for step in &table.steps {
            if running.contains(step.name.as_str()) && room.fresh(step) {
                room.spent.insert(step.name.as_str());
            }
        }
        let mut spare = n.saturating_sub(room.spent.len());
        let owing: Vec<&'a Step> = room
            .spent
            .iter()
            .filter_map(|name| table.get(name))
            .chain(
                table
                    .steps
                    .iter()
                    .filter(|step| under_way(step) && !room.spent.contains(step.name.as_str())),
            )
            .filter(|step| !finished(step))
            .collect();
        for step in owing {
            let owed = room.owed(step);
            if owed.len() <= spare {
                spare -= owed.len();
                room.reserved.extend(owed);
            } else if !room.spent.contains(step.name.as_str()) {
                room.stranded.insert(step.name.as_str());
            }
        }
        room.spare = spare;
        room
    }

    /// What is left of the limit.
    #[must_use]
    pub const fn spare(&self) -> usize {
        self.spare
    }

    /// Whether every step paid for is `done`, `dropped` or `merged`.
    #[must_use]
    pub fn paid_finished(&self) -> bool {
        self.spent
            .iter()
            .all(|name| self.table.get(name).is_none_or(finished))
    }

    /// Whether a step under way can still merge within the limit: one
    /// `doing`, `review` or `agreed` that is not stranded.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.table
            .steps
            .iter()
            .any(|step| under_way(step) && !self.stranded.contains(step.name.as_str()))
    }

    /// A step the limit counts and has not paid for: `todo`, no chore or
    /// person step, not counted.
    #[must_use]
    pub fn fresh(&self, step: &Step) -> bool {
        counts_at_start(step) && !self.spent.contains(step.name.as_str())
    }

    /// Whether a ready fresh `step` may start: a reserved one is paid for
    /// already; any other costs one place and one for each step it owes.
    #[must_use]
    pub fn affords(&self, step: &Step) -> bool {
        self.reserved.contains(step.name.as_str()) || self.spare > self.owed(step).len()
    }

    /// The fresh `step` started: it and the steps it owes are paid for.
    pub fn start(&mut self, step: &'a Step) {
        if self.reserved.remove(step.name.as_str()) {
            self.spent.insert(step.name.as_str());
            return;
        }
        let owed = self.owed(step);
        self.spare = self.spare.saturating_sub(1 + owed.len());
        self.spent.insert(step.name.as_str());
        self.reserved.extend(owed);
    }

    /// The fresh steps `step` needs merged or started before it can merge,
    /// not yet paid for: over its `merge_after` and `blocked_by` (an
    /// `<step>:agreed` entry read as the step), skipping a step seen, and one
    /// `done`, `dropped` or `merged`, the walk going on through every step it
    /// reaches, chores too.
    fn owed(&self, step: &'a Step) -> Vec<&'a str> {
        let mut seen: BTreeSet<&str> = BTreeSet::from([step.name.as_str()]);
        let mut queue: Vec<&'a str> = entries(step).collect();
        let mut owed = Vec::new();
        while let Some(item) = queue.pop() {
            let (name, _) = reference_step(item);
            if name == "-" || !seen.insert(name) {
                continue;
            }
            let Some(reached) = self.table.get(name) else {
                continue;
            };
            if finished(reached) {
                continue;
            }
            if self.fresh(reached) && !self.reserved.contains(name) {
                owed.push(reached.name.as_str());
            }
            queue.extend(entries(reached));
        }
        owed
    }
}

fn entries(step: &Step) -> impl Iterator<Item = &str> {
    step.merge_after
        .iter()
        .chain(&step.blocked_by)
        .map(String::as_str)
}

const fn under_way(step: &Step) -> bool {
    matches!(
        step.state,
        StepState::Doing | StepState::Review | StepState::Agreed
    )
}

const fn finished(step: &Step) -> bool {
    matches!(
        step.state,
        StepState::Done | StepState::Dropped | StepState::Merged
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::scheduler::{self, Inputs, Limit};
    use crate::implement_epic::table::{WaitingKind, WaitingRow, list};
    use std::collections::BTreeMap;

    fn step(name: &str, kind: StepKind, state: StepState) -> Step {
        let mut step = Step::new(name, kind, Some(&format!("acme/widgets#{}", name.len())));
        step.state = state;
        step
    }

    fn todo(name: &str) -> Step {
        step(name, StepKind::Issue, StepState::Todo)
    }

    fn with(mut step: Step, blocked_by: &str, merge_after: &str) -> Step {
        step.blocked_by = list(blocked_by);
        step.merge_after = list(merge_after);
        step
    }

    fn table(steps: Vec<Step>) -> StateTable {
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        table.validate().expect("valid");
        table
    }

    /// One pass under a limit of `n` with `counted` counted.
    struct Pass<'a> {
        running: &'a [&'a str],
        counted: &'a [&'a str],
        agents: usize,
        draining: bool,
        waiting: &'a [WaitingRow],
    }

    const PASS: Pass<'static> = Pass {
        running: &[],
        counted: &[],
        agents: 12,
        draining: false,
        waiting: &[],
    };

    fn next(table: &StateTable, n: Option<usize>, pass: &Pass) -> Vec<String> {
        let owned =
            |items: &[&str]| -> Vec<String> { items.iter().map(|s| (*s).to_owned()).collect() };
        let running = owned(pass.running);
        let counted = owned(pass.counted);
        scheduler::next(Inputs {
            recovering: &[],
            unfinished: &[],
            table,
            waiting: pass.waiting,
            running: &running,
            agents: pass.agents,
            draining: pass.draining,
            no_skill_steps: false,
            handed_back: &[],
            scripted: &[],
            caps: &BTreeMap::new(),
            limit: n.map(|n| Limit {
                n,
                counted: &counted,
            }),
        })
        .expect("next")
    }

    #[test]
    fn a_limit_starts_at_most_n_steps() {
        let mut steps = table(vec![todo("a"), todo("bb"), todo("ccc")]);
        assert_eq!(
            next(&steps, Some(2), &PASS),
            ["start a issue", "start bb issue", "go"]
        );
        assert_eq!(
            next(&steps, None, &PASS),
            ["start a issue", "start bb issue", "start ccc issue", "go"],
            "a run with no limit is as before"
        );
        let one_agent = Pass { agents: 1, ..PASS };
        assert_eq!(next(&steps, Some(2), &one_agent), ["start a issue", "go"]);
        steps.steps[0].state = StepState::Doing;
        let counted = Pass {
            counted: &["a"],
            running: &["a"],
            ..PASS
        };
        assert_eq!(next(&steps, Some(2), &counted), ["start bb issue", "go"]);
        steps.steps[1].state = StepState::Doing;
        let both = Pass {
            counted: &["a", "bb"],
            running: &["a", "bb"],
            ..PASS
        };
        assert_eq!(next(&steps, Some(2), &both), ["wait"]);
        // A step under way when the run began is started again, uncounted.
        steps.steps[1].state = StepState::Doing;
        let earlier = Pass {
            counted: &["a"],
            running: &["a"],
            ..PASS
        };
        assert_eq!(next(&steps, Some(1), &earlier), ["start bb issue", "go"]);
        // A chore and a person step cost nothing.
        let free = table(vec![
            step("ch", StepKind::Chore, StepState::Todo),
            step("pe", StepKind::Person, StepState::Todo),
            todo("a"),
        ]);
        let spent = Pass {
            counted: &["x"],
            ..PASS
        };
        assert_eq!(
            next(&free, Some(1), &spent),
            ["chore ch", "person pe", "go"]
        );
    }

    #[test]
    fn a_step_starts_only_with_room_for_what_it_must_merge_after() {
        let steps = table(vec![with(todo("s"), "-", "p"), todo("q"), todo("p")]);
        assert_eq!(
            next(&steps, Some(1), &PASS),
            ["start q issue", "go"],
            "held with one place left"
        );
        assert_eq!(
            next(&steps, Some(2), &PASS),
            ["start s issue", "start p issue", "go"],
            "started with two; the reserved place goes to p, not q"
        );
        // The room stays kept while s is counted and unmerged.
        let mut under_way = steps;
        under_way.steps[0].state = StepState::Doing;
        let counted = Pass {
            counted: &["s"],
            running: &["s"],
            ..PASS
        };
        assert_eq!(next(&under_way, Some(2), &counted), ["start p issue", "go"]);
        under_way.steps[0].state = StepState::Merged;
        assert_eq!(
            next(
                &under_way,
                Some(2),
                &Pass {
                    running: &[],
                    ..counted
                }
            ),
            ["close s", "start q issue", "go"],
            "a merged step keeps no room"
        );
        // Reached through a chore, and through the prerequisite's own blocker.
        let chained = table(vec![
            with(todo("s"), "-", "c"),
            with(step("c", StepKind::Chore, StepState::Todo), "p", "-"),
            with(todo("p"), "r", "-"),
            todo("r"),
        ]);
        assert_eq!(next(&chained, Some(2), &PASS), ["start r issue", "go"]);
        assert_eq!(
            next(&chained, Some(3), &PASS),
            ["start s issue", "start r issue", "go"]
        );
        // A step under way when the run began keeps its room too, uncounted.
        let resumed = table(vec![
            with(step("s", StepKind::Issue, StepState::Doing), "-", "p"),
            todo("q"),
            todo("p"),
        ]);
        let earlier = Pass {
            running: &["s"],
            ..PASS
        };
        assert_eq!(next(&resumed, Some(1), &earlier), ["start p issue", "go"]);
        // One whose owed steps don't fit reserves none: they cost as fresh.
        let over = table(vec![
            with(step("s", StepKind::Issue, StepState::Doing), "-", "p, q"),
            todo("p"),
            todo("q"),
        ]);
        assert_eq!(next(&over, Some(1), &earlier), ["start p issue", "go"]);
        assert_eq!(
            next(&over, Some(2), &earlier),
            ["start p issue", "start q issue", "go"]
        );
    }

    #[test]
    fn a_step_stranded_by_the_limit_ends_the_run_at_it() {
        // s, under way and uncounted, can't have both p and q under a limit
        // of 1: once p is finished and no agent is under way, the run ends at
        // its limit.
        let mut stranded = table(vec![
            with(step("s", StepKind::Issue, StepState::Doing), "-", "p, q"),
            todo("p"),
            todo("q"),
        ]);
        stranded.steps[1].state = StepState::Done;
        let p_counted = Pass {
            counted: &["p"],
            running: &["s"],
            ..PASS
        };
        assert_eq!(next(&stranded, Some(1), &p_counted), ["wait"]);
        stranded.steps[0].state = StepState::Agreed;
        let idle = Pass {
            running: &[],
            ..p_counted
        };
        assert_eq!(next(&stranded, Some(1), &idle), ["limit 1"]);
        assert_eq!(
            next(&stranded, Some(2), &idle),
            ["start q issue", "go"],
            "with room for q, s is not stranded"
        );
    }

    #[test]
    fn a_counted_steps_room_comes_before_an_uncounted_steps() {
        // a, under way and uncounted, sorts before counted c but does not
        // take the room c needs for x.
        let mut shared = table(vec![
            with(step("a", StepKind::Issue, StepState::Doing), "-", "q"),
            with(step("c", StepKind::Issue, StepState::Doing), "-", "x"),
            with(todo("x"), "w", "-"),
            step("w", StepKind::Issue, StepState::Doing),
            todo("q"),
        ]);
        let counted_c = Pass {
            counted: &["c"],
            running: &["a", "c", "w"],
            ..PASS
        };
        assert_eq!(
            next(&shared, Some(2), &counted_c),
            ["wait"],
            "x is reserved for c, so q is held"
        );
        shared.steps[3].state = StepState::Done;
        assert_eq!(next(&shared, Some(2), &counted_c), ["start x issue", "go"]);
    }

    #[test]
    fn the_run_ends_at_its_limit_once_the_counted_steps_are_finished() {
        let mut steps = table(vec![
            step("a", StepKind::Issue, StepState::Done),
            step("bb", StepKind::Issue, StepState::Done),
            todo("ccc"),
        ]);
        let counted = Pass {
            counted: &["a", "bb"],
            ..PASS
        };
        assert_eq!(next(&steps, Some(2), &counted), ["limit 2"]);
        let draining = Pass {
            draining: true,
            ..counted
        };
        assert_eq!(next(&steps, Some(2), &draining), ["limit 2"]);
        assert_eq!(next(&steps, Some(3), &counted), ["start ccc issue", "go"]);

        // A counted step held by a question: blocked, not limit.
        steps.steps[1].state = StepState::Review;
        let question = WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: vec!["bb".to_owned()],
            since: "t".to_owned(),
            why: "which?".to_owned(),
        };
        let held = Pass {
            waiting: std::slice::from_ref(&question),
            ..counted
        };
        assert_eq!(
            next(&steps, Some(2), &held),
            ["waiting question q1 bb t which?", "blocked"]
        );

        // A counted step given up and held back by the drain: drain, not limit.
        steps.steps[1].state = StepState::Todo;
        assert_eq!(next(&steps, Some(2), &draining), ["drain 0"]);
        assert_eq!(next(&steps, Some(2), &counted), ["start bb issue", "go"]);

        // A counted step given up and held by a question: blocked, not limit.
        assert_eq!(
            next(&steps, Some(2), &held),
            ["waiting question q1 bb t which?", "blocked"]
        );
    }

    #[test]
    fn the_count_is_a_number_of_steps_one_or_more() {
        assert_eq!(parse_count("3"), Ok(3));
        assert_eq!(parse_count("12"), Ok(12));
        for bad in ["0", "02", "two", "", "-1", "1.5", "99999999999999999999999"] {
            assert_eq!(
                parse_count(bad),
                Err(format!(
                    "--limit is {bad}: want a number of steps, 1 or more"
                ))
            );
        }
    }

    #[test]
    fn the_runs_limit_is_n_and_since() {
        let limit = RunLimit::parse("2/20260102T030405Z").expect("limit");
        assert_eq!(limit.n, 2);
        assert_eq!(limit.render(), "2/20260102T030405Z");
        for bad in [
            "2",
            "0/20260102T030405Z",
            "2/2026-01-02",
            "2/20260102T030405Z-9f3a",
        ] {
            assert_eq!(
                RunLimit::parse(bad),
                Err(format!("--limit is {bad}: want <n>/<since>"))
            );
        }
    }

    #[test]
    fn the_state_line_reads_back() {
        let kept = StateLimit {
            limit: RunLimit::parse("2/20260102T030405Z").expect("limit"),
            started: vec!["s4".to_owned(), "s5".to_owned()],
        };
        let text = render_state_lines(&kept);
        assert_eq!(
            text.lines().next(),
            Some("Limit: 2 steps from 20260102T030405Z; started: s4, s5")
        );
        assert_eq!(
            read_state_line(&format!("Protocol: 2\n\n{text}\n```state.tsv\n")),
            Some(kept)
        );
        let none = render_state_lines(&StateLimit {
            limit: RunLimit::parse("1/20260102T030405Z").expect("limit"),
            started: Vec::new(),
        });
        assert!(none.starts_with("Limit: 1 steps from 20260102T030405Z; started: -\n"));
        assert_eq!(
            read_state_line(&none).map(|kept| kept.started),
            Some(Vec::new())
        );
        assert_eq!(
            state_line("```state.tsv\nLimit: 1 steps from x; started: -\n"),
            Ok(None)
        );
        for bad in [
            "Limit:",
            "Limit: 1 steps from x; started: -",
            "Limit: 1 steps from 20260102T030405Z; started:",
            "Limit: 1 steps from 20260102T030405Z; started: s4,",
        ] {
            let text = format!("Protocol: 2\n\n{bad}\n{LIMIT_NOTE}\n\n```state.tsv\n");
            assert_eq!(state_line(&text), Err(format!("{bad}\n{LIMIT_NOTE}")));
            assert_eq!(read_state_line(&text), None);
        }
        assert_eq!(state_line(LIMIT_NOTE), Err(LIMIT_NOTE.to_owned()));
    }
}
