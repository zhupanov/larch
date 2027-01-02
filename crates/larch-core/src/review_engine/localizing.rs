//! What each project has to change for a defect of a whole epic (#9565).
//!
//! An epic may land in several projects, and what is posted in one of them holds
//! nothing of another. The settlement speaks of all at once. So the driver says
//! which projects have to change for each defect, and words the finding for each
//! of them alone. In an epic of one project nobody is asked.

use super::{
    asking::{Fields, Request, cited, condition_lines, labelled, one_line, severity, shown},
    claims::Inventory,
    posted::public,
    record::{Record, RecordRef, write},
    settled::{Condition, Item, Settled, Settlement},
    subject::{
        Evidence, EvidenceKind, ItemId, Party, Place, Severity, Unit, check_evidence, distinct,
        filled,
    },
};
use crate::implement_epic::{
    brief::section,
    epic_snapshot::file_name,
    panel_answer::{CLOSE, Fault, OPEN, no_key_mark, quoted},
    table::project_of,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt::Write as _, sync::LazyLock};

const DRIVER: &str =
    include_str!("../../../../skills/implement-epic/references/v3/grand-driver.md");

/// What stands for a slash in a name that [`as_name`] makes.
const SLASH: char = '~';

/// What comes after [`SLASH`] where the next part begins with a digit or with this.
/// No project's name can hold it.
pub(crate) const MARK: char = '+';

/// The name of a frozen tree up to its `@`, wherever a text has it.
static TREE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"((?:[A-Za-z0-9._-]|{SLASH}[{MARK}]?)+)@")).expect("a fixed expression")
});

/// `path`, of a project or a branch, as one name of a file or folder.
///
/// Each slash becomes `~`, which neither a project nor a branch can hold. Claude
/// Code refuses to read a path with a digit after a `~`, so a `+` comes between
/// them: `acme/3d` is `acme~+3d`. A part that begins with a `+` gets one more, and
/// no two paths have the same name.
#[must_use]
pub fn as_name(path: &str) -> String {
    let mut name = String::with_capacity(path.len());
    for (at, part) in path.split('/').enumerate() {
        if at > 0 {
            name.push(SLASH);
            if part.starts_with(|c: char| c.is_ascii_digit() || c == MARK) {
                name.push(MARK);
            }
        }
        name.push_str(part);
    }
    name
}

/// The project that [`as_name`] made `name` of.
fn project_of_name(name: &str) -> String {
    let parts = name.split(SLASH);
    let parts = parts.map(|it| it.strip_prefix(MARK).unwrap_or(it));
    parts.collect::<Vec<_>>().join("/")
}

/// The project of a frozen tree or of a path in one: `acme~app@main/src/a.rs`
/// is of `acme/app`.
#[must_use]
pub fn project_in(tree: &str) -> Option<String> {
    let (project, _) = tree.split_once('@')?;
    let named = project.contains(SLASH) && !project.contains(['/', ' ']);
    named.then(|| project_of_name(project))
}

/// The projects of every tree that `text` names, whatever stands around them.
pub(crate) fn projects_in(text: &str) -> BTreeSet<String> {
    let names = TREE
        .captures_iter(text)
        .map(|found| found.extract::<1>().1[0]);
    let trees = names.filter(|it| it.contains(SLASH));
    trees.map(project_of_name).collect()
}

/// A settled item that is to be repaired: a defect of the epic.
#[derive(Clone, Copy)]
pub struct Defect<'a> {
    pub item: &'a Item,
    pub severity: Severity,
    pub condition: &'a Condition,
}

/// The defects that `settlement` confirms, in its order.
pub fn defects(settlement: &Settlement) -> impl Iterator<Item = Defect<'_>> {
    settlement
        .items
        .iter()
        .filter_map(|item| match &item.outcome {
            Settled::Repair {
                severity,
                condition,
            } => Some(Defect {
                item,
                severity: *severity,
                condition,
            }),
            Settled::Left | Settled::File => None,
        })
}

/// The driver's words on each defect for each project that has to change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Locals {
    pub place: Place,
    pub settlement: RecordRef,
    pub by: Party,
    pub items: Vec<Local>,
}

/// One defect as one project is told it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Local {
    pub item: ItemId,
    pub project: String,
    pub title: String,
    /// What goes wrong in this project.
    pub failure: String,
    /// What has to hold in this project in its place.
    pub required: String,
    pub cases: Vec<String>,
    pub proof: String,
    pub evidence: Vec<Evidence>,
    /// This project's part of the repair.
    pub repair: String,
}

/// The labels of an answer.
const LABELS: [&str; 7] = [
    "title", "failure", "required", "case", "proof", "evidence", "repair",
];

impl Local {
    fn read(fields: &Fields, item: ItemId, project: &str, faults: &mut Vec<String>) -> Self {
        let what = format!("{item} in {project}");
        for (label, _) in (fields.0.iter()).filter(|(label, _)| !LABELS.contains(&label.as_str())) {
            faults.push(format!("{what} takes no `{label}:` line"));
        }
        let mut needed = |label: &str| fields.needed(label, &what, faults);
        Self {
            title: one_line(&needed("title")),
            failure: needed("failure"),
            required: needed("required"),
            proof: needed("proof"),
            repair: needed("repair"),
            cases: fields.all("case").map(str::to_owned).collect(),
            evidence: fields.pieces("evidence", &what, faults),
            item,
            project: project.to_owned(),
        }
    }

    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        let one = [
            &self.title,
            &self.failure,
            &self.required,
            &self.proof,
            &self.repair,
        ];
        let evidence = (self.evidence.iter()).flat_map(|it| [&it.reference, &it.shows]);
        one.into_iter()
            .chain(&self.cases)
            .chain(evidence)
            .map(String::as_str)
    }

    fn check(&self) -> Result<(), String> {
        let what = format!("{} in {}", self.item, self.project);
        for (part, text) in [
            ("project", &self.project),
            ("title", &self.title),
            ("failure", &self.failure),
            ("required result", &self.required),
            ("proof of a repair", &self.proof),
            ("repair", &self.repair),
        ] {
            filled(&what, part, text)?;
        }
        (self.cases.iter()).try_for_each(|case| filled(&what, "case", case))?;
        check_evidence(&what, &self.evidence, true)
    }

    /// Take the numbers of the settled `cases` off its own, in the order of the question.
    /// Gives those that it covers.
    fn covers(&mut self, cases: usize, faults: &mut Vec<String>) -> BTreeSet<usize> {
        let mut covered = BTreeSet::new();
        if cases == 0 {
            return covered;
        }
        for case in &mut self.cases {
            let number = case.split_once(':').and_then(|(number, rest)| {
                let number = number.trim().parse().ok()?;
                (1..=cases).contains(&number).then_some((number, rest))
            });
            if let Some((number, rest)) = number {
                covered.insert(number);
                *case = rest.trim().to_owned();
            } else {
                faults.push(format!(
                    "{} in {}: {} begins with no number of a settled case, as `case: 1: ...`",
                    self.item,
                    self.project,
                    quoted(case)
                ));
            }
        }
        covered
    }
}

/// Refuse `texts` and `evidence` that are of another of the `projects` than
/// `own`, whose people are told `what`. In an epic of one project a place that
/// names no tree is that one's. With several, each piece has to name its own.
pub(crate) fn stays_in(
    what: &str,
    own: &str,
    (texts, evidence): (&[&str], &[Evidence]),
    projects: &[String],
) -> Result<(), String> {
    for other in projects.iter().filter(|it| *it != own) {
        if texts.iter().any(|text| names(text, other, own)) {
            return Err(format!(
                "{what} names another project of the epic: say it without that one's name, files and text"
            ));
        }
    }
    let several = projects.iter().any(|it| it != own);
    // A contract can be an issue, which has no tree.
    let is_named = |it: &Evidence| {
        let reference = it.reference.to_lowercase();
        let own = own.to_lowercase();
        let name = as_name(&own);
        // A tree has the project's name with an `@` behind it, and a file with its
        // issue's or PR's text one with a `+`.
        it.kind != EvidenceKind::Code && reference.contains(&own)
            || ["@", "+"]
                .iter()
                .any(|mark| reference.contains(&format!("{name}{mark}")))
    };
    for one in evidence {
        let of = projects_in(&one.reference);
        let nowhere = of.is_empty() && several && !is_named(one);
        if nowhere || of.iter().any(|it| it != own) {
            return Err(format!(
                "{what}: evidence {} is not in this project's tree",
                quoted(&one.reference)
            ));
        }
    }
    Ok(())
}

/// Whether `text` names the project `other`, by its path or by its tree. `own`,
/// the project that is told, may begin with the other's name.
fn names(text: &str, other: &str, own: &str) -> bool {
    let within = |last: char| last.is_ascii_alphanumeric() || matches!(last, '_' | '-');
    let text = text.to_lowercase();
    let forms = |project: &str| {
        let project = project.to_lowercase();
        [as_name(&project), project]
    };
    (forms(other).iter().zip(&forms(own))).any(|(other, own)| {
        text.match_indices(other.as_str()).any(|(at, _)| {
            let (before, here) = text.split_at(at);
            let longer = own.starts_with(other.as_str()) && here.starts_with(own.as_str());
            let whole = !here[other.len()..].starts_with(within);
            whole && !longer && !before.ends_with(within)
        })
    })
}

/// Refuse a place that is no round of an epic's final review.
pub(crate) fn of_an_epic(place: &Place) -> Result<(), String> {
    match place.unit {
        Unit::Epic { .. } | Unit::Repairs { .. } | Unit::Resolution { .. } => Ok(()),
        _ => Err(format!(
            "{place} is no round, check or resolution of an epic's review"
        )),
    }
}

impl Record for Locals {
    const KIND: &'static str = "review-epic-locals";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        of_an_epic(&self.place)?;
        if !self.settlement.is_of::<Settlement>(&self.place) {
            return Err("the words are of another round's settlement".to_owned());
        }
        let named = self.items.iter().map(|it| (&it.item, &it.project));
        distinct("a defect in a project", named)?;
        self.items.iter().try_for_each(Local::check)
    }
}

/// Whom the findings of an epic are for.
#[derive(Clone, Copy, Debug)]
pub struct Audience<'a> {
    /// The projects that the epic lands in.
    pub projects: &'a [String],
    /// What the reviewers read and not everyone in these projects can, by its
    /// references.
    pub closed: &'a [String],
}

impl Audience<'_> {
    /// Whether the settlement's own words can hold what somebody in a project can't
    /// read. Then the driver has to word each finding.
    #[must_use]
    pub const fn has_others(&self) -> bool {
        self.projects.len() > 1 || !self.closed.is_empty()
    }

    /// Every project whose words the settlement can hold.
    fn sources(&self) -> Vec<String> {
        let mut all = self.projects.to_vec();
        for project in self.closed.iter().filter_map(|it| project_of(it)) {
            if !all.iter().any(|it| it == project) {
                all.push(project.to_owned());
            }
        }
        all
    }

    /// What no answer may name, as a section of its request.
    pub(super) fn note_closed(&self, body: &mut String) {
        if !self.closed.is_empty() {
            body.push_str("\n# What not everyone there can read\n\n");
            for reference in self.closed {
                let _ = writeln!(body, "- `{reference}`");
            }
        }
    }

    /// Refuse `texts` and `evidence`, for the people of `own`, that are of another project
    /// or name what not everyone there can read.
    pub(crate) fn admits(
        &self,
        what: &str,
        own: &str,
        (texts, evidence): (&[&str], &[Evidence]),
    ) -> Result<(), String> {
        let is_named = |it: &&String| texts.iter().any(|text| names_closed(text, it, own));
        if let Some(closed) = self.closed.iter().find(is_named) {
            return Err(format!(
                "{what} names {closed}, which not everyone in the epic's projects can read: say it without that one's name and words"
            ));
        }
        stays_in(what, own, (texts, evidence), &self.sources())
    }
}

/// Whether `text`, for the people of `own`, names the issue `closed`: whole, by its number
/// alone, by its address or by the file with its text.
#[must_use]
pub fn names_closed(text: &str, closed: &str, own: &str) -> bool {
    let mut forms = vec![closed.to_owned(), file_name(closed)];
    if let Some(at) = closed.rfind(['#', '!', '&']) {
        let (of, short) = closed.split_at(at);
        // Another project's number is one of their own there.
        if of == own || short.starts_with('&') {
            forms.push(short.to_owned());
        }
        for kind in ["issues", "work_items", "epics", "pull", "merge_requests"] {
            for between in ["", "-/"] {
                forms.push(format!("{of}/{between}{kind}/{}", &short[1..]));
            }
        }
    }
    forms.iter().any(|form| names(text, form, own))
}

impl Locals {
    /// Refuse words that don't fit `settlement`, or that are not for `audience`.
    ///
    /// # Errors
    /// Another settlement, a defect that no project has to change for, an item
    /// that is none, and words of one project in another's.
    pub fn fit(&self, settlement: &Settlement, audience: Audience<'_>) -> Result<(), String> {
        if self.settlement != RecordRef::of(settlement, &write(settlement)?) {
            return Err("the findings were worded for another settlement".to_owned());
        }
        let defects: BTreeSet<&ItemId> = (defects(settlement)).map(|it| &it.item.id).collect();
        let worded: BTreeSet<&ItemId> = self.items.iter().map(|it| &it.item).collect();
        if let Some(missing) = defects.difference(&worded).next() {
            return Err(format!("{missing} is worded for no project"));
        }
        if let Some(other) = worded.difference(&defects).next() {
            return Err(format!("{other} is no defect to repair"));
        }
        for one in &self.items {
            if !audience.projects.contains(&one.project) {
                return Err(format!("{} lands nothing in {}", self.place, one.project));
            }
            let what = format!("{} in {}", one.item, one.project);
            let texts: Vec<&str> = one.texts().collect();
            audience.admits(&what, &one.project, (&texts, &one.evidence))?;
        }
        Ok(())
    }
}

/// What the driver is asked, `None` when one project is told of what all there can
/// read, or nothing is to be repaired.
///
/// # Errors
/// The driver's brief lacks the section.
pub fn request(
    settlement: &Settlement,
    inventory: &Inventory,
    audience: Audience<'_>,
) -> Result<Option<Request>, String> {
    let defects: Vec<Defect<'_>> = defects(settlement).collect();
    if !audience.has_others() || defects.is_empty() {
        return Ok(None);
    }
    let lead = Party::new("driver")?;
    let text = section(DRIVER, "The findings of several projects")?;
    let mut body = format!(
        "# Findings to word\n\nYou speak as `{lead}`.\n\n{}\n\n# The projects\n\n",
        text.replace("{{open}}", OPEN).replace("{{close}}", CLOSE)
    );
    for project in audience.projects {
        let _ = writeln!(body, "- `{project}`");
    }
    audience.note_closed(&mut body);
    body.push_str("\n# The defects\n\n");
    for defect in &defects {
        let item = defect.item;
        let title = title(item, inventory).unwrap_or_default();
        let _ = writeln!(body, "## {}. {title}\n", item.id);
        let _ = writeln!(body, "It is {}.\n", severity(defect.severity));
        let mut text = String::new();
        let mut condition = defect.condition.clone();
        for (number, case) in (1..).zip(&mut condition.cases) {
            *case = format!("{number}: {case}");
        }
        condition_lines(&mut text, &condition);
        for one in &item.evidence {
            let _ = writeln!(text, "evidence: {}", shown(one));
        }
        for way in &defect.condition.ways {
            let _ = writeln!(text, "a finder's way to repair it: {way}");
        }
        let _ = writeln!(body, "{}", cited(&text));
    }
    let items = defects.iter().map(|it| it.item.id.clone()).collect();
    Ok(Some(Request::new(lead, items, &body)))
}

/// The title of the first claim of `item`.
#[must_use]
pub fn title(item: &Item, inventory: &Inventory) -> Option<String> {
    let first = item.claims.first()?;
    let claim = inventory.claim(&first.claim)?;
    Some(one_line(&claim.title))
}

/// The driver's `answer` to `request`, checked against the settlement.
///
/// # Errors
/// Every fault of its form, or what [`Locals::fit`] refuses, in words that can
/// be told to the driver.
pub fn take(
    request: &Request,
    settlement: &Settlement,
    audience: Audience<'_>,
    answer: &str,
) -> Result<Locals, Fault> {
    no_key_mark(answer)?;
    let (sections, mut faults) = labelled(request, answer, &|it| LABELS.contains(&it))?;
    let mut items = Vec::new();
    for (heading, fields) in &sections {
        let named = heading.split_once(" in ");
        let named = named.and_then(|(id, project)| Some((ItemId::new(id.trim()).ok()?, project)));
        let Some((item, project)) = named else {
            faults.push(format!("{} is no `<defect> in <project>`", quoted(heading)));
            continue;
        };
        items.push(Local::read(fields, item, project.trim(), &mut faults));
    }
    for defect in defects(settlement) {
        let (id, cases) = (&defect.item.id, defect.condition.cases.len());
        let own = items.iter_mut().filter(|it| it.item == *id);
        let covered: BTreeSet<usize> = own.flat_map(|it| it.covers(cases, &mut faults)).collect();
        let missing = (1..=cases).filter(|it| !covered.contains(it));
        faults.extend(missing.map(|it| format!("{id}: no project has a `case: {it}: ...` line")));
    }
    if !faults.is_empty() {
        return Err(Fault::new(faults.join("; ")));
    }
    let locals = Locals {
        place: settlement.place.clone(),
        settlement: RecordRef::of(settlement, &write(settlement).map_err(Fault::new)?),
        by: request.role.clone(),
        items,
    };
    let locals = public(&locals)?;
    locals.fit(settlement, audience).map_err(Fault::new)?;
    Ok(locals)
}

#[cfg(test)]
mod tests {
    use super::{as_name, names, project_in, projects_in};
    use std::collections::BTreeSet;

    /// Projects of both forges and branches, those that could be taken for another
    /// included.
    const PATHS: [&str; 12] = [
        "acme/app",
        "acme/3d-viewer",
        "acme/-3d-viewer",
        "acme/_3d-viewer",
        "acme/.3d-viewer",
        "3m/7/9lives",
        "3m/79lives",
        "release/3.x",
        "release/+3.x",
        "release/++3.x",
        "release/+x",
        "release/x",
    ];

    /// #10638: Claude Code refuses to read a path with a digit after a `~`.
    #[test]
    fn no_name_has_a_digit_after_a_tilde_and_no_two_are_alike() {
        let made = PATHS.map(as_name);
        for name in &made {
            let refused = |part: &str| part.starts_with(|c: char| c.is_ascii_digit());
            assert!(!name.split('~').skip(1).any(refused), "{name}");
            assert!(!name.contains('/'), "{name}");
        }
        assert_eq!(made.iter().collect::<BTreeSet<_>>().len(), PATHS.len());
        assert_eq!(made[0], "acme~app");
        assert_eq!(made[1], "acme~+3d-viewer");
    }

    #[test]
    fn a_name_tells_its_project() {
        for project in &PATHS[..7] {
            let at = format!("{}@release~+3.x/src/a.rs:3", as_name(project));
            assert_eq!(project_in(&at).as_deref(), Some(*project));
            let text = format!("`{at}`, beside x+{at}");
            let own = BTreeSet::from([(*project).to_owned()]);
            assert_eq!(projects_in(&text), own, "{text}");
        }
        let two = projects_in("a~+3d@main/a.rs:3→a~lib@main/b.rs:7, me@example.com");
        assert_eq!(two, BTreeSet::from(["a/3d".to_owned(), "a/lib".to_owned()]));
    }

    #[test]
    fn a_text_that_names_another_projects_tree_is_seen() {
        let text = "acme~+3d-viewer@main/a.rs loses it";
        assert!(names(text, "acme/3d-viewer", "acme/app"));
        assert!(!names(text, "acme/3d", "acme/3d-viewer"));
        assert!(!names(text, "acme/app", "acme/3d-viewer"));
        for file in ["sources/acme~+3d+12.md", "epic/changes/acme~+3d+12.patch"] {
            assert!(names(file, "acme/3d", "acme/3d-viewer"), "{file}");
            assert!(!names(file, "acme/3d-viewer", "acme/3d"), "{file}");
        }
    }
}
