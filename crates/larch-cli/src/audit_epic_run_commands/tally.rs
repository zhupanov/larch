//! `larch audit-epic-run tally` (#9239): count one round of the vote, add its
//! amendments to the list, and write what the vote has decided so far.
//!
//! It reads and writes only the run directory and calls no forge.

use super::thread::{publish, read, read_filled, round_votes};
use crate::implement_epic_commands::{Outcome, Verb};
use clap::Args;
use larch_core::audit_epic_run::{
    decisions::above_zero,
    panel::{PANEL_DIR, SNAPSHOT_FILE, Snapshot},
    read_run,
    settings::ENV_PREFIX,
    vote::{
        LIST_FILE, ROUNDS_SETTING, SESSION, VOTED_FILE,
        ballot::{Choice, Vote, vote},
        list::{List, amended},
        round_cap,
        tally::{QUORUM, Tally, outcomes},
        thread::{tally_file, thread_file, vote_file},
        voted::{Round, Voted},
        voters,
    },
};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// The exit of a round with too few voters: no refusal, and nothing decided.
const NO_QUORUM_EXIT: u8 = 3;

/// Each voter's file, by the voter.
type Files = Vec<(&'static str, String)>;
/// Each voter's ballots, by the voter.
type Votes = Vec<(&'static str, Vec<(u32, Choice)>)>;

#[derive(Args)]
pub struct TallyArgs {
    /// The run directory `start` claimed.
    #[arg(long)]
    pub run: PathBuf,
    /// The round of the vote, from 1.
    #[arg(long)]
    pub round: String,
}

/// The thread of `round`, which `thread` wrote.
fn read_thread(run: &Path, round: usize) -> Result<List, String> {
    let file = run.join(thread_file(round));
    let thread = List::parse(&read_filled(&file)?);
    if thread.items.is_empty() {
        return Err(format!("{} holds no item", file.display()));
    }
    Ok(thread)
}

/// The rounds counted before `round`.
fn earlier(run: &Path, round: usize) -> Result<Vec<Round>, String> {
    (1..round)
        .map(|round| {
            let file = run.join(tally_file(round));
            let tally = read(&file)?
                .ok_or_else(|| format!("no {}: tally {round} comes first", file.display()))?;
            let thread = read_thread(run, round)?;
            let outcomes = outcomes(&tally);
            if !outcomes
                .iter()
                .map(|(number, _)| *number)
                .eq(thread.items.iter().map(|item| item.number))
            {
                return Err(format!(
                    "{} has not one outcome for each item of {}",
                    file.display(),
                    thread_file(round)
                ));
            }
            Ok(Round {
                thread,
                outcomes: outcomes.into_iter().collect(),
            })
        })
        .collect()
}

/// Whether the panel read the shipped skill text, by the snapshot's record.
fn read_shipped(run: &Path) -> Result<bool, String> {
    let file = run.join(PANEL_DIR).join(SNAPSHOT_FILE);
    read(&file)?.map_or(Ok(false), |text| {
        Snapshot::parse(&text)
            .map(|snapshot| matches!(snapshot, Snapshot::Shipped { .. }))
            .ok_or_else(|| format!("{} is no snapshot's record", file.display()))
    })
}

/// The ballots of each voter that isn't out, or every fault of the files, each
/// with its file's name.
fn cast(round: usize, files: &Files, thread: &List) -> Result<Votes, Vec<String>> {
    let mut votes = Vec::new();
    let mut faults = Vec::new();
    for (voter, text) in files {
        let found = match vote(text, thread) {
            Ok(Vote::Cast(ballots)) => {
                votes.push((*voter, ballots));
                continue;
            }
            Ok(Vote::Out) if *voter == SESSION => {
                vec!["the session's own vote is never none:".to_owned()]
            }
            Ok(Vote::Out) => continue,
            Err(found) => found,
        };
        let file = vote_file(round, voter);
        faults.extend(found.iter().map(|fault| format!("{file}: {fault}")));
    }
    if faults.is_empty() {
        Ok(votes)
    } else {
        Err(faults)
    }
}

/// `tally`, writing the ballots' faults to `errors`, one a line.
pub fn tally(
    args: &TallyArgs,
    lookup: impl Fn(&str) -> Option<String>,
    errors: &mut impl Write,
) -> Verb {
    let round = above_zero(&args.round).ok_or("--round must be a whole number above 0")?;
    let run = args.run.as_path();
    read_run(run)?;
    let cap = round_cap(lookup)?;
    if round > cap {
        return Err(format!(
            "round {round} is past the cap of {cap} ({ENV_PREFIX}{ROUNDS_SETTING})"
        ));
    }
    let thread = read_thread(run, round)?;
    let list = read_filled(&run.join(LIST_FILE))?;
    let mut rounds = earlier(run, round)?;
    let next = run.join(tally_file(round + 1));
    if read(&next)?.is_some() {
        return Err(format!(
            "round {round} is closed: {} is there",
            next.display()
        ));
    }

    let files = round_votes(run, round)?.files;
    let missing: Vec<_> = voters()
        .filter(|voter| !files.iter().any(|(given, _)| given == voter))
        .collect();
    if !missing.is_empty() {
        let voters = missing.join(" ");
        return Ok(Outcome::ok(vec![format!("due vote {round} {voters}")]));
    }
    let ballots = match cast(round, &files, &thread) {
        Ok(ballots) => ballots,
        Err(faults) => {
            for fault in &faults {
                let _ = writeln!(errors, "{fault}");
            }
            return Err(format!("round {round}: {} fault(s)", faults.len()));
        }
    };
    if ballots.len() < QUORUM {
        let voters: Vec<&str> = ballots.iter().map(|(voter, _)| *voter).collect();
        let line = format!(
            "no quorum {round} {} voter(s): {}",
            voters.len(),
            voters.join(" ")
        );
        return Ok(Outcome::with_code(vec![line], NO_QUORUM_EXIT));
    }

    let tally = Tally::count(round, round == cap, &thread, &ballots);
    let amended = amended(&list, &tally.amendments(), round)?;
    rounds.push(Round {
        thread,
        outcomes: tally.outcomes(),
    });
    let voted = Voted {
        rounds: &rounds,
        list: &List::parse(&amended),
        cap,
        shipped: read_shipped(run)?,
    };
    let text = voted.render()?;
    // The tally is last: until it is there, a call cut short is made again.
    if amended != list {
        publish(run, LIST_FILE, &amended)?;
    }
    publish(run, VOTED_FILE, &text)?;
    publish(run, &tally_file(round), &tally.render())?;

    let mut lines = tally.lines();
    let [included, discarded, undecided] = voted.counts();
    lines.push(if tally.leaves_open() {
        format!("due vote {}", round + 1)
    } else {
        format!("done included {included} discarded {discarded} undecided {undecided}")
    });
    Ok(Outcome::ok(lines))
}
