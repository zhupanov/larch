//! What two sessions both recorded counts once (#9526): the one rule of the
//! carried totals, the cost table and the audit.
//!
//! Records hold an agent's id and its first request's id, not every
//! request's. The same agent, or the same panel call, is one observation. Two
//! agents whose transcripts begin with the same request hold some of the same
//! requests. Either charged to two steps is neither's, and counts apart. A row that lacks an id may be another's of the same item, role
//! and times. The records can't tell the last two further apart, so what they
//! leave in doubt is lacking or unknown.

use super::{
    Amount, SHARED_AGENT, cli::KEY_PREFIX, cli_identity, driver::ROLE as LOOP_ROLE, may_count,
};
use std::collections::{BTreeMap, BTreeSet};

/// A recorded row, by what tells whether another session recorded it too.
#[derive(Clone, Debug)]
pub struct Seen<'a> {
    /// The session that recorded it; two rows of one session are never one.
    pub session: String,
    /// A panel call's `cli:` key; any other key tells nothing.
    pub key: &'a str,
    pub agent: &'a str,
    pub item: &'a str,
    pub role: &'a str,
    pub first: &'a str,
    pub last: &'a str,
    /// The first and last request's ids, encoded; `-` when not recorded.
    pub first_id: String,
    pub last_id: String,
    pub cost: Amount,
}

impl Seen<'_> {
    fn is_call(&self) -> bool {
        self.key.starts_with(KEY_PREFIX)
    }

    fn has_agent(&self) -> bool {
        !matches!(self.agent, "" | "-" | SHARED_AGENT)
    }

    fn identity(&self) -> Option<String> {
        if self.is_call() {
            Some(cli_identity(self.key, self.first, self.last))
        } else {
            self.has_agent().then(|| format!("agent:{}", self.agent))
        }
    }

    /// Whether the row charges a step.
    fn is_charge(&self) -> bool {
        may_count(self.item, self.role)
    }

    fn has_first_id(&self) -> bool {
        !matches!(self.first_id.as_str(), "" | "-")
    }
}

/// What rows add to a sum over them all.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Counted {
    /// What each row adds; `None` for one that another row holds.
    pub rows: Vec<Option<Amount>>,
    /// The charges two steps have, each by the index of a row that has it:
    /// known in a sum over the sessions, and no step's.
    pub apart: Vec<(usize, Amount)>,
}

/// What each of `rows`, the oldest session's first, adds to a sum over them
/// all. Costs that differ by `grain` or less are equal: one was rounded as it
/// was recorded.
#[must_use]
pub fn count_once(rows: &[Seen<'_>], grain: u128) -> Counted {
    let mut costs: Vec<Option<Amount>> = rows.iter().map(|row| Some(row.cost)).collect();
    let mut held: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(identity) = row.identity().filter(|_| row.role != LOOP_ROLE) else {
            continue;
        };
        let found = held.entry(identity).or_default();
        // A retry of the session's own shares its call's identity.
        if found
            .last()
            .is_none_or(|earlier| rows[*earlier].session != row.session)
        {
            found.push(index);
        }
    }
    let mut disputed = Vec::new();
    for found in held.values().filter(|found| found.len() > 1) {
        let cost = found[1..].iter().fold(rows[found[0]].cost, |cost, index| {
            rows[*index].cost.or_more(cost, grain)
        });
        // The latest row of each step; a reading that names none tells nothing.
        let steps: BTreeMap<&str, usize> = found
            .iter()
            .filter(|index| rows[**index].is_charge())
            .map(|index| (rows[*index].item, *index))
            .collect();
        for index in found {
            costs[*index] = None;
        }
        let Some(last) = steps.values().max().or_else(|| found.last()).copied() else {
            continue;
        };
        if steps.len() > 1 {
            for index in steps.into_values() {
                costs[index] = Some(Amount::Unknown);
            }
            disputed.push(last);
        }
        costs[last] = Some(cost);
    }
    let mut apart = same_beginning(rows, grain, &mut costs);
    without_ids(rows, &mut costs);
    for index in disputed {
        if let Some(cost) = costs[index].replace(Amount::Unknown)
            && cost != Amount::Unknown
        {
            apart.push((index, cost));
        }
    }
    Counted { rows: costs, apart }
}

/// The rows still counted that `of` gives a name, by it.
fn grouped<K: Ord>(
    rows: &[Seen<'_>],
    costs: &[Option<Amount>],
    of: impl Fn(&Seen<'_>) -> Option<K>,
) -> Vec<Vec<usize>> {
    let mut groups: BTreeMap<K, Vec<usize>> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        if costs[index].is_some()
            && !row.is_call()
            && row.role != LOOP_ROLE
            && let Some(name) = of(row)
        {
            groups.entry(name).or_default().push(index);
        }
    }
    groups.into_values().collect()
}

/// Agents of two sessions whose transcripts begin with one request: of one
/// item, the session that shows the most counts, as at least that; of two,
/// whose the requests are is unknown, and that is given apart.
fn same_beginning(
    rows: &[Seen<'_>],
    grain: u128,
    costs: &mut [Option<Amount>],
) -> Vec<(usize, Amount)> {
    let mut apart = Vec::new();
    for group in grouped(rows, costs, |row| {
        row.has_first_id().then(|| row.first_id.clone())
    }) {
        let mut sessions: BTreeMap<&str, Amount> = BTreeMap::new();
        for &index in &group {
            let sum = sessions.entry(&rows[index].session).or_default();
            *sum = sum.plus(costs[index].unwrap_or_default());
        }
        if sessions.len() < 2 {
            continue;
        }
        let first = &rows[group[0]];
        // One agent's own readings are compared already.
        if first.has_agent() && group.iter().all(|&index| rows[index].agent == first.agent) {
            continue;
        }
        // On a tie, the latest.
        let Some(most) = group
            .iter()
            .map(|&index| rows[index].session.as_str())
            .max_by_key(|session| sessions[session].floor())
        else {
            continue;
        };
        let one = sessions[most];
        if group.iter().any(|&index| rows[index].item != first.item) {
            if one != Amount::Unknown {
                apart.push((group[group.len() - 1], one.lacking()));
            }
            for index in group {
                costs[index] = Some(Amount::Unknown);
            }
            continue;
        }
        let same = group.len() == sessions.len()
            && one.is_known()
            && !matches!(first.last_id.as_str(), "" | "-")
            && group.iter().all(|&index| {
                rows[index].last_id == first.last_id
                    && costs[index]
                        .is_some_and(|cost| cost.is_known() && cost.or_more(one, grain) == cost)
            });
        let mut last = None;
        for &index in &group {
            if rows[index].session == most {
                last = Some(index);
            } else {
                costs[index] = None;
            }
        }
        if let Some(cost) = last.and_then(|last| costs[last].as_mut())
            && !same
        {
            *cost = cost.lacking();
        }
    }
    apart
}

/// Rows of two sessions with the same item, role and times, one of them with
/// no id to tell them apart: the dearer counts, and the other is unknown.
fn without_ids(rows: &[Seen<'_>], costs: &mut [Option<Amount>]) {
    for group in grouped(rows, costs, |row| {
        let time = super::to_second;
        Some((
            row.item.to_owned(),
            row.role.to_owned(),
            time(row.first),
            time(row.last),
        ))
    }) {
        let mut doubted = BTreeSet::new();
        for (at, &index) in group.iter().enumerate() {
            for &earlier in &group[..at] {
                let (row, other) = (&rows[index], &rows[earlier]);
                let nameless = !row.has_agent() && !other.has_agent();
                let timed = super::to_second(row.first) != "-";
                let lacks = |row: &Seen<'_>| !row.has_agent() || !row.has_first_id();
                if row.session == other.session
                    || doubted.contains(&earlier)
                    || !(nameless || (timed && (lacks(row) || lacks(other))))
                {
                    continue;
                }
                let floor = |index: usize| costs[index].and_then(Amount::floor);
                doubted.insert(if floor(earlier) >= floor(index) {
                    index
                } else {
                    earlier
                });
            }
        }
        for index in doubted {
            costs[index] = Some(Amount::Unknown);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::Amount::{self, AtLeast, Known, Unknown},
        Seen, count_once,
    };

    fn row<'a>(
        session: &str,
        agent: &'a str,
        first_id: &str,
        item: &'a str,
        cost: u128,
    ) -> Seen<'a> {
        Seen {
            session: session.to_owned(),
            key: "",
            agent,
            item,
            role: "own",
            first: "2026-01-01T00:01:00Z",
            last: "2026-01-01T00:02:00Z",
            first_id: first_id.to_owned(),
            last_id: "msg_z".to_owned(),
            cost: Known(cost),
        }
    }

    fn sum(rows: &[Seen<'_>]) -> Amount {
        let counted = count_once(rows, 0);
        let apart = counted.apart.into_iter().map(|(_, cost)| cost);
        counted.rows.into_iter().flatten().chain(apart).sum()
    }

    #[test]
    fn one_agent_of_two_sessions_counts_once_at_its_latest_reading() {
        let rows = [
            row("1", "a", "msg_1", "s", 5),
            row("2", "a", "msg_1", "s", 9),
        ];
        assert_eq!(count_once(&rows, 0).rows, [None, Some(Known(9))]);
        let fewer = [
            rows[1].clone(),
            Seen {
                session: "3".to_owned(),
                ..rows[0].clone()
            },
        ];
        assert_eq!(sum(&fewer), AtLeast(9), "a shorter reading after it");
        let own = [rows[0].clone(), row("1", "b", "msg_1", "s", 4)];
        assert_eq!(sum(&own), Known(9), "one session's rows are apart already");
    }

    #[test]
    fn one_beginning_under_two_agent_ids_counts_once() {
        let rows = [
            row("1", "a", "msg_1", "s", 5),
            row("2", "b", "msg_1", "s", 5),
        ];
        assert_eq!(count_once(&rows, 0).rows, [None, Some(Known(5))]);
        let more = [rows[0].clone(), row("2", "b", "msg_1", "s", 7)];
        assert_eq!(sum(&more), AtLeast(7), "the rest of the two may differ");
        let steps = [rows[0].clone(), row("2", "b", "msg_1", "t", 7)];
        assert_eq!(count_once(&steps, 0).rows, [Some(Unknown); 2]);
        assert_eq!(sum(&steps), AtLeast(7), "the most either session had");
        let apart = [rows[0].clone(), row("2", "b", "msg_2", "s", 7)];
        assert_eq!(sum(&apart), Known(12));
    }

    #[test]
    fn one_agent_of_two_steps_counts_apart_from_both() {
        let rows = [
            row("1", "a", "msg_1", "s", 5),
            row("2", "a", "msg_1", "t", 9),
        ];
        let counted = count_once(&rows, 0);
        assert_eq!(counted.rows, [Some(Unknown); 2]);
        assert_eq!(counted.apart, [(1, Known(9))]);
        assert_eq!(sum(&rows), AtLeast(9), "once, whosever it is");
        // Another agent that begins alike is in the same doubt.
        let third = [
            rows[0].clone(),
            rows[1].clone(),
            row("3", "b", "msg_1", "s", 4),
        ];
        assert_eq!(count_once(&third, 0).apart, [(2, AtLeast(9))]);
        // A reading that lost the agent's step takes it from no step.
        let unread = [rows[0].clone(), row("2", "a", "msg_1", "-", 9)];
        assert_eq!(count_once(&unread, 0).rows, [Some(Known(9)), None]);
    }

    #[test]
    fn a_record_with_no_id_shows_the_doubt() {
        let rows = [row("1", "-", "-", "s", 5), row("2", "b", "msg_1", "s", 7)];
        assert_eq!(count_once(&rows, 0).rows, [Some(Unknown), Some(Known(7))]);
        assert_eq!(sum(&rows), AtLeast(7));
        let later = Seen {
            first: "2026-01-01T00:01:30Z",
            ..rows[0].clone()
        };
        assert_eq!(sum(&[later, rows[1].clone()]), Known(12));
    }
}
