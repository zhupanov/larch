//! Who searches what in a round of an epic's final review (#9564, #10751).
//!
//! The assignments follow from the checked [`Map`]: the generic reviewer has one
//! conversation for each area, and never more than [`GENERIC_CALLS`]. Each specialist
//! has one for all areas. Everybody gets a limited list to examine one by one. The
//! generic reviewer's has what no review of a child can see. They are on record before
//! the first call. What the generic reviewer leaves out of its list is asked once more,
//! in the same conversation. Nobody owes all that the map names, and an epic's size
//! moves no limit.

use super::{
    brief::section,
    epic_snapshot::{
        Handed, Snapshot, TreePath,
        map::{AREAS, Area, Interface, Map, Requirement},
    },
    sorting::record::{SECURITY, told_in_private},
};
use crate::review_engine::{
    call::CallId,
    claims::{Coverage, Examined, Inventory},
    conversation::ATTEMPTS,
    examined::Looked,
    localizing::of_an_epic,
    panel::{Level, Panel, ROLES, Role, Specialty},
    record::Record,
    subject::{Assignment, ClaimRef, Digest, ItemId, Obligation, Party, Place, distinct},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

const SCOPE: &str = include_str!("../../../../skills/implement-epic/references/v3/scope-epic.md");
const DRIVER: &str =
    include_str!("../../../../skills/implement-epic/references/v3/grand-driver.md");

/// The most conversations of the generic reviewer in a round: a map has no more areas.
pub const GENERIC_CALLS: usize = AREAS;
/// The most things that one conversation examines one by one.
pub const LISTED: usize = 60;

/// What one reviewer has in one conversation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assigned {
    pub reviewer: Party,
    pub assignment: Assignment,
    /// Which question of its conversation in this round it is, from 1.
    pub ask: u32,
    pub part: Part,
    /// The attempts that the reviewer and each of its stand-ins have for it.
    pub attempts: [u32; 2],
}

/// The part of the epic that an assignment has.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub kind: Kind,
    pub areas: BTreeSet<Assignment>,
    /// The changed paths.
    pub paths: BTreeSet<TreePath>,
    /// Its list, the most important first.
    pub owes: Vec<Obligation>,
    /// How many more would belong on the list. They are no gap.
    pub left_out: usize,
    /// For what was left out, why each of these still counts as open, in their order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub why: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Areas,
    /// Only what the answer before it left out.
    Again,
}

/// The assignments of a round. Those of one wave start together.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assignments {
    pub place: Place,
    /// Of the map, as it is written.
    pub map: Digest,
    pub waves: Vec<Vec<Assigned>>,
}

/// One answered assignment: the call that answered, and what it says.
pub type Answered<'a> = (&'a Assigned, &'a CallId, &'a [Looked]);

fn party(role: &Role) -> Result<Party, String> {
    Party::new(role.id)
}

fn is_specialist(id: &Party) -> bool {
    let mut roles = ROLES.iter();
    roles.any(|role| role.id == id.as_str() && role.specialty.is_some())
}

/// The specialist of `focus`.
fn specialist(focus: Specialty) -> Result<Party, String> {
    let role = ROLES.iter().find(|role| role.specialty == Some(focus));
    party(role.ok_or("no reviewer has that focus")?)
}

/// The name of an assignment. A later round has its own, and so conversations that
/// know nothing of the earlier one.
fn name(round: u8, own: &str) -> Result<Assignment, String> {
    if round == 1 {
        Assignment::new(own)
    } else {
        Assignment::new(&format!("round-{round}-{own}"))
    }
}

/// The paths that belong to `one` by `map`, wherever they are.
fn paths_of<'a>(map: &'a Map, one: &Obligation) -> BTreeSet<&'a TreePath> {
    let rows = map.requirements.iter();
    match one {
        Obligation::Requirement(id) => rows
            .filter(|it| it.id == *id)
            .flat_map(|it| &it.paths)
            .collect(),
        Obligation::Interface(name) => (map.interfaces.all().iter())
            .filter(|it| it.name == *name)
            .flat_map(Interface::paths)
            .collect(),
        Obligation::Carried(id) => rows
            .filter(|it| it.carried.iter().any(|it| it.item == *id))
            .flat_map(|it| &it.paths)
            .collect(),
    }
}

/// The requirements and interfaces of `area`.
fn asked_in(area: &Area) -> impl Iterator<Item = Obligation> {
    let requirements = area.obligations.iter().cloned();
    let interfaces = area.interfaces.iter().cloned();
    (requirements.map(Obligation::Requirement)).chain(interfaces.map(Obligation::Interface))
}

/// Which of the carried items go first: a repair that nobody checked and a serious item
/// that a review named, then a defect that is open, then a disputed one. A gap comes
/// after all else, since nobody says that something is wrong there.
fn urgency(snapshot: &Snapshot, id: &ItemId) -> u8 {
    let mut all = snapshot.gathered.carried.iter();
    match all.find(|it| it.id == *id).map(|it| &it.what) {
        Some(Handed::Repair(_) | Handed::Named(_)) => 0,
        Some(Handed::Open(_)) => 1,
        Some(Handed::Disagreement(_)) => 2,
        Some(Handed::Gap(_)) | None => 3,
    }
}

/// The children that changed each path.
fn by_child(snapshot: &Snapshot) -> BTreeMap<&TreePath, BTreeSet<&str>> {
    let mut all: BTreeMap<&TreePath, BTreeSet<&str>> = BTreeMap::new();
    for change in &snapshot.gathered.changes {
        for touched in &change.paths {
            let own = all.entry(&touched.path).or_default();
            own.insert(&change.child);
        }
    }
    all
}

/// Whether one child alone answers for the requirement `one`: its own text alone demands
/// it, or no child's does and it is the only one that has to do with it. Its review had
/// all of it.
fn is_owned(one: &Requirement, snapshot: &Snapshot) -> bool {
    let demands = |child: &str| {
        let mut own = one.sources.iter().filter_map(|it| it.strip_prefix(child));
        own.any(|rest| rest.starts_with(':'))
    };
    match snapshot.children().filter(|it| demands(&it.name)).count() {
        0 => {
            let all = one.children.iter().chain(one.said.all());
            all.collect::<BTreeSet<_>>().len() == 1
        }
        demanding => demanding == 1,
    }
}

/// What the generic reviewer examines one by one in each area of `map`, and how many
/// more there are. It is what no review of a child can see: what those reviews handed on,
/// the interfaces between children, and the requirements that no single child owns. What
/// lies in two areas is on one list: that of the first that has room for it.
fn lists(map: &Map, snapshot: &Snapshot) -> Vec<(Vec<Obligation>, usize)> {
    let by_child = by_child(snapshot);
    // More than one child changed who produces or consumes it.
    let between = |name: &String| {
        let own = map.interfaces.all().iter().filter(|it| it.name == *name);
        let paths = own.flat_map(Interface::paths);
        let children = paths.filter_map(|it| by_child.get(it)).flatten();
        children.collect::<BTreeSet<_>>().len() > 1
    };
    let unowned: BTreeSet<&String> = (map.requirements.iter())
        .filter(|it| !is_owned(it, snapshot))
        .map(|it| &it.id)
        .collect();
    let mut taken = BTreeSet::new();
    let of = |area: &Area| {
        let mut carried: Vec<&ItemId> = area.carried.iter().collect();
        carried.sort_by_key(|it| urgency(snapshot, it));
        let (first, last): (Vec<&ItemId>, Vec<&ItemId>) =
            (carried.into_iter()).partition(|it| urgency(snapshot, it) < 3);
        let of = |it: &ItemId| Obligation::Carried(it.clone());
        let interfaces = area.interfaces.iter().filter(|it| between(it)).cloned();
        let requirements = area.obligations.iter().filter(|it| unowned.contains(it));
        let mut owes: Vec<Obligation> = (first.into_iter().map(of))
            .chain(interfaces.map(Obligation::Interface))
            .chain(requirements.cloned().map(Obligation::Requirement))
            .chain(last.into_iter().map(of))
            .filter(|it| !taken.contains(it))
            .collect();
        let left_out = owes.len().saturating_sub(LISTED);
        owes.truncate(LISTED);
        taken.extend(owes.iter().cloned());
        (owes, left_out)
    };
    map.areas.iter().map(of).collect()
}

/// What a specialist examines one by one of what `is_own`, and how many more there are:
/// its carried items first, in the order of the snapshot, and then what lies in the areas
/// with the most changed lines.
fn selected(
    map: &Map,
    changed: impl Fn(&TreePath) -> usize,
    is_own: impl Fn(&Obligation) -> bool,
) -> (Vec<Obligation>, usize) {
    let mut areas: Vec<&Area> = map.areas.iter().collect();
    areas.sort_by_cached_key(|it| Reverse(it.paths.iter().map(&changed).sum::<usize>()));
    let carried = map.carried.iter().cloned().map(Obligation::Carried);
    let all = carried.chain(areas.iter().flat_map(|it| asked_in(it)));
    let mut seen = BTreeSet::new();
    let mut owes: Vec<_> = all
        .filter(|it| is_own(it) && seen.insert(it.clone()))
        .collect();
    let left_out = owes.len().saturating_sub(LISTED);
    owes.truncate(LISTED);
    (owes, left_out)
}

/// The specialist nearest to each carried item, as the earlier rounds of the cycle
/// had it.
#[must_use]
pub fn known(place: &Place, earlier: &[Inventory]) -> BTreeMap<ItemId, Party> {
    let own = earlier.iter().filter(|it| it.place.same_unit(place));
    own.flat_map(|it| &it.coverage)
        .filter(|it| is_specialist(&it.reviewer))
        .filter_map(|it| match &it.what {
            Obligation::Carried(id) => Some((id.clone(), it.reviewer.clone())),
            _ => None,
        })
        .collect()
}

/// The question to the driver which specialist is nearest to each carried item.
/// `fault` says why its last answer could not be taken.
///
/// # Errors
/// The brief lacks the section (a test proves it doesn't).
pub fn ask_nearest(snapshot: &Snapshot, fault: Option<&str>) -> Result<String, String> {
    let mut text = format!("{}\n", section(DRIVER, "The nearest specialist")?);
    if let Some(fault) = fault {
        let _ = writeln!(text, "\nYour last answer could not be taken: {fault}");
    }
    for item in &snapshot.gathered.carried {
        let _ = writeln!(text, "\n## {}\n", item.id);
        for fact in item.what.facts() {
            let _ = writeln!(text, "- {}", fact.replace('\n', "\n  "));
        }
    }
    Ok(text)
}

/// Read the driver's `answer` to [`ask_nearest`].
///
/// # Errors
/// Its fault, in words for the driver.
pub fn read_nearest(snapshot: &Snapshot, answer: &str) -> Result<BTreeMap<ItemId, Party>, String> {
    let mut nearest = BTreeMap::new();
    for line in answer.lines().filter(|line| !line.trim().is_empty()) {
        let read = line.rsplit_once(':').and_then(|(item, focus)| {
            let item = item.trim().trim_start_matches("- ").trim_matches('`');
            let mut all = snapshot.gathered.carried.iter();
            let item = all.find(|it| it.id.as_str() == item)?.id.clone();
            let mut all = Specialty::ALL.into_iter();
            Some((item, all.find(|it| it.as_str() == focus.trim())?))
        });
        let Some((item, focus)) = read else {
            return Err(format!("`{line}` is no `<item>: <focus>`"));
        };
        if nearest.insert(item.clone(), specialist(focus)?).is_some() {
            return Err(format!("{item} stands there twice"));
        }
    }
    let mut all = snapshot.gathered.carried.iter();
    let left = all.find(|it| !nearest.contains_key(&it.id));
    left.map_or(Ok(nearest), |it| Err(format!("{} is left out", it.id)))
}

impl Assignments {
    /// The first wave of the round `place`, by the checked `map`, whose digest is
    /// `written`. `nearest` has a specialist for each carried item.
    ///
    /// # Errors
    /// A carried item without one.
    pub fn first(
        (place, snapshot): (&Place, &Snapshot),
        (map, written): (&Map, Digest),
        panel: &Panel,
        nearest: &BTreeMap<ItemId, Party>,
    ) -> Result<Self, String> {
        if let Some(item) = map.carried.iter().find(|it| !nearest.contains_key(it)) {
            return Err(format!("no specialist is named for {item}"));
        }
        let [demands, sides] = [Specialty::Requirements, Specialty::Data].map(specialist);
        let (demands, sides) = (demands?, sides?);
        let lines = snapshot.paths();
        let changed = |it: &TreePath| lines.get(it).copied().unwrap_or_default();
        let mut wave = Vec::new();
        for one in panel.finders(Level::Epic) {
            let reviewer = party(&one.role)?;
            let attempts = [
                ATTEMPTS,
                (panel.substitutes(&reviewer).next()).map_or(0, |_| ATTEMPTS),
            ];
            let mut give = |own: &str, part: Part| {
                wave.push(Assigned {
                    reviewer: reviewer.clone(),
                    assignment: name(place.round, own)?,
                    ask: 1,
                    part,
                    attempts,
                });
                Ok::<_, String>(())
            };
            if one.role.specialty.is_none() {
                let lists = lists(map, snapshot);
                for (number, (area, (owes, left_out))) in
                    (1..=GENERIC_CALLS).zip(map.areas.iter().zip(lists))
                {
                    let part = Part {
                        areas: BTreeSet::from([area.name.clone()]),
                        paths: area.paths.iter().cloned().collect(),
                        owes,
                        left_out,
                        ..Part::default()
                    };
                    give(&format!("area-{number}"), part)?;
                }
                continue;
            }
            let is_own = |one: &Obligation| {
                reviewer
                    == *match one {
                        Obligation::Requirement(_) => &demands,
                        Obligation::Interface(_) => &sides,
                        Obligation::Carried(id) => &nearest[id],
                    }
            };
            let (owes, left_out) = selected(map, changed, is_own);
            let part = Part {
                kind: Kind::Areas,
                areas: map.areas.iter().map(|it| it.name.clone()).collect(),
                paths: (map.areas.iter())
                    .flat_map(|it| it.paths.iter().cloned())
                    .collect(),
                owes,
                left_out,
                ..Part::default()
            };
            give("areas", part)?;
        }
        Ok(Self {
            place: place.clone(),
            map: written,
            waves: vec![wave],
        })
    }

    /// Every assignment, in the order that they were given out.
    pub fn all(&self) -> impl Iterator<Item = &Assigned> {
        self.waves.iter().flatten()
    }

    /// The next wave: what each answer of the generic reviewer left out of its list,
    /// asked once more in the same conversation. A specialist's goes to nobody.
    #[must_use]
    pub fn next(&self, answers: &[Answered<'_>]) -> Vec<Assigned> {
        let mut wave = Vec::new();
        for (given, call, looked) in answers {
            let is_asked = |it: &Assigned| {
                it.ask > given.ask
                    && it.reviewer == given.reviewer
                    && it.assignment == given.assignment
            };
            if given.ask > 1 || is_specialist(&given.reviewer) || self.all().any(is_asked) {
                continue;
            }
            let (mut owes, mut why) = (Vec::new(), Vec::new());
            for what in &given.part.owes {
                let said = looked.iter().find(|it| it.what == *what);
                let open = match said.map(|it| &it.result) {
                    Some(Examined::Yes { .. }) => continue,
                    Some(Examined::No { why }) => why.clone(),
                    None => "the answer says nothing of it".to_owned(),
                };
                owes.push(what.clone());
                why.push(open);
            }
            if owes.is_empty() {
                continue;
            }
            // Its conversation is that of whoever answered.
            let attempts = if call.stands_for.is_some() {
                [0, ATTEMPTS]
            } else {
                given.attempts
            };
            wave.push(Assigned {
                ask: given.ask + 1,
                part: Part {
                    kind: Kind::Again,
                    owes,
                    why,
                    left_out: 0,
                    ..given.part.clone()
                },
                attempts,
                ..(*given).clone()
            });
        }
        wave
    }
}

/// What each of `answers` says of what it was assigned. They are in the order that they
/// were asked: what a conversation says when asked once more takes the place of what it
/// said before.
#[must_use]
pub fn coverage(answers: &[Answered<'_>]) -> Vec<Coverage> {
    let mut all: Vec<Coverage> = Vec::new();
    for (given, call, looked) in answers {
        for it in *looked {
            let one = Coverage {
                what: it.what.clone(),
                reviewer: call.reviewer.clone(),
                assignment: given.assignment.clone(),
                result: it.result.clone(),
            };
            let is_same = |it: &&mut Coverage| {
                (&it.what, &it.reviewer, &it.assignment)
                    == (&one.what, &one.reviewer, &one.assignment)
            };
            match all.iter_mut().find(is_same) {
                Some(before) => *before = one,
                None => all.push(one),
            }
        }
    }
    all
}

impl Assigned {
    /// The changed or named paths that it is about: its own, and those of what it
    /// has to examine.
    #[must_use]
    pub fn paths<'a>(&'a self, map: &'a Map) -> BTreeSet<&'a TreePath> {
        let owed = self.part.owes.iter().flat_map(|it| paths_of(map, it));
        owed.chain(&self.part.paths).collect()
    }

    /// What its reviewer is told of the subject. `files` says what the material's
    /// files are.
    ///
    /// # Errors
    /// The brief lacks a section (a test proves it doesn't).
    pub fn scope(&self, files: &str, later: bool) -> Result<String, String> {
        let focused = is_specialist(&self.reviewer);
        let is_first = self.part.kind == Kind::Areas;
        let selection = if focused {
            "A specialist's selection"
        } else {
            "A selection"
        };
        let own = match self.part.kind {
            Kind::Areas => "Your areas",
            Kind::Again => "Only what was left out",
        };
        let mut text = format!("{files}\n\n{}\n\n", section(SCOPE, "The epic")?);
        text.push_str(&section(SCOPE, own)?);
        for (due, heading) in [
            (later, "A later round"),
            (!self.part.owes.is_empty(), "What you have to examine"),
            (self.part.left_out > 0, selection),
            (is_first && !focused, "After the list"),
        ] {
            if due {
                let _ = write!(text, "\n\n{}", section(SCOPE, heading)?);
            }
        }
        Ok(text)
    }

    /// The file `assigned.md`: its areas and paths, and what it has to examine.
    #[must_use]
    pub fn list(&self, map: &Map, snapshot: &Snapshot) -> String {
        let mut text = String::from("# Assigned to you\n");
        for area in map
            .areas
            .iter()
            .filter(|it| self.part.areas.contains(&it.name))
        {
            let _ = writeln!(text, "\nArea `{}`: {}", area.name, area.title);
        }
        if !self.part.paths.is_empty() {
            let lines = snapshot.paths();
            text.push_str("\n## What the epic changed there, with the changed lines\n\n");
            for path in &self.part.paths {
                let count = lines.get(path).copied().unwrap_or_default();
                let _ = writeln!(text, "- `{path}`: {count}");
            }
        }
        if !self.part.owes.is_empty() {
            text.push_str("\n## Examine\n\n");
        }
        if self.part.left_out > 0 {
            let more = self.part.left_out;
            let _ = writeln!(text, "A selection: {more} more are not listed.\n");
        }
        for (at, one) in self.part.owes.iter().enumerate() {
            let number = at + 1;
            let _ = match one {
                Obligation::Requirement(id) => {
                    let entry = map.ledger.obligations.iter().find(|it| it.id == *id);
                    let row = map.requirements.iter().find(|it| it.id == *id);
                    let paths: Vec<&str> = paths_of(map, one)
                        .into_iter()
                        .map(TreePath::as_str)
                        .collect();
                    writeln!(
                        text,
                        "{number}: The requirement `{id}`: {}\n   It comes from: {}\n   Changed for it: {}",
                        entry.map_or("", |it| &it.requirement),
                        row.map_or(String::new(), |it| it.sources.join(", ")),
                        paths.join(", ")
                    )
                }
                Obligation::Interface(name) => {
                    let found = map.interfaces.all().iter().find(|it| it.name == *name);
                    let paths = found.map_or(String::new(), |it| {
                        let paths = |all: &[TreePath]| {
                            let all: Vec<&str> = all.iter().map(TreePath::as_str).collect();
                            all.join(", ")
                        };
                        format!(
                            "its producers are {}; its consumers {}",
                            paths(it.producers.all()),
                            paths(it.consumers.all())
                        )
                    });
                    writeln!(text, "{number}: The interface `{name}`: {paths}")
                }
                Obligation::Carried(id) => {
                    let facts = facts_of(snapshot, id).join("\n   ");
                    writeln!(
                        text,
                        "{number}: The item `{id}` of `epic/carried.json`:\n   {facts}"
                    )
                }
            };
            if let Some(why) = self.part.why.get(at) {
                let _ = writeln!(text, "   It is still open, since: {why}");
            }
        }
        text
    }
}

/// What `snapshot` says of the item `id` that an earlier review handed on.
pub(super) fn facts_of(snapshot: &Snapshot, id: &ItemId) -> Vec<String> {
    let mut all = snapshot.gathered.carried.iter();
    let item = all.find(|it| it.id == *id);
    item.map_or_default(|it| it.what.facts())
}

/// The file `epic/earlier.md` for the round `place`: the claims of the review's
/// `rounds` before it, as `reviewer` may see them.
///
/// One that is private is told only to the reviewer whose findings are all private: what
/// another says of it, or of the same mistake elsewhere, can't be told from the rest.
///
/// # Errors
/// One whose claims aren't sorted.
pub fn earlier(place: &Place, rounds: &[Inventory], reviewer: &Party) -> Result<String, String> {
    let (mut closed, mut repaired) = (String::new(), String::new());
    let mut withheld = 0;
    // One that this cycle raised again already.
    let here = rounds.iter().filter(|it| it.place.same_unit(place));
    let again: Vec<&ClaimRef> = here.flat_map(|it| &it.known).map(|it| &it.claim).collect();
    for round in rounds {
        let routed = round.routed()?;
        let is_kept = |id| routed.repair.iter().any(|it| it.claims.contains(id));
        for claim in &round.claims {
            if reviewer.as_str() != SECURITY && told_in_private(round, [&claim.id]) {
                withheld += 1;
                continue;
            }
            // An earlier cycle read other trees.
            let own = ClaimRef {
                place: round.place.clone(),
                claim: claim.id.clone(),
            };
            let is_back = again.contains(&&own);
            let to = if !round.place.same_unit(place) && is_kept(&claim.id) && !is_back {
                &mut repaired
            } else {
                &mut closed
            };
            let _ = write!(
                to,
                "\n## {} at {}\n\n{}\n",
                claim.title,
                claim.at,
                claim.texts.first().map_or("", String::as_str)
            );
        }
    }
    let mut text = String::new();
    for (heading, claims) in [
        ("Raised on these trees, or closed", closed),
        ("Kept in an earlier cycle, on earlier trees", repaired),
    ] {
        if !claims.is_empty() {
            let _ = write!(text, "# {heading}\n{claims}\n");
        }
    }
    if withheld > 0 {
        let _ = writeln!(
            text,
            "# Not shown\n\n{withheld} claims are another reviewer's alone."
        );
    }
    Ok(text)
}

impl Record for Assignments {
    const KIND: &'static str = "review-assignments";
    /// 3 since #10751: a limited list for each of at most [`GENERIC_CALLS`] conversations.
    const VERSION: u32 = 3;
    type Id = Place;

    fn check(&self) -> Result<(), String> {
        of_an_epic(&self.place)?;
        distinct(
            "an assignment",
            self.all().map(|it| (&it.reviewer, &it.assignment, it.ask)),
        )?;
        for one in self.all() {
            distinct("an assigned thing", &one.part.owes)?;
            if one.attempts == [0, 0] {
                return Err(format!("nobody may answer {}", one.assignment));
            }
        }
        if self.waves.iter().any(Vec::is_empty) {
            return Err("it has an empty wave".to_owned());
        }
        Ok(())
    }

    fn id(&self) -> Place {
        self.place.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        implement_epic::epic_snapshot::{
            Carried, Change, Child, Collected, Gathered, Touched,
            map::{self, Area, By},
        },
        review_engine::{
            call::Duty,
            claims::{Claim, Group, Known, Outcome, Sorting},
            ledger::{Answer, Ledger},
            left::{Gap, Open},
            subject::{ClaimId, FindingRef, Severity, Unit},
            verdict::Side,
        },
    };

    fn cycle(cycle: u8, round: u8) -> Place {
        Place {
            subject: "a/app#1".to_owned(),
            unit: Unit::Epic { cycle },
            round,
        }
    }

    fn assigned(kind: Kind, owes: Vec<Obligation>) -> Assigned {
        Assigned {
            reviewer: Party::new("epic-generic").expect("party"),
            assignment: Assignment::new("area-1").expect("assignment"),
            ask: 1,
            part: Part {
                kind,
                owes,
                ..Part::default()
            },
            attempts: [2, 2],
        }
    }

    /// Each kind of assignment has its own section, and no more of the others.
    #[test]
    fn a_scope_has_the_sections_that_are_due() {
        let kinds = [
            (Kind::Areas, "two implementations"),
            (Kind::Again, "Examine these things alone"),
        ];
        for (kind, own) in kinds {
            for later in [false, true] {
                for owes in [vec![], vec![Obligation::Interface("run".to_owned())]] {
                    let one = assigned(kind, owes);
                    let text = one.scope("The files.", later).expect("scope");
                    assert!(
                        text.starts_with("The files.\n\nEach child's change"),
                        "{text}"
                    );
                    assert!(!text.contains("two reviewers"), "{text}");
                    for (other, words) in kinds {
                        assert_eq!(text.contains(words), other == kind, "{own}");
                    }
                    assert_eq!(text.contains("Look elsewhere"), later);
                    let numbered = text.contains("numbers what you answer for");
                    assert_eq!(numbered, !one.part.owes.is_empty());
                }
            }
        }
        // A specialist keeps to its focus, over all areas (#10748).
        let mut one = assigned(Kind::Areas, Vec::new());
        one.part.left_out = 1;
        let generic = one.scope("The files.", false).expect("scope");
        one.reviewer = Party::new("epic-tests").expect("party");
        let focused = one.scope("The files.", false).expect("scope");
        for (words, is_generic) in [("two implementations", true), ("by your focus over", false)] {
            assert_eq!(generic.contains(words), is_generic, "{generic}");
            assert_eq!(focused.contains(words), !is_generic, "{focused}");
        }
    }

    fn path(number: usize) -> TreePath {
        TreePath::new(&format!("a~app@main/{number}")).expect("path")
    }

    fn item(number: usize) -> ItemId {
        ItemId::new(&format!("s1.q{number}")).expect("item")
    }

    /// The map of an epic in `count` areas, the second of them the largest: `paths` changed
    /// paths, and as many requirements, interfaces and carried items as said. A child owns
    /// each even requirement.
    fn large(count: usize, [paths, requirements, interfaces, carried]: [usize; 4]) -> Map {
        let home = |path: usize| [0, 1, 1, 1, 1, 2, 3, 4, 5][path % 9] % count;
        let mut areas: Vec<Area> = (1..=count)
            .map(|area| Area {
                name: Assignment::new(&format!("drawn-{area}")).expect("name"),
                title: format!("Part {area}"),
                by: By::Program,
                within: Vec::new(),
                paths: Vec::new(),
                obligations: Vec::new(),
                interfaces: Vec::new(),
                carried: Vec::new(),
            })
            .collect();
        for number in 0..paths {
            areas[home(number)].paths.push(path(number));
        }
        // Most of them lie between two areas, and are in both.
        let at = |number: usize| [number % paths, (number * 5 + 1) % paths];
        let both = |number: usize| at(number).map(home).into_iter().collect::<BTreeSet<_>>();
        let rows = (0..requirements).map(|number| {
            for area in both(number) {
                areas[area].obligations.push(format!("r{number}"));
            }
            let children = (number % 2 == 0).then(|| "s1".to_owned());
            Requirement {
                id: format!("r{number}"),
                by: By::Judgment,
                sources: Vec::new(),
                criteria: Vec::new(),
                children: children.into_iter().collect(),
                said: Answer::None(String::new()),
                paths: at(number).map(path).into(),
                interfaces: Vec::new(),
                carried: Vec::new(),
                areas: Vec::new(),
            }
        });
        let rows = rows.collect();
        for number in 0..interfaces {
            for area in both(number) {
                areas[area].interfaces.push(format!("i{number}"));
            }
        }
        let sides = (0..interfaces).map(|number| {
            let [producer, consumer] = at(number).map(|it| Answer::Found(vec![path(it)]));
            Interface {
                name: format!("i{number}"),
                kind: map::Kind::Command,
                producers: producer,
                consumers: consumer,
                said: Vec::new(),
            }
        });
        for number in 0..carried {
            areas[number % count].carried.push(item(number));
        }
        Map {
            place: cycle(1, 1),
            snapshot: Digest::of("snapshot"),
            ledger: Ledger {
                version: 1,
                snapshot_sha256: String::new(),
                coverage: Vec::new(),
                obligations: Vec::new(),
            },
            requirements: rows,
            about: BTreeMap::new(),
            children: Vec::new(),
            interfaces: Answer::Found(sides.collect()),
            no_interface: BTreeMap::new(),
            carried: (0..carried).map(item).collect(),
            unsure: Vec::new(),
            areas,
        }
    }

    /// What the epic of `map` is: two children changed its paths in turn, each by `lines`
    /// lines. What is carried is `handed`, by its number.
    fn epic(map: &Map, lines: usize, handed: impl Fn(usize) -> Handed) -> Snapshot {
        let paths: BTreeSet<&TreePath> = map.areas.iter().flat_map(|it| &it.paths).collect();
        let change = |child: usize| Change {
            pr: format!("a/app!{child}"),
            child: format!("s{child}"),
            step: format!("s{child}"),
            tree: "a~app@main".to_owned(),
            before: None,
            last: None,
            identity: None,
            sure: "attributed".to_owned(),
            standing: "stands".to_owned(),
            within: None,
            text: Digest::of("text"),
            description: String::new(),
            said: Vec::new(),
            paths: (paths.iter().skip(child).step_by(2))
                .map(|it| Touched {
                    path: (*it).clone(),
                    lines,
                })
                .collect(),
        };
        Snapshot {
            place: map.place.clone(),
            forge: "github".to_owned(),
            host: "github.com".to_owned(),
            revisions: Vec::new(),
            gathered: Gathered {
                changes: (0..2).map(change).collect(),
                carried: (map.carried.iter().enumerate())
                    .map(|(number, id)| Carried {
                        id: id.clone(),
                        step: None,
                        prs: Vec::new(),
                        what: handed(number),
                        demands: None,
                    })
                    .collect(),
                ..Gathered::default()
            },
            earlier: Vec::new(),
            collected: Collected::default(),
            left_out: Vec::new(),
            criteria: Vec::new(),
            later: Vec::new(),
            told: Vec::new(),
            touches: Vec::new(),
            closed: Vec::new(),
            missing: Vec::new(),
        }
    }

    fn named(number: usize) -> Handed {
        Handed::Named(format!("it {number}"))
    }

    /// Its first wave, where each path has `lines` changed lines. The carried items go to
    /// the specialists in turn.
    fn given_out(map: &Map, lines: usize) -> Assignments {
        first(map, &epic(map, lines, named))
    }

    fn first(map: &Map, snapshot: &Snapshot) -> Assignments {
        let nearest = (map.carried.iter().cloned()).zip(Specialty::ALL.into_iter().cycle());
        let nearest = nearest.map(|(item, focus)| (item, specialist(focus).expect("one")));
        let panel = Panel::shipped().expect("panel");
        let written = Digest::of("map");
        Assignments::first(
            (&map.place, snapshot),
            (map, written),
            &panel,
            &nearest.collect(),
        )
        .expect("assignments")
    }

    fn of_role<'a>(wave: &'a [Assigned], reviewer: &str) -> Vec<&'a Assigned> {
        let all = wave.iter();
        all.filter(|it| it.reviewer.as_str() == reviewer).collect()
    }

    /// The sizes of epic #10465.
    const LARGE: [usize; 4] = [816, 2_824, 768, 742];

    /// #10751: the generic reviewer has one conversation for each area and never more than
    /// six, each specialist has one, and no epic's size changes that. Every changed path
    /// belongs to somebody.
    #[test]
    fn an_epic_has_a_call_for_each_area_and_each_specialist() {
        for (count, sizes, lines) in [
            (6, LARGE, 282),
            (6, LARGE, 20_000),
            (3, [30, 40, 20, 10], 100),
            (1, [3, 4, 0, 0], 10),
        ] {
            let map = large(count, sizes);
            let plan = given_out(&map, lines);
            let wave = &plan.waves[0];
            for role in ROLES.iter().filter(|it| it.specialty.is_some()) {
                let own = of_role(wave, role.id);
                assert_eq!(own.len(), 1, "{}", role.id);
                assert_eq!(own[0].part.areas.len(), count);
                assert_eq!(own[0].part.paths.len(), sizes[0]);
                assert!(own[0].part.owes.len() <= LISTED);
            }
            let own = of_role(wave, "epic-generic");
            assert_eq!([own.len(), wave.len()], [count, count + 5]);
            assert!(own.iter().all(|it| it.part.owes.len() <= LISTED));
            let listed: Vec<_> = own.iter().flat_map(|it| &it.part.owes).collect();
            let apart: BTreeSet<_> = listed.iter().collect();
            assert_eq!(apart.len(), listed.len(), "nothing is asked twice");
            let paths: BTreeSet<_> = own.iter().flat_map(|it| &it.part.paths).collect();
            assert_eq!(paths.len(), sizes[0]);
            assert_eq!(plan.check(), Ok(()));
        }
    }

    /// #10751: an area's list has what no child's review could see, in this order: what
    /// those reviews handed on, the interfaces between children, the requirements that no
    /// child owns, and last what was only not looked at.
    #[test]
    fn a_list_has_what_no_childs_review_could_see() {
        let map = large(1, [9, 6, 9, 3]);
        let handed = |number| match number {
            0 => Handed::Gap(Gap {
                reviewer: Party::new("epic-generic").expect("party"),
                assignment: Assignment::new("area-1").expect("name"),
                what: None,
                why: "it was out".to_owned(),
            }),
            1 => Handed::Open(Open {
                item: item(1),
                severity: Severity::Blocking,
                why: "no test shows it".to_owned(),
                changed: Vec::new(),
            }),
            _ => named(number),
        };
        let wave = first(&map, &epic(&map, 1, handed)).waves.remove(0);
        let own = &of_role(&wave, "epic-generic")[0].part;
        let interface = |it: &usize| {
            // Path `number` is of child `number % 2`.
            let [producer, consumer] = [it % 9, (it * 5 + 1) % 9];
            producer % 2 != consumer % 2
        };
        let expected: Vec<Obligation> = [2, 1]
            .map(|it| Obligation::Carried(item(it)))
            .into_iter()
            .chain(
                (0..9)
                    .filter(interface)
                    .map(|it| Obligation::Interface(format!("i{it}"))),
            )
            .chain([1, 3, 5].map(|it| Obligation::Requirement(format!("r{it}"))))
            .chain([Obligation::Carried(item(0))])
            .collect();
        assert_eq!(own.owes, expected);
        assert!((1..9).contains(&(0..9).filter(interface).count()));
        assert_eq!(own.left_out, 0);
        // A longer list says that it is a selection.
        let wave = given_out(&large(1, [9, 300, 0, 0]), 1).waves.remove(0);
        let own = of_role(&wave, "epic-generic")[0];
        assert_eq!([own.part.owes.len(), own.part.left_out], [LISTED, 90]);
        let told = own.scope("The files.", false).expect("scope");
        assert!(told.contains("a selection"), "{told}");
    }

    /// #10751: a requirement that several children share is no single child's, and one that
    /// a child's own text demands is that child's, whoever changed its code.
    #[test]
    fn a_requirement_is_listed_unless_one_child_owns_it() {
        let mut map = large(1, [9, 5, 0, 0]);
        let of = |children: &[&str], source: &str| {
            let children: Vec<String> = children.iter().map(|it| (*it).to_owned()).collect();
            (children, source.split(' ').map(str::to_owned).collect())
        };
        let all = [
            of(&["a/app#2", "a/app#3"], "a/app#1:body:4"),
            of(&["a/app#2"], "a/app#1:body:5"),
            of(&["a/app#2", "a/app#3"], "a/app#2:body:1"),
            of(&[], "a/app#1:body:6"),
            of(&["a/app#2", "a/app#3"], "a/app#2:body:2 a/app#3:body:1"),
        ];
        for (row, (children, sources)) in map.requirements.iter_mut().zip(all) {
            (row.children, row.sources) = (children, sources);
        }
        let mut snapshot = epic(&map, 1, named);
        snapshot.gathered.children = ["a/app#2", "a/app#3"]
            .map(|name| Child {
                name: name.to_owned(),
                steps: Vec::new(),
            })
            .into();
        let wave = first(&map, &snapshot).waves.remove(0);
        let own = &of_role(&wave, "epic-generic")[0].part.owes;
        let expected = ["r0", "r3", "r4"].map(|it| Obligation::Requirement(it.to_owned()));
        assert_eq!(*own, expected);
    }

    /// #10751: what one area's list has no room for goes to the next area that it lies in.
    #[test]
    fn what_is_cut_from_one_list_is_on_the_next() {
        let mut map = large(2, [9, 0, 0, 0]);
        map = Map {
            requirements: large(2, [9, 70, 0, 0]).requirements,
            ..map
        };
        for row in &mut map.requirements {
            row.children.clear();
        }
        let ids = map.requirements.iter().map(|it| it.id.clone());
        map.areas[0].obligations = ids.collect();
        map.areas[1].obligations = vec!["r5".to_owned(), "r69".to_owned()];
        let wave = given_out(&map, 1).waves.remove(0);
        let own = of_role(&wave, "epic-generic");
        assert_eq!([own[0].part.owes.len(), own[0].part.left_out], [LISTED, 10]);
        let last = Obligation::Requirement("r69".to_owned());
        assert_eq!(own[1].part.owes, [last]);
    }

    /// #10748: what a specialist examines one by one: first its carried items, then what
    /// its focus asks in the areas with the most changed lines.
    #[test]
    fn a_specialist_has_the_nearest_sixty() {
        let map = large(6, [816, 2_824, 768, 150]);
        let wave = given_out(&map, 282).waves.remove(0);
        let count = |it: &Assigned| {
            let carried = |it: &&Obligation| matches!(it, Obligation::Carried(_));
            it.part.owes.iter().filter(carried).count()
        };
        // In the order of the snapshot, which begins with the repairs that nobody checked,
        // whatever area has them.
        let own = of_role(&wave, "epic-state")[0];
        let carried = own.part.owes.iter().filter_map(|it| match it {
            Obligation::Carried(id) => map.carried.iter().position(|it| it == id),
            _ => None,
        });
        assert!(carried.is_sorted(), "{:?}", own.part.owes);
        for (reviewer, all) in [("epic-data", 768 + 30), ("epic-requirements", 2_824 + 30)] {
            let own = of_role(&wave, reviewer)[0];
            assert_eq!([own.part.owes.len(), count(own)], [60, 30]);
            assert!(
                own.part.owes[..30]
                    .iter()
                    .all(|it| matches!(it, Obligation::Carried(_)))
            );
            assert_eq!(own.part.left_out, all - 60);
            for one in &own.part.owes[30..] {
                let is_there = match one {
                    Obligation::Requirement(id) => map.areas[1].obligations.contains(id),
                    Obligation::Interface(name) => map.areas[1].interfaces.contains(name),
                    Obligation::Carried(_) => false,
                };
                assert!(is_there, "{one:?}");
            }
            let told = own.scope("The files.", false).expect("scope");
            assert!(told.contains("a selection"), "{told}");
        }
        let own = of_role(&wave, "epic-state")[0];
        assert_eq!([own.part.owes.len(), own.part.left_out], [30, 0]);
        let told = own.scope("The files.", false).expect("scope");
        assert!(!told.contains("a selection"), "{told}");
    }

    /// #10751: what a conversation leaves out of its list is asked once more, in the same
    /// conversation and of whoever answered. A specialist's goes to nobody.
    #[test]
    fn what_is_left_out_is_asked_once_more_where_it_was() {
        let map = large(3, [30, 40, 20, 10]);
        let mut plan = given_out(&map, 282);
        let call = |it: &Assigned| CallId {
            place: map.place.clone(),
            reviewer: it.reviewer.clone(),
            stands_for: (it.assignment.as_str() == "area-2").then(|| it.reviewer.clone()),
            assignment: it.assignment.clone(),
            duty: Duty::Search,
            part: it.ask,
            attempt: 1,
        };
        let seen = |what: &Obligation| Looked {
            what: what.clone(),
            result: Examined::Yes {
                evidence: Vec::new(),
            },
            finding: None,
        };
        // The third area's answer has all but the first thing, the others have nothing.
        let given: Vec<_> = (plan.all())
            .map(|it| {
                let skip = if it.assignment.as_str() == "area-3" {
                    1
                } else {
                    usize::MAX
                };
                let looked: Vec<Looked> = it.part.owes.iter().skip(skip).map(seen).collect();
                (it.clone(), call(it), looked)
            })
            .collect();
        let answers: Vec<Answered<'_>> = (given.iter())
            .map(|(it, call, looked)| (it, call, &looked[..]))
            .collect();
        let next = plan.next(&answers);
        let told: Vec<_> = next
            .iter()
            .map(|it| (it.assignment.as_str(), it.ask, it.attempts))
            .collect();
        assert_eq!(
            told,
            [
                ("area-1", 2, [2, 2]),
                ("area-2", 2, [0, 2]),
                ("area-3", 2, [2, 2])
            ]
        );
        assert!(next.iter().all(|it| it.part.kind == Kind::Again));
        assert_eq!(next[0].part.owes, given[0].0.part.owes);
        assert_eq!(next[2].part.owes, given[2].0.part.owes[..1]);
        assert_eq!(next[2].part.why, ["the answer says nothing of it"]);
        // And never a third time.
        plan.waves.push(next.clone());
        assert_eq!(plan.check(), Ok(()));
        let again: Vec<_> = next.iter().map(|it| (it, call(it))).collect();
        let silent: Vec<Answered<'_>> = (again.iter())
            .map(|(it, call)| (*it, call, &[][..]))
            .chain(answers)
            .collect();
        assert_eq!(plan.next(&silent), []);
    }

    /// A defect that an earlier cycle kept may be back in the new trees. What was
    /// raised on the same trees, or is closed, isn't to be raised again.
    #[test]
    fn a_kept_claim_of_an_earlier_cycle_may_be_raised_again() {
        let of = |number, title: &str, outcome| {
            let claim = ClaimId::new("B001").expect("claim");
            Inventory {
                place: cycle(number, 1),
                revisions: Vec::new(),
                answered: Vec::new(),
                coverage: Vec::new(),
                claims: vec![Claim {
                    id: claim.clone(),
                    title: title.to_owned(),
                    at: "a.rs:1".to_owned(),
                    texts: vec!["it is lost".to_owned()],
                    from: Vec::new(),
                    older: None,
                    beside: None,
                    carried: BTreeSet::new(),
                    kept: false,
                }],
                known: Vec::new(),
                sorting: Sorting::Ended {
                    calls: Vec::new(),
                    groups: vec![Group {
                        claims: vec![claim],
                        outcome,
                    }],
                },
            }
        };
        // One voice wanted it repaired, and it was left.
        let mut apart = Outcome::tested(Side::Leave);
        apart.said[0].verdict.side = Side::Repair;
        let party = |name: &str| Party::new(name).expect("party");
        let rounds = [
            of(1, "kept before", Outcome::tested(Side::Repair)),
            of(1, "closed before", Outcome::tested(Side::Leave)),
            of(1, "filed before", Outcome::tested(Side::File)),
            of(1, "apart and left", apart),
            of(2, "kept here", Outcome::tested(Side::Repair)),
        ];
        let text = earlier(&cycle(2, 2), &rounds, &party("epic-data")).expect("text");
        let (closed, repaired) = text.split_once("# Kept in an earlier").expect("both");
        assert!(closed.contains("closed before") && closed.contains("kept here"));
        assert!(closed.contains("filed before") && closed.contains("apart and left"));
        assert!(repaired.contains("kept before"));
        assert!(!closed.contains("kept before") && !repaired.contains("closed"));
        assert!(!repaired.contains("filed") && !repaired.contains("apart"));

        // Raised again in this cycle, it is on these trees too.
        let mut rounds = rounds;
        let known = Known {
            kept: false,
            from: FindingRef {
                place: cycle(2, 1),
                finder: Party::new("epic-generic").expect("party"),
                assignment: Assignment::new("whole").expect("assignment"),
                number: 1,
                record: Digest::of("it"),
            },
            claim: ClaimRef {
                place: cycle(1, 1),
                claim: ClaimId::new("B001").expect("claim"),
            },
        };
        rounds[4].known.push(known);
        let text = earlier(&cycle(2, 2), &rounds[..], &party("epic-data")).expect("text");
        assert!(!text.contains("# Kept in an earlier"), "{text}");

        // Only whose every finding is private sees a private one.
        rounds[4].claims[0].texts = vec!["an attacker reads it".to_owned()];
        for (reviewer, sees) in [("epic-data", false), ("epic-security", true)] {
            let text = earlier(&cycle(2, 2), &rounds, &party(reviewer)).expect("text");
            assert_eq!(text.contains("kept here"), sees, "{text}");
            assert_eq!(text.contains("attacker"), sees, "{text}");
            assert!(text.contains("closed before"), "{text}");
        }
    }
}
