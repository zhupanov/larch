//! The panel of an epic's review (#9564): it has the whole epic searched once, by
//! the assignments of [`grand_panel`](larch_core::implement_epic::grand_panel).
//!
//! The assignments are on record before the first call. What an answer of the generic
//! reviewer leaves out of its list is asked once more, in the same conversation. Asked
//! again itself, this goes on from the records and repeats no answered call.

use super::{
    covering::{Covered, stand_ins},
    driving::{answered, load, save, text},
    grand::{CARRIED, Discovered, Discovering, Held, handed_on},
    local_findings::withheld,
    searching::{Asked, Ends, Searched, architecture_files, first_call, one, rule_files, together},
    settling::{Begin, at_once},
};
use crate::implement_epic_commands::{programs::programs, review_cli::ReviewClone};
use larch_core::{
    implement_epic::{
        epic_snapshot::{
            Carried, Handed, Pinned, Snapshot, Touched, TreePath, is_kept_private, is_shown_before,
            kept_private,
        },
        grand_panel::{
            Answered, Assigned, Assignments, Kind, ask_nearest, coverage, earlier, known,
            read_nearest,
        },
        sorting::record::{is_in_one_file, is_on},
    },
    review_engine::{
        call::CallId,
        claims::{Examined, Inventory},
        evidence::Findings,
        examined::{DESCRIPTIONS, Looked, NONE},
        left::Gap,
        material::PrChange,
        record::write,
        searching::{Material, StillFails, collect_with, is_architecture, staged},
        subject::{Digest, Evidence, EvidenceKind, ItemId, Obligation, Party, Revision},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path},
    sync::{Mutex, PoisonError},
};

const PLAN: &str = "assignments.json";
/// The question which specialist is nearest to each item that was handed on.
const NEAREST: &str = "specialists";
const TREES: &str = "Your working directory holds the frozen trees after the epic, one folder for each project and branch.";

/// Have the whole epic searched, as [`Discover`](super::grand::Discover) says.
///
/// # Errors
/// Records that don't belong together, and what the calls refuse.
pub fn discover(given: &Discovering<'_>) -> Result<Discovered, String> {
    let revisions: Vec<Revision> = (given.snapshot.revisions.iter())
        .map(Pinned::revision)
        .collect();
    let Some(mut plan) = planned(given)? else {
        return Ok(Discovered::Asked);
    };
    let mut answers: Vec<Findings> = Vec::new();
    let mut missing: Vec<Gap> = Vec::new();
    let mut asked = 0;
    loop {
        let batch: Vec<&Assigned> = plan.all().skip(asked).collect();
        asked += batch.len();
        match searched(given, &revisions, &batch)? {
            Ok((found, gaps)) => {
                answers.extend(found);
                // What nobody said of a thing when asked once more stays open by its name.
                let again = |gap: &Gap| {
                    let mut all = batch.iter();
                    all.any(|it| it.part.kind == Kind::Again && it.assignment == gap.assignment)
                };
                missing.extend(gaps.into_iter().filter(|it| !again(it)));
            }
            Err(held) => return Ok(Discovered::Held(held)),
        }
        let seen = looked(given, &answers);
        let own = by_assignment(&plan, &answers, &seen)?;
        let next = plan.next(&own);
        if next.is_empty() {
            // What an answer couldn't tell holds nobody up. Only an assignment without
            // an answer does.
            if !missing.is_empty() {
                return Ok(Discovered::Held(Held::Incomplete(missing)));
            }
            let of = (given.place, revisions.as_slice());
            let coverage = coverage(&own);
            let settled = settled(given.snapshot);
            let mut carried = Vec::new();
            for answer in &answers {
                carried.extend(on_private(given.snapshot, answer));
                carried.extend(on_withheld(given.earlier, answer)?);
                for one in &answer.examined {
                    if let (Obligation::Carried(item), Some(finding)) = (&one.what, one.finding)
                        && (settled.contains(item) || is_kept_private(item))
                    {
                        carried.push(StillFails {
                            call: answer.call.clone(),
                            finding,
                            item: item.clone(),
                            settled: settled.contains(item),
                            kept: is_kept_private(item),
                        });
                    }
                }
            }
            let found = collect_with(of, &answers, (coverage, &carried), given.earlier)?;
            return Ok(Discovered::Searched(Box::new(found)));
        }
        plan.waves.push(next);
        save(given.dir, PLAN, &plan)?;
    }
}

/// The findings of `answer` on items that are kept private, as their own words show it:
/// whoever doesn't have such an item on its list can't link a finding to it.
fn on_private(snapshot: &Snapshot, answer: &Findings) -> Vec<StillFails> {
    let mut all = Vec::new();
    for item in (snapshot.gathered.carried.iter()).filter(|it| is_kept_private(&it.id)) {
        for (finding, one) in (1..).zip(&answer.findings) {
            let older = one.older.as_deref().unwrap_or_default();
            if is_on(item, &one.at, &[&*one.title, &*one.text, older]) {
                all.push(StillFails {
                    call: answer.call.clone(),
                    finding,
                    item: item.id.clone(),
                    settled: false,
                    kept: true,
                });
            }
        }
    }
    all
}

/// The findings of `answer` in the file of a claim that is [`withheld`].
fn on_withheld(earlier: &[Inventory], answer: &Findings) -> Result<Vec<StillFails>, String> {
    let mut all = Vec::new();
    for claim in withheld(earlier)? {
        let item = kept_private(&ItemId::new(claim.id.as_str())?)?;
        for (finding, one) in (1..).zip(&answer.findings) {
            if is_in_one_file(&claim.at, &one.at) {
                all.push(StillFails {
                    call: answer.call.clone(),
                    finding,
                    item: item.clone(),
                    settled: false,
                    kept: true,
                });
            }
        }
    }
    Ok(all)
}

/// The items that an earlier review settled and handed on. That one of them still
/// fails is no new claim. What nobody reviewed gives new ones, and so does what is left of
/// a review whose records are lost.
fn settled(snapshot: &Snapshot) -> BTreeSet<&ItemId> {
    let settled = |it: &&Carried| {
        let what = &it.what;
        matches!(
            what,
            Handed::Repair(_) | Handed::Disagreement(_) | Handed::Open(_)
        ) && !is_shown_before(it)
    };
    let all = snapshot.gathered.carried.iter().filter(settled);
    all.map(|it| &it.id).collect()
}

/// The round's assignments, on record. `None` while the driver owes an answer.
fn planned(given: &Discovering<'_>) -> Result<Option<Assignments>, String> {
    let map = Digest::of(&write(given.map)?);
    if let Some(plan) = load::<Assignments>(given.dir, PLAN, given.place)? {
        return if plan.map == map {
            Ok(Some(plan))
        } else {
            Err("the round's assignments are of another map".to_owned())
        };
    }
    let Some(nearest) = nearest(given)? else {
        return Ok(None);
    };
    let plan = Assignments::first(
        (given.place, given.snapshot),
        (given.map, map),
        given.panel,
        &nearest,
    )?;
    save(given.dir, PLAN, &plan)?;
    Ok(Some(plan))
}

/// The specialist nearest to each item that was handed on. `None` while the driver
/// owes the answer.
fn nearest(given: &Discovering<'_>) -> Result<Option<BTreeMap<ItemId, Party>>, String> {
    let known = known(given.place, given.earlier);
    if given.map.carried.iter().all(|it| known.contains_key(it)) {
        return Ok(Some(known));
    }
    let (mut name, mut fault) = (NEAREST.to_owned(), None);
    for number in 2.. {
        let question = ask_nearest(given.snapshot, fault.as_deref())?;
        let Some(answer) = (given.ask)(&name, &question)? else {
            break;
        };
        match read_nearest(given.snapshot, &answer) {
            Ok(nearest) => return Ok(Some(nearest)),
            Err(why) => fault = Some(why),
        }
        name = format!("{NEAREST}-{number}");
    }
    Ok(None)
}

type Found = (Vec<Findings>, Vec<Gap>);

/// Have all of `batch` searched at the same time: the answers, and the
/// assignments that nobody answered.
fn searched(
    given: &Discovering<'_>,
    revisions: &[Revision],
    batch: &[&Assigned],
) -> Result<Result<Found, Held>, String> {
    let briefs = (batch.iter())
        .map(|it| Brief::of(given, it))
        .collect::<Result<Vec<_>, _>>()?;
    let mut due = Vec::new();
    for it in batch {
        let call = first(given, it)?;
        let dir = given.keeper.conversation(&it.reviewer, &it.assignment);
        if !answered(&dir, &call)? {
            due.push(call);
        }
    }
    let lacks: BTreeSet<&str> = (briefs.iter())
        .flat_map(|it| it.lacks.iter().map(String::as_str))
        .collect();
    let lacks = (!lacks.is_empty()).then(|| {
        let names: Vec<&str> = lacks.into_iter().collect();
        format!(
            "these patches are not in the cycle's `changes/`: {}; `epic-snapshot` for the same cycle writes them again",
            names.join(", ")
        )
    });
    // Nobody is asked to review what the brief would leave out without a word.
    let begin = |calls: &[CallId]| {
        let why = lacks.clone();
        why.map_or_else(|| (given.calls.begin)(calls), |why| Ok(Some(why)))
    };
    if !due.is_empty()
        && let Some(why) = begin(&due)?
    {
        return Ok(Err(Held::Refused(why)));
    }
    let refused = Mutex::new(None);
    let begin = |calls: &[CallId]| {
        let why = begin(calls)?;
        if why.is_some() {
            (refused.lock().unwrap_or_else(PoisonError::into_inner)).clone_from(&why);
        }
        Ok(why)
    };
    let both: Vec<(&Assigned, Brief)> = batch.iter().copied().zip(briefs).collect();
    let ends = at_once(&both, |(it, brief)| {
        let end = brief.ask(given, (it, revisions), &begin)?;
        Ok(match end {
            // The conversation has answered once, so there is a review.
            Covered::NoReviewer(missed) if it.part.kind == Kind::Again => {
                let whys = missed.iter().map(|one| one.why.as_str());
                Covered::Gap(Gap {
                    reviewer: it.reviewer.clone(),
                    assignment: it.assignment.clone(),
                    what: None,
                    why: whys.collect::<Vec<_>>().join("; "),
                })
            }
            other => other,
        })
    });
    let refused = refused.into_inner().unwrap_or_else(PoisonError::into_inner);
    Ok(match (held(ends)?, refused) {
        (Err(Held::Uncertain(open)), _) => Err(Held::Uncertain(open)),
        (Err(_), Some(why)) => Err(Held::Refused(why)),
        (other, _) => other,
    })
}

fn held(ends: Ends) -> Result<Result<Found, Held>, String> {
    Ok(Err(match together(ends)? {
        Searched::Done { answers, gaps, .. } => return Ok(Ok((answers, gaps))),
        Searched::NoReviewer(missed) => Held::NoReviewer(missed),
        Searched::SignedOut(party) => Held::SignedOut(party),
        Searched::Stopped => Held::Stopped,
        Searched::NotLaunched(why) => Held::NotLaunched(why),
        Searched::Uncertain(open) => Held::Uncertain(open),
    }))
}

/// The first call that `it` can come to.
fn first(given: &Discovering<'_>, it: &Assigned) -> Result<CallId, String> {
    let mut call = first_call(given.place, &it.reviewer, &it.assignment, it.ask);
    let dir = given.keeper.conversation(&it.reviewer, &it.assignment);
    if it.attempts[0] == 0
        && let Some(second) = stand_ins(given.panel, (&dir, &call), 0)?.first()
    {
        call.stands_for = Some(call.reviewer);
        call.reviewer = Party::new(second.role.id)?;
    }
    Ok(call)
}

/// What one assignment's reviewer reads.
struct Brief {
    scope: String,
    files: Vec<(String, String)>,
    rules: Vec<(String, String)>,
    /// The patches that the snapshot names and its folder lacks.
    lacks: Vec<String>,
}

impl Brief {
    fn of(given: &Discovering<'_>, it: &Assigned) -> Result<Self, String> {
        let later = given.earlier.iter().any(|round| !round.claims.is_empty());
        let mut files = given.material.to_vec();
        // Whoever reads a private item has to say which finding is on it.
        if let Some((_, text)) = files.iter_mut().find(|(name, _)| name == CARRIED) {
            let all = given.snapshot.gathered.carried.iter();
            let own: Vec<&Carried> = all
                .filter(|one| {
                    !is_kept_private(&one.id)
                        || it.part.owes.contains(&Obligation::Carried(one.id.clone()))
                })
                .collect();
            *text = handed_on(&own)?;
        }
        files.push(("assigned.md".to_owned(), it.list(given.map, given.snapshot)));
        if later {
            files.push((
                "epic/earlier.md".to_owned(),
                earlier(given.place, given.earlier, &it.reviewer)?,
            ));
        }
        let about = it.paths(given.map);
        let own = |paths: &[Touched]| paths.iter().any(|one| about.contains(&one.path));
        let mut lacks = Vec::new();
        for name in given.snapshot.patches(own) {
            match text(&given.changes.join(&name))? {
                Some(patch) => files.push((format!("epic/changes/{name}"), patch)),
                None => lacks.push(name),
            }
        }
        Ok(Self {
            scope: it.scope(given.scope, later)?,
            files,
            rules: rules(given, it)?,
            lacks,
        })
    }

    fn ask(
        &self,
        given: &Discovering<'_>,
        (it, revisions): (&Assigned, &[Revision]),
        begin: &Begin<'_>,
    ) -> Result<Covered<Findings>, String> {
        let finder = (it.reviewer.clone(), it.assignment.clone());
        let asked = Asked {
            demands: None,
            keeper: given.keeper,
            place: given.place,
            finders: std::slice::from_ref(&finder),
            part: it.ask,
            division: None,
            material: &Material {
                scope: &self.scope,
                files: &self.files,
                rules: &self.rules,
                rule_lists: "",
                revisions,
                holds: TREES,
                owes: &it.part.owes,
            },
            panel: given.panel,
            runs_on: given.calls.runs_on,
            takes_part: &[],
            holds: given.calls.holds,
            ledger: given.calls.ledger,
            lost: given.calls.lost,
            attempts: it.attempts,
            begin: Some(begin),
        };
        one(&asked, &finder, given.calls.launch)
    }
}

/// The rule files of each repository that `it` has a part of, under the name of their
/// tree: the architecture files as the epic found them, which it can't loosen for
/// itself, and the others as they are after it.
fn rules(given: &Discovering<'_>, it: &Assigned) -> Result<Vec<(String, String)>, String> {
    let about = it.paths(given.map);
    let is_own = |path: &TreePath| about.contains(path);
    let changed = by_tree(given.snapshot, &is_own);
    let found: Vec<Revision> = (given.snapshot.revisions.iter())
        .map(Pinned::revision)
        .collect();
    let after: Vec<Revision> = (found.iter())
        .map(|it| Revision {
            base: it.head.clone(),
            ..it.clone()
        })
        .collect();
    let mut rules = rules_at(given.trees, &after, &changed, rule_files)?;
    rules.retain(|(name, _)| !is_architecture(name));
    rules.extend(rules_at(given.trees, &found, &changed, architecture_files)?);
    Ok(rules)
}

/// The changed paths of `snapshot` which are `is_own`, by the name of their tree.
fn by_tree(
    snapshot: &Snapshot,
    is_own: &dyn Fn(&TreePath) -> bool,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut changed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in snapshot.paths().keys() {
        if is_own(path) {
            let (tree, name) = path.as_str().split_once('/').unwrap_or_default();
            let own = changed.entry(tree.to_owned()).or_default();
            own.insert(name.to_owned());
        }
    }
    changed
}

/// Reads rule files: [`rule_files`] or [`architecture_files`].
type Read =
    fn(&ReviewClone<'_>, &Revision, &BTreeSet<String>) -> Result<Vec<(String, String)>, String>;

/// What `read` finds of the rule files that bind the `changed` paths of each tree in the
/// folder `trees`, at the base of its revision, under the name of the tree.
fn rules_at(
    trees: &Path,
    revisions: &[Revision],
    changed: &BTreeMap<String, BTreeSet<String>>,
    read: Read,
) -> Result<Vec<(String, String)>, String> {
    let runner = programs();
    let mut rules = Vec::new();
    for revision in revisions {
        let tree = &revision.of;
        let Some(changed) = changed.get(tree) else {
            continue;
        };
        let clone = ReviewClone::new(&trees.join(tree), &runner);
        let own = read(&clone, revision, changed)?;
        rules.extend((own.into_iter()).map(|(name, text)| (format!("{tree}/{name}"), text)));
    }
    Ok(rules)
}

/// Add to `material` the architecture files above everything that the epic changed, as
/// it found them: for those who check, judge and discuss in its final review. `since`
/// is what a check reads anew; without it the snapshot's own trees are read.
///
/// # Errors
/// A commit or a file that can't be read.
pub fn add_architecture(
    material: &mut Vec<(String, String)>,
    (snapshot, trees): (&Snapshot, &Path),
    since: &[PrChange],
) -> Result<(), String> {
    let mut changed = by_tree(snapshot, &|_| true);
    for change in since {
        let own = changed.entry(change.now.of.clone()).or_default();
        own.extend(change.files.iter().map(|(_, path)| path.clone()));
    }
    let revisions: Vec<Revision> = if since.is_empty() {
        snapshot.revisions.iter().map(Pinned::revision).collect()
    } else {
        since.iter().map(|it| it.now.clone()).collect()
    };
    let rules = rules_at(trees, &revisions, &changed, architecture_files)?;
    let rules = rules.into_iter();
    material.extend(rules.map(|(name, text)| (staged(&name), text)));
    Ok(())
}

/// What each answer says of what it was assigned, where its evidence is in the
/// frozen trees.
fn looked(given: &Discovering<'_>, answers: &[Findings]) -> Vec<Vec<Looked>> {
    let one = |looked: &Looked| {
        let mut looked = looked.clone();
        if let Examined::Yes { evidence } = &looked.result {
            let told = |it: &Evidence| {
                let (file, _) = it.reference.split_once(':').unwrap_or((&it.reference, ""));
                given.material.iter().any(|(name, _)| name == file)
            };
            // Its author's words show nothing of what the code does.
            let has = |kind| {
                let mut own = evidence.iter().filter(|it| it.kind == kind);
                own.any(|it| it.reference != NONE)
            };
            let of_words = || {
                let mut carried = given.snapshot.gathered.carried.iter();
                let own = carried.find(|it| looked.what == Obligation::Carried(it.id.clone()));
                own.is_some_and(Carried::is_about_words)
            };
            let is_told = (evidence.iter()).any(|it| {
                it.kind == EvidenceKind::Contract && it.reference.starts_with(DESCRIPTIONS)
            });
            if is_told && !(has(EvidenceKind::Code) && has(EvidenceKind::Test)) && !of_words() {
                looked.result = Examined::No {
                    why: "it asks for more than what a pull request or a commit says, so it needs a `code` and a `test` line".to_owned(),
                };
                return looked;
            }
            let mut wrong = evidence.iter().filter(|it| match it.kind {
                EvidenceKind::Code | EvidenceKind::Test => {
                    it.reference != NONE && !is_there(given.trees, &it.reference)
                }
                EvidenceKind::Contract => it.reference.starts_with(DESCRIPTIONS) && !told(it),
                EvidenceKind::Run => false,
            });
            if let Some(bad) = wrong.next() {
                looked.result = Examined::No {
                    why: format!("its evidence `{}` is not there", bad.reference),
                };
            }
        }
        looked
    };
    (answers.iter())
        .map(|it| it.examined.iter().map(one).collect())
        .collect()
}

/// Whether `reference`, `<tree>/<file>:<line>`, names a line of a frozen tree.
/// Without a line it names the file.
fn is_there(trees: &Path, reference: &str) -> bool {
    let reference = reference.trim_matches('`');
    let (file, line) = match reference.rsplit_once(':') {
        Some((file, lines)) => {
            let digits = lines.find(|it: char| !it.is_ascii_digit());
            let first = &lines[..digits.unwrap_or(lines.len())];
            let Ok(line) = first.parse::<usize>() else {
                return false;
            };
            (file, Some(line))
        }
        None => (reference, None),
    };
    let own = Path::new(file);
    let own = own.strip_prefix(trees).unwrap_or(own);
    let inside = own
        .components()
        .all(|it| matches!(it, Component::Normal(_)));
    let path = trees.join(own);
    if !inside || !path.is_file() {
        return false;
    }
    line.is_none_or(|line| {
        let count = fs::read(&path).map_or(0, |all| all.split(|it| *it == b'\n').count());
        (1..=count).contains(&line)
    })
}

/// `answers` with their assignments, and with what they say as `seen` has it.
fn by_assignment<'a>(
    plan: &'a Assignments,
    answers: &'a [Findings],
    seen: &'a [Vec<Looked>],
) -> Result<Vec<Answered<'a>>, String> {
    let of = |(answer, seen): (&'a Findings, &'a Vec<Looked>)| {
        let call = &answer.call;
        let role = call.stands_for.as_ref().unwrap_or(&call.reviewer);
        let mut all = plan.all();
        let own = all.find(|it| {
            it.reviewer == *role && it.assignment == call.assignment && it.ask == call.part
        });
        let own = own.ok_or_else(|| format!("{call} has no assignment"))?;
        Ok((own, call, seen.as_slice()))
    };
    answers.iter().zip(seen).map(of).collect()
}
