//! *Overtakes* (#9229): the requests for a landing lock that took it before an
//! earlier one of the same project.

use super::{
    helpers::{hms, secs},
    page::{Cell, Column, Page, TableRow},
    sentences,
    timelines::Timelines,
};
use crate::implement_epic::timeline::{LandingNote, RequestKey, Text};

const OVERTAKES: &str = "A request overtook another when it asked later for the lock of the same project, took it, and ended before the earlier one ended. A request ends when its waiter takes the lock or gives the request up, by the seconds its note names. Only what a waiter logged itself is a request here.";

/// One request for a landing lock.
struct Request {
    /// Its step, after its epic and `:` for one of the run beside.
    step: String,
    key: RequestKey,
    asked: i64,
    end: Option<End>,
    /// The timeline comments that hold its notes.
    evidence: Vec<String>,
}

struct End {
    /// The seconds the request waited.
    waited: i64,
    taken: bool,
}

impl Request {
    /// When it ended.
    fn ended(&self) -> Option<i64> {
        Some(self.asked.saturating_add(self.end.as_ref()?.waited))
    }

    /// Whether it took the lock before `earlier`, of its project, ended.
    fn overtook(&self, earlier: &Self) -> bool {
        self.key.project == earlier.key.project
            && self.asked > earlier.asked
            && self.end.as_ref().is_some_and(|end| end.taken)
            && self.ended() < earlier.ended()
    }

    /// Its step, its waiter and when it asked.
    fn cells(&self) -> [Cell; 3] {
        [
            Cell::text(&self.step),
            Cell::text(self.key.waiter.as_str()),
            Cell::text(&self.key.asked),
        ]
    }

    fn waited(&self) -> Cell {
        Cell::text(hms(self.end.as_ref().map_or(0, |end| end.waited)))
    }
}

/// The requests of `timelines`, each step and evidence id after `prefix`.
fn requests(timelines: &Timelines<'_>, prefix: &str) -> Vec<Request> {
    let mut requests: Vec<(Request, Vec<usize>)> = Vec::new();
    for step in timelines.steps() {
        let first = requests.len();
        for i in step {
            let Some(Text::Landing(note)) = timelines.typed(i) else {
                continue;
            };
            let ended = |seconds: u64, taken| {
                Some(End {
                    waited: i64::try_from(seconds).unwrap_or(i64::MAX),
                    taken,
                })
            };
            let (key, end) = match note {
                LandingNote::Asks(key) => (key, None),
                LandingNote::Takes { key, seconds } => (key, ended(seconds, true)),
                LandingNote::GivesUp { key, seconds, .. } => (key, ended(seconds, false)),
                _ => continue,
            };
            let Some(asked) = secs(&key.asked) else {
                continue;
            };
            if let Some((known, read)) = requests[first..]
                .iter_mut()
                .find(|(known, _)| known.key == key)
            {
                known.end = known.end.take().or(end);
                read.push(i);
            } else {
                let request = Request {
                    step: format!("{prefix}{}", timelines.lines[i].step),
                    key,
                    asked,
                    end,
                    evidence: Vec::new(),
                };
                requests.push((request, vec![i]));
            }
        }
    }
    requests
        .into_iter()
        .map(|(request, read)| Request {
            evidence: timelines
                .evidence(read)
                .into_iter()
                .map(|id| format!("{prefix}{id}"))
                .collect(),
            ..request
        })
        .collect()
}

/// The evidence ids of `requests`, each once.
fn evidence<'a>(requests: impl IntoIterator<Item = &'a Request>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in requests.into_iter().flat_map(|request| &request.evidence) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids
}

/// Write the section, the requests of `beside`, another epic's run, joining
/// those of `timelines`.
pub(super) fn write(
    timelines: &Timelines<'_>,
    beside: Option<&Timelines<'_>>,
    page: &mut Page<'_>,
) {
    page.heading(3, "Overtakes");
    let mut requests = requests(timelines, "");
    if let Some(other) = beside {
        requests.extend(self::requests(other, &format!("{}:", other.run.facts.epic)));
    }
    if requests.is_empty() {
        page.text(sentences::NO_REQUEST);
        return;
    }
    requests.sort_by_key(|request| request.asked);
    let (ended, open): (Vec<&Request>, Vec<&Request>) =
        requests.iter().partition(|request| request.end.is_some());
    if ended.is_empty() {
        page.text(&sentences::no_ended_request(open.len()));
    } else {
        compare(&ended, open.len(), page);
    }
    if !open.is_empty() {
        let rows: Vec<TableRow> = open
            .iter()
            .map(|request| {
                let mut cells = vec![Cell::text(&request.key.project)];
                cells.extend(request.cells());
                cells.push(Cell::text("unknown"));
                TableRow {
                    cells,
                    evidence: request.evidence.clone(),
                }
            })
            .collect();
        page.table(
            &[
                Column::key("Project"),
                Column::key("Step"),
                Column::key("Its waiter"),
                Column::key("Asked"),
                Column::new("Ended"),
            ],
            &rows,
        );
    }
}

/// The overtakes among `ended`, which are in the order they asked, and how
/// many they are. `open` more requests have no known end.
fn compare(ended: &[&Request], open: usize, page: &mut Page<'_>) {
    let rows: Vec<TableRow> = ended
        .iter()
        .flat_map(|earlier| {
            ended
                .iter()
                .filter(|later| later.overtook(earlier))
                .map(|later| {
                    let taken = earlier.end.as_ref().is_some_and(|end| end.taken);
                    let mut cells = vec![Cell::text(&earlier.key.project)];
                    cells.extend(earlier.cells());
                    cells.extend([
                        earlier.waited(),
                        Cell::text(if taken { "taken" } else { "given up" }),
                    ]);
                    cells.extend(later.cells());
                    cells.push(later.waited());
                    TableRow {
                        cells,
                        evidence: evidence([*earlier, *later]),
                    }
                })
        })
        .collect();
    let mut summary = if rows.is_empty() {
        sentences::no_overtake(ended.len())
    } else {
        page.table(
            &[
                Column::key("Project"),
                Column::key("Overtaken"),
                Column::new("Its waiter"),
                Column::key("Asked"),
                Column::new("Waited"),
                Column::new("Ended"),
                Column::key("Overtook it"),
                Column::new("Its waiter").recorded_as("Its waiter, the overtaker's"),
                Column::key("Asked").recorded_as("Asked, the overtaker's"),
                Column::new("Waited").recorded_as("Waited, the overtaker's"),
            ],
            &rows,
        );
        page.text(OVERTAKES);
        format!(
            "{} overtakes, of the {} requests by their waiter with a known end.",
            rows.len(),
            ended.len()
        )
    };
    if open > 0 {
        summary.push_str(&sentences::compared_with_none(open));
    }
    page.text(&summary);
    let rests = evidence(ended.iter().copied());
    page.summary("Overtakes", &rows.len().to_string(), &rests);
    page.summary(
        "Requests with a known end",
        &ended.len().to_string(),
        &rests,
    );
}

#[cfg(test)]
mod tests {
    use super::{End, Request};
    use crate::implement_epic::timeline::{RequestKey, Waiter};

    fn request(project: &str, asked: i64, waited: i64, taken: bool) -> Request {
        Request {
            step: "s1".to_owned(),
            key: RequestKey {
                project: project.to_owned(),
                waiter: Waiter::Owner,
                asked: String::new(),
                pid: 1,
            },
            asked,
            end: Some(End { waited, taken }),
            evidence: Vec::new(),
        }
    }

    #[test]
    fn a_later_request_overtakes_by_taking_the_lock_before_the_earlier_one_ends() {
        let earlier = request("a/b", 10, 30, true);
        assert!(request("a/b", 11, 28, true).overtook(&earlier));
        for (why, later) in [
            ("asked at once", request("a/b", 10, 1, true)),
            ("ended with it", request("a/b", 20, 20, true)),
            ("gave up", request("a/b", 20, 5, false)),
            ("another project", request("a/c", 20, 5, true)),
        ] {
            assert!(!later.overtook(&earlier), "{why}");
        }
        let gave_up = request("a/b", 10, 30, false);
        assert!(request("a/b", 11, 5, true).overtook(&gave_up));
    }
}
