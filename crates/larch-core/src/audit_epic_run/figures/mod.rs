//! `larch audit-epic-run figures` (#9221): the numbers an audit's proposal may
//! quote, computed from the run directory's tables and nothing else.
//!
//! * [`run`]: the run directory's tables, checked, and cut to `--session`'s.
//! * [`helpers`]: the number and text forms every table shares.
//! * [`timeline`]: the step lines in order, and what a wait is timed to.
//! * [`page`]: the renderer, which writes `figures.md` and its cells at once.
//! * [`sentences`]: what a table that can't be computed says instead.
//! * [`sessions`]: the *Sessions* table.
//! * [`across`]: the tables that read the run as a sequence of sessions.
//! * [`ending`]: how a session ended.
//! * [`cost`]: the dollars by role, model and kind of token, and the dearest.
//! * [`context`]: how large the contexts grew, and what was written again.
//! * [`owners`]: the steps' owners, their successors, and what filled them.
//! * [`steps`]: the steps, their reviews, and the bugs filed against them.
//! * [`reviewers`]: what each reviewer of the panel found, and its calls.
//! * [`skill_steps`]: the steps that ran another skill, and what they filed.
//! * [`timelines`]: how long each step was in each phase, and the CI waits.
//! * [`landings`]: the waits inside each landing, and the run's merges.
//! * [`conflicts`]: the conflicts landings ended in, and who resolved them.
//! * [`overtakes`]: the requests that took a landing lock before earlier ones.
//! * [`questions`]: what was put to the operator, and which steps were held.
//! * [`driver`]: the session agent, its questions, and the time between sessions.
//! * [`transcripts`]: what the transcripts say of the two drivers.
//! * [`anomalies`]: the anomalies the sessions logged, and their issues.
//! * [`skill_since`]: the skill each session ran, and what changed in it later.
//! * [`against`]: the sessions' figures side by side, those of `--beside` too.
//!
//! A table is a module with one function that writes its section to the
//! [`Page`], called from [`render`]. In every cell `-` is unknown, `0` was
//! counted, `none` was read and holds nothing of the kind, and `?` is what a
//! forge could not answer, or what an owner's timeline would tell in an epic
//! that has none.

pub mod across;
pub mod against;
pub mod anomalies;
pub mod conflicts;
pub mod context;
pub mod cost;
pub mod driver;
pub mod ending;
pub mod helpers;
pub mod landings;
pub mod overtakes;
pub mod owners;
pub mod page;
pub mod questions;
pub mod reviewers;
pub mod run;
pub mod sentences;
pub mod sessions;
pub mod skill_since;
pub mod skill_steps;
pub mod steps;
pub mod timeline;
pub mod timelines;
pub mod transcripts;

use crate::implement_epic::{cost::prices::PriceTable, utc_seconds};
use helpers::code;
use page::Page;
use run::Run;
use std::fmt::Write as _;

pub const FIGURES_FILE: &str = "figures.md";
/// One line a cell of [`FIGURES_FILE`], for the proposal's check.
pub const CELLS_FILE: &str = "figures.tsv";

/// The two files' text: [`FIGURES_FILE`]'s and [`CELLS_FILE`]'s.
///
/// `beside` is the other epic's run, whose sessions and lock requests some
/// tables set beside this one's. `driver_context` is the session agent's
/// context limit, for a record from before protocol 1 said it was over.
/// `prices` is the table `/implement-epic` prices a run's calls by.
#[must_use]
pub fn render(
    run: &Run,
    beside: Option<&Run>,
    driver_context: u64,
    prices: &PriceTable,
) -> (String, String) {
    let mut page = Page::new(run, beside);
    page.text(&format!("# Figures: {}", run.facts.epic));
    page.text(&preamble(run, beside));
    sessions::write(run, &mut page);
    across::write(run, driver_context, &mut page);
    cost::write(run, prices, &mut page);
    context::write(run, prices, &mut page);
    owners::write(run, &mut page);
    steps::write(run, &mut page);
    reviewers::write(run, &mut page);
    skill_steps::write(run, &mut page);
    timelines::write(run, beside, prices, &mut page);
    driver::write(run, prices, &mut page);
    anomalies::write(run, &mut page);
    skill_since::write(run, &mut page);
    against::write(run, beside, &mut page);
    page.finish()
}

/// `keys` as code spans, each after `prefix`; `none` for none.
fn listed(keys: &[String], prefix: &str) -> String {
    if keys.is_empty() {
        return "none".to_owned();
    }
    keys.iter()
        .map(|key| code(&format!("{prefix}{key}")))
        .collect::<Vec<_>>()
        .join(", ")
}

fn preamble(run: &Run, beside: Option<&Run>) -> String {
    let covered = run.sessions();
    let covers = if run.selected {
        format!(
            "Covers {} alone, of the epic's {} (--session): every table counts their agents alone, and Steps and Quality the steps those agents were charged to.",
            listed(&covered, ""),
            listed(&run.epic_sessions, "")
        )
    } else {
        format!(
            "Covers every session of the epic: {}.",
            listed(&covered, "")
        )
    };
    let mut text = format!(
        "Read {}. Sessions: {}, agents: {}, steps: {}. Dollars at list prices, as each session recorded them.\n\n{covers}",
        run.facts.read.map_or_else(|| "-".to_owned(), utc_seconds),
        covered.len(),
        run.rows("agents.tsv").len(),
        run.steps(),
    );
    if let Some(other) = beside {
        let epic = &other.facts.epic;
        let _ = write!(
            text,
            "\nBeside them (--beside): {epic}'s sessions, {}, as columns of Session against session, and its lock requests in the Timelines' Overtakes.",
            listed(&other.epic_sessions, &format!("{epic}:"))
        );
    }
    text
}
