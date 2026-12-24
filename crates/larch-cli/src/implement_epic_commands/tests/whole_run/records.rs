//! Rule 12, the records: at a scenario's end the epic is read back as a
//! fresh session reads it. Its state, waiting and found tables are those
//! the last checkpoint or sync wrote; each protocol-2 session's costs
//! comment has its session rows, and a row for every call of the fake panel
//! a checkpoint priced, at the call's billing mode; each timeline line is
//! in the grammar of its phase and note; and every round file on a step's
//! PR is trusted and is the one the run kept.
use super::harness::Harness;
use crate::implement_epic_commands::binding::with_forge;
use larch_core::implement_epic::{
    blocks::{self, parts},
    brief::OWNER_REASONS,
    cost::{
        Amount,
        cli::{parse_usage, price_usage},
        parse_dollars4,
        prices::{Billing, PriceTable},
        show4,
    },
    records::{Costs, gather, parse_costs},
    rounds::{MarkedComment, restore},
    timeline,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// One session's comments, read back.
struct Session {
    key: String,
    timeline: Vec<timeline::Entry>,
    costs: Option<Costs>,
}

/// Every file named `name` under `root`, not through a link: a step
/// directory that is a link is another run's.
pub fn files_named(root: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() && entry.file_name() == name {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found
}

/// Read the epic back as a fresh session does and check its records.
pub fn read_back(harness: &Harness) {
    let epic = harness.epic.to_owned();
    let (body, comments) = with_forge(&epic, async |forge, _| {
        let view = forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        let body = parts::unfold(forge, &epic, &view.body).await?;
        let comments = forge
            .comments(&epic)
            .await
            .map_err(|error| error.to_string())?;
        Ok((body, comments))
    })
    .expect("the epic read back");
    tables(harness, &body);
    let sessions: Vec<Session> = gather(&comments)
        .sessions
        .into_iter()
        .map(|(key, blocks)| Session {
            timeline: blocks
                .get("timeline")
                .map_or_default(|joined| timeline::parse_timeline(&joined.text).0),
            costs: blocks
                .get("costs")
                .and_then(|joined| parse_costs(&joined.text).ok())
                .map(|(costs, _)| costs),
            key,
        })
        .collect();
    for session in &sessions {
        timeline_lines(session);
    }
    costs(harness, &sessions);
    round_files(harness, &body);
}

/// The state, waiting and found tables, read under the run's protocol's
/// rules, are those the last checkpoint or sync wrote.
fn tables(harness: &Harness, body: &str) {
    // Unset or blank is protocol 2 since the switch (#9211).
    let protocol = if harness.protocol == Some("1") { 1 } else { 2 };
    let read = blocks::read_state(body, protocol)
        .expect("the state block reads")
        .expect("the epic has a state block");
    assert_eq!(read.protocol, protocol, "the epic's records' protocol");
    let Some((table, waiting, found)) = harness.synced() else {
        return;
    };
    let state = read.state;
    assert_eq!(state.table, table, "state table");
    assert_eq!(state.waiting, waiting, "waiting table");
    assert_eq!(state.found, found, "found table");
}

/// Whether the session wrote protocol 2's costs comment.
fn protocol_2(session: &Session) -> bool {
    session
        .costs
        .as_ref()
        .is_some_and(|costs| !costs.session.is_empty())
}

/// Version 58's `own <n>: <reason>` line, which `brief` writes for a new
/// owner (`log` takes no such phase).
fn own_v58(phase: &str, text: &str) -> bool {
    phase
        .strip_prefix("own ")
        .is_some_and(|n| n.parse::<u32>().is_ok_and(|n| n > 0))
        && (text == "new" || OWNER_REASONS.contains(&text))
}

/// Each timeline line in the grammar of its phase, and of its note's form.
fn timeline_lines(session: &Session) {
    let protocol = if protocol_2(session) { 2 } else { 1 };
    for entry in &session.timeline {
        if protocol == 1 && own_v58(&entry.phase, &entry.text) {
            continue;
        }
        if let Err(why) = timeline::check(protocol, &entry.phase, &entry.text) {
            panic!(
                "session {} timeline `{}: {}`: {why}",
                session.key, entry.phase, entry.text
            );
        }
    }
}

/// Each protocol-2 session's session rows, and one row of its costs for
/// every call the fake panel made, priced by the call's billing mode.
fn costs(harness: &Harness, sessions: &[Session]) {
    let mut written: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for session in sessions.iter().filter(|session| protocol_2(session)) {
        let costs = session.costs.as_ref().expect("costs");
        let own = costs
            .session_row(&session.key)
            .unwrap_or_else(|| panic!("session {} has no session row", session.key));
        let driver = costs
            .session
            .iter()
            .find(|row| row.get("session") == Some(&session.key))
            .unwrap_or_else(|| panic!("session {} has no loop driver row", session.key));
        assert_eq!(
            driver.get("note").map(String::as_str),
            Some("loop driver"),
            "{driver:?}"
        );
        for cell in ["total", "driver", "agents"] {
            assert!(
                // `?` in the scenarios that write no agent files (#9526).
                own.get(cell)
                    .is_some_and(|value| Amount::parse(value, parse_dollars4).is_some()),
                "session {} row's {cell}: {own:?}",
                session.key
            );
        }
        for row in costs.rows.iter().filter(|row| row.key.starts_with("cli:")) {
            written
                .entry(row.key.clone())
                .or_default()
                .push(row.column("cost").to_owned());
        }
    }
    let table = PriceTable::shipped().expect("prices");
    for (path, text) in harness.priced() {
        let usage = parse_usage(&path.display().to_string(), &text).expect("usage rows");
        let priced = price_usage(&usage, &table).expect("priced");
        for (row, agent) in usage.iter().zip(priced) {
            let key = row.key();
            let cost = show4(agent.cost);
            let costs = written.get(&key).cloned().unwrap_or_default();
            assert!(
                costs.contains(&cost),
                "{key} in {} priced {cost} ({:?}), the costs comments say {costs:?}",
                path.display(),
                row.billing
            );
            let tokens = row.usage.input + row.usage.output + row.usage.cache_read;
            match row.billing {
                Billing::Subscription => assert_eq!(cost, "0.0000", "{key}"),
                Billing::Metered if tokens > 0 => assert_ne!(cost, "0.0000", "{key}"),
                Billing::Metered => {}
            }
        }
    }
}

/// Every round file on each step's PRs is trusted, and is the run's copy.
fn round_files(harness: &Harness, body: &str) {
    let Ok(Some(read)) = blocks::read_state(body, 2) else {
        return;
    };
    let runs = harness.runs();
    for step in &read.state.table.steps {
        for pr in &step.mr {
            let Some(comments) = harness
                .world
                .forge
                .state()
                .changes
                .get(pr)
                .map(|change| change.comments.clone())
            else {
                continue;
            };
            let marked: Vec<MarkedComment> =
                comments.into_iter().map(MarkedComment::from).collect();
            let restored = restore(&step.name, &marked, &[]);
            assert!(restored.ignored.is_empty(), "{pr}: {:?}", restored.ignored);
            for (file, content) in &restored.files {
                let kept = runs.iter().any(|run| {
                    fs::read_to_string(run.join("steps").join(&step.name).join(file))
                        .is_ok_and(|text| text == *content)
                });
                assert!(
                    runs.is_empty() || kept,
                    "{pr}: round file {file} differs from the run's"
                );
            }
        }
    }
}
