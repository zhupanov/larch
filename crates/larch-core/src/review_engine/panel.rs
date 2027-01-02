//! The reviewers of protocol 3 (#9549): who they are, what each may do, and
//! what each runs on.
//!
//! [`ROLES`] is the panel's contract. A role has an id that never changes its
//! meaning, its specialty and its rights. The shipped table [`SHIPPED`] assigns
//! each role the CLI, model and effort it runs on today, and repeats the
//! contract beside them, so that a row can be read alone. A table that says
//! otherwise is refused: a new assignment never changes a right.
//!
//! Roles, not CLIs, are what everything else is kept by. Two roles on the same
//! model stay two reviewers. Only the probe goes by [`Setup`], once for each.

use super::{
    call::CallId,
    subject::{Party, Unit},
};
use crate::{
    VENDOR_DESCRIPTORS, VendorProgram,
    implement_epic::{
        cost::prices::{Billing, PriceTable},
        table::data_file_rows,
    },
};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The assignments the skill ships.
pub const SHIPPED: &str = include_str!("../../../../skills/implement-epic/panel.tsv");

/// The header every panel file starts with, after its comments.
pub const HEADER: &str = "reviewer\tspecialty\trights\tcovers\tcli\tmodel\teffort";

/// What a specialist of the final review looks for, and what every generic
/// finder sweeps after a search of its own.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Specialty {
    Requirements,
    Data,
    State,
    Security,
    Tests,
}

impl Specialty {
    /// All five, in the order every text gives them.
    pub const ALL: [Self; 5] = [
        Self::Requirements,
        Self::Data,
        Self::State,
        Self::Security,
        Self::Tests,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Requirements => "requirements",
            Self::Data => "data",
            Self::State => "state",
            Self::Security => "security",
            Self::Tests => "tests",
        }
    }
}

/// What a reviewer may do.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Right {
    /// Search, and propose findings.
    Propose,
    /// Settle claims, by separate verdicts and a discussion of what differs.
    Negotiate,
    /// Check repairs.
    Check,
}

impl Right {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Propose => "propose",
            Self::Negotiate => "negotiate",
            Self::Check => "check",
        }
    }
}

/// Whose review a role takes part in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    /// The review of one child.
    Child,
    /// The final review of the epic.
    Epic,
}

/// One role of the panel's contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Role {
    pub id: &'static str,
    pub level: Level,
    /// `None` for a generic reviewer and its peer.
    pub specialty: Option<Specialty>,
    pub rights: &'static [Right],
    /// The role this one stands in for, and only when that one is out.
    pub covers: Option<&'static str>,
}

const FRONTIER: &[Right] = &[Right::Propose, Right::Negotiate, Right::Check];
const PROPOSES: &[Right] = &[Right::Propose];
const SETTLES: &[Right] = &[Right::Negotiate];

const fn role(id: &'static str, level: Level, rights: &'static [Right]) -> Role {
    Role {
        id,
        level,
        specialty: None,
        rights,
        covers: None,
    }
}

const fn specialist(id: &'static str, specialty: Specialty) -> Role {
    Role {
        specialty: Some(specialty),
        ..role(id, Level::Epic, PROPOSES)
    }
}

const fn substitute(id: &'static str, of: Role) -> Role {
    Role {
        id,
        covers: Some(of.id),
        ..of
    }
}

const CHILD_GENERIC: Role = role("child-generic", Level::Child, FRONTIER);
const CHILD_PEER: Role = role("child-peer", Level::Child, SETTLES);
const EPIC_GENERIC: Role = role("epic-generic", Level::Epic, FRONTIER);
const EPIC_PEER: Role = role("epic-peer", Level::Epic, &[Right::Negotiate, Right::Check]);

/// Every reviewer there is, in the order a table lists them.
///
/// The two voices that settle a review's claims, the generic reviewer and its peer,
/// have substitutes, and each is asked once those before it gave no answer. No other
/// role has one: a proposer that is out leaves a gap on record.
pub const ROLES: [Role; 16] = [
    CHILD_GENERIC,
    role("child-proposer", Level::Child, PROPOSES),
    substitute("child-generic-alternate", CHILD_GENERIC),
    substitute("child-generic-substitute", CHILD_GENERIC),
    CHILD_PEER,
    substitute("child-peer-substitute", CHILD_PEER),
    EPIC_GENERIC,
    specialist("epic-requirements", Specialty::Requirements),
    specialist("epic-data", Specialty::Data),
    specialist("epic-state", Specialty::State),
    specialist("epic-security", Specialty::Security),
    specialist("epic-tests", Specialty::Tests),
    EPIC_PEER,
    substitute("epic-generic-alternate", EPIC_GENERIC),
    substitute("epic-generic-substitute", EPIC_GENERIC),
    Role {
        // A check that the peer owes waits for the peer itself.
        rights: SETTLES,
        ..substitute("epic-peer-substitute", EPIC_PEER)
    },
];

impl Level {
    /// The voice of the generic reviewer's model.
    #[must_use]
    pub const fn generic(self) -> &'static str {
        match self {
            Self::Child => CHILD_GENERIC.id,
            Self::Epic => EPIC_GENERIC.id,
        }
    }

    /// The other voice.
    #[must_use]
    pub const fn peer(self) -> &'static str {
        match self {
            Self::Child => CHILD_PEER.id,
            Self::Epic => EPIC_PEER.id,
        }
    }
}

impl Role {
    #[must_use]
    pub fn may(&self, right: Right) -> bool {
        self.rights.contains(&right)
    }

    /// Whether this role answers for all of the repository's rules at its
    /// level: the generic reviewer that searches and checks, or its substitute.
    #[must_use]
    pub fn answers_for_rules(&self) -> bool {
        self.rights == FRONTIER
    }

    /// Whether it searches in every round, and isn't only a stand-in.
    #[must_use]
    pub fn finds(&self) -> bool {
        self.covers.is_none() && self.may(Right::Propose)
    }

    /// Whether another one stands in once this stand-in is out too.
    #[must_use]
    pub fn has_next(&self) -> bool {
        let mut later = ROLES.iter().skip_while(|it| it.id != self.id).skip(1);
        self.covers.is_some() && later.any(|it| it.covers == self.covers)
    }

    fn specialty_name(&self) -> &'static str {
        self.specialty.map_or("generic", Specialty::as_str)
    }

    fn rights_text(&self) -> String {
        self.rights
            .iter()
            .map(|right| right.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// The CLI, model and effort of a call.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub cli: VendorProgram,
    pub model: String,
    /// `None` for a model that takes none.
    pub effort: Option<String>,
}

impl fmt::Display for Setup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {}",
            self.cli.executable(),
            self.model,
            self.effort.as_deref().unwrap_or("-")
        )
    }
}

/// A role and what it runs on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reviewer {
    pub role: Role,
    pub setup: Setup,
}

/// What the probe of one setup found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetupProbe {
    pub setup: Setup,
    /// Why no call of it can run; `None` when one can.
    pub unavailable: Option<String>,
    pub billing: Billing,
}

/// An agent that the host itself runs, and no reviewer (#9558).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum HostRole {
    /// The operator's own session. The host started it before larch ran, so its
    /// assignment is only compared with what it runs on.
    LoopDriver,
    Session,
    Owner,
    Skill,
}

impl HostRole {
    /// All of them, in the order a table lists them.
    pub const ALL: [Self; 4] = [Self::LoopDriver, Self::Session, Self::Owner, Self::Skill];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::LoopDriver => "loop-driver",
            Self::Session => "session-agent",
            Self::Owner => "step-owner",
            Self::Skill => "skill-agent",
        }
    }

    /// The agent type of its launch: a file under `agents/`, or the host's own
    /// for a skill, which may need any tool.
    #[must_use]
    pub const fn agent_type(self) -> &'static str {
        match self {
            Self::Session => "larch:epic-session",
            Self::Owner => "larch:epic-child-owner",
            Self::LoopDriver | Self::Skill => "general-purpose",
        }
    }
}

/// What a role of the host runs on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hosted {
    pub role: HostRole,
    pub setup: Setup,
}

impl Hosted {
    /// The arguments of the host's call besides description and prompt, one
    /// `<key> <value>` line each. The host takes a model by its family.
    #[must_use]
    pub fn launch_lines(&self) -> Vec<String> {
        let family = self.setup.model.split('-').nth(1).unwrap_or_default();
        let mut lines = vec![
            format!("agent-type {}", self.role.agent_type()),
            format!("model {family}"),
        ];
        lines.extend(
            self.setup
                .effort
                .iter()
                .map(|effort| format!("effort {effort}")),
        );
        lines
    }

    /// Whether `seen`, the model that the host recorded, is the assigned one. A
    /// date or a context window after its name makes no other version.
    #[must_use]
    pub fn runs_on(&self, seen: &str) -> bool {
        let rest = seen.strip_prefix(&self.setup.model);
        rest.is_some_and(|rest| {
            let dated = rest.strip_prefix('-').is_some_and(|date| {
                date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit())
            });
            rest.is_empty() || rest.starts_with('[') || dated
        })
    }
}

/// Every role with its assignment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Panel {
    reviewers: Vec<Reviewer>,
    hosted: Vec<Hosted>,
}

impl Panel {
    /// The shipped assignments.
    ///
    /// # Errors
    /// Names the shipped file's faults (a test proves it has none).
    pub fn shipped() -> Result<Self, String> {
        Self::parse(SHIPPED)
    }

    /// Parse a panel file: one row for each of [`ROLES`] and of
    /// [`HostRole::ALL`]. A file with any fault assigns nothing.
    ///
    /// # Errors
    /// Every fault with its line, and each role without a row, `; `-separated.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (lines, mut faults) = data_file_rows(text, HEADER, |_| {});
        let mut reviewers: Vec<Reviewer> = Vec::new();
        let mut hosted: Vec<Hosted> = Vec::new();
        for (number, line) in lines {
            let id = line.split('\t').next().unwrap_or_default().trim();
            if let Some(role) = HostRole::ALL.into_iter().find(|role| role.id() == id) {
                match parse_hosted(line, role) {
                    Ok(_) if hosted.iter().any(|one| one.role == role) => {
                        faults.push(format!("line {number}: {id} is assigned twice"));
                    }
                    Ok(row) => hosted.push(row),
                    Err(why) => faults.push(format!("line {number}: {why}")),
                }
                continue;
            }
            match parse_row(line) {
                Ok(row) if reviewers.iter().any(|one| one.role.id == row.role.id) => {
                    faults.push(format!("line {number}: {} is assigned twice", row.role.id));
                }
                Ok(row) => reviewers.push(row),
                Err(why) => faults.push(format!("line {number}: {why}")),
            }
        }
        // A row with a fault of its own is named by that fault alone.
        if faults.is_empty() {
            faults.extend(
                ROLES
                    .iter()
                    .filter(|role| reviewers.iter().all(|one| one.role.id != role.id))
                    .map(|role| role.id)
                    .chain(
                        (HostRole::ALL.iter())
                            .filter(|role| hosted.iter().all(|one| one.role != **role))
                            .map(|role| role.id()),
                    )
                    .map(|id| format!("no row assigns {id}")),
            );
        }
        if faults.is_empty() {
            Ok(Self { reviewers, hosted })
        } else {
            Err(faults.join("; "))
        }
    }

    /// Every reviewer, in table order.
    #[must_use]
    pub fn reviewers(&self) -> &[Reviewer] {
        &self.reviewers
    }

    /// What the host's own `role` runs on.
    ///
    /// # Errors
    /// Names a role without an assignment, which no parsed table has.
    pub fn hosted(&self, role: HostRole) -> Result<&Hosted, String> {
        (self.hosted.iter())
            .find(|one| one.role == role)
            .ok_or_else(|| format!("no row assigns {}", role.id()))
    }

    /// The reviewer `id`.
    ///
    /// # Errors
    /// Refuses an id that is no reviewer's.
    pub fn reviewer(&self, id: &Party) -> Result<&Reviewer, String> {
        self.reviewers
            .iter()
            .find(|one| one.role.id == id.as_str())
            .ok_or_else(|| format!("`{id}` is no reviewer"))
    }

    /// The reviewer that `call` asks, if the contract lets it.
    ///
    /// # Errors
    /// Refuses one that has no right to the duty, works at another level, or
    /// stands in for a role that it doesn't cover.
    pub fn asked(&self, call: &CallId) -> Result<&Reviewer, String> {
        let reviewer = self.reviewer(&call.reviewer)?;
        let role = &reviewer.role;
        let level = match call.place.unit {
            Unit::Child { .. } => Level::Child,
            Unit::Epic { .. }
            | Unit::Repairs { .. }
            | Unit::Resolution { .. }
            | Unit::Closing { .. } => Level::Epic,
        };
        let right = call.duty.right();
        if role.level != level || !role.may(right) {
            return Err(format!("{} may not {} here", role.id, right.as_str()));
        }
        match (role.covers, &call.stands_for) {
            (None, None) => Ok(reviewer),
            (Some(role), Some(other)) if role == other.as_str() => Ok(reviewer),
            (Some(covers), _) => Err(format!("{} stands in for {covers} alone", role.id)),
            (None, Some(other)) => Err(format!("{} doesn't stand in for {other}", role.id)),
        }
    }

    /// The reviewers that search at `level` in every round.
    pub fn finders(&self, level: Level) -> impl Iterator<Item = &Reviewer> {
        self.reviewers
            .iter()
            .filter(move |one| one.role.level == level && one.role.finds())
    }

    /// The substitutes of the reviewer `id`, in the order of [`ROLES`], in which they
    /// are asked. None where the contract permits none.
    pub fn substitutes(&self, id: &Party) -> impl Iterator<Item = &Reviewer> {
        let own = ROLES.iter().filter(|role| role.covers == Some(id.as_str()));
        own.filter_map(|role| self.reviewers.iter().find(|one| one.role.id == role.id))
    }

    /// Each distinct setup once, in table order: what a session probes.
    #[must_use]
    pub fn setups(&self) -> Vec<Setup> {
        let mut setups: Vec<Setup> = Vec::new();
        for one in &self.reviewers {
            if !setups.contains(&one.setup) {
                setups.push(one.setup.clone());
            }
        }
        setups
    }

    /// Each reviewer with why it can't be called, `None` when it can.
    fn answers<'a>(
        &'a self,
        probes: &'a [SetupProbe],
    ) -> impl Iterator<Item = (&'a Reviewer, Option<&'a str>)> {
        self.reviewers.iter().map(|one| {
            let why = probes
                .iter()
                .find(|probe| probe.setup == one.setup)
                .map_or(Some("not probed"), |probe| probe.unavailable.as_deref());
            (one, why)
        })
    }

    /// The lines `reviewers` prints: one for each reviewer, then how each
    /// setup's calls are billed.
    #[must_use]
    pub fn report(&self, probes: &[SetupProbe]) -> Vec<String> {
        let reviewers = self.answers(probes).map(|(one, why)| {
            why.map_or_else(
                || format!("reviewer {} ok {}", one.role.id, one.setup),
                |why| format!("reviewer {} unavailable {why}", one.role.id),
            )
        });
        let billing = probes
            .iter()
            .map(|probe| format!("billing {} {}", probe.setup, probe.billing.as_str()));
        reviewers.chain(billing).collect()
    }

    /// The reviewers a session goes on without, each with the reason.
    ///
    /// # Errors
    /// Refuses a new loop when neither the child's generic reviewer nor one of its
    /// substitutes can be called: without one there is no review.
    pub fn admit(
        &self,
        probes: &[SetupProbe],
        new_loop: bool,
    ) -> Result<Vec<(&'static str, String)>, String> {
        let down: Vec<(&'static str, String)> = self
            .answers(probes)
            .filter_map(|(one, why)| Some((one.role.id, why?.to_owned())))
            .collect();
        let needed = |role: &Role| role.level == Level::Child && role.answers_for_rules();
        let without: Vec<String> = down
            .iter()
            .filter(|(id, _)| ROLES.iter().any(|role| role.id == *id && needed(role)))
            .map(|(id, why)| format!("{id} {why}"))
            .collect();
        if new_loop && without.len() == ROLES.iter().filter(|role| needed(role)).count() {
            return Err(format!(
                "no independent reviewer can be called: {}",
                without.join("; ")
            ));
        }
        Ok(down)
    }

    /// Refuse a panel whose calls could not be priced, whether or not they can
    /// run now.
    ///
    /// # Errors
    /// Names each reviewer, model and billing mode without a row in `prices`.
    pub fn check_priced(&self, probes: &[SetupProbe], prices: &PriceTable) -> Result<(), String> {
        let missing: Vec<String> = self
            .reviewers
            .iter()
            .filter_map(|one| {
                let billing = probes
                    .iter()
                    .find(|probe| probe.setup == one.setup)?
                    .billing;
                let why = prices.lookup(&one.setup.model, billing).err()?;
                Some(format!("{}: {why}", one.role.id))
            })
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!("no price for {}", missing.join("; ")))
        }
    }
}

/// The seven fields of a row, none of them empty.
fn cells(line: &str) -> Result<[&str; 7], String> {
    let cells: Vec<&str> = line.split('\t').map(str::trim).collect();
    let row: [&str; 7] = cells
        .try_into()
        .map_err(|_| format!("a row needs 7 fields, not `{}`", line.replace('\t', " ")))?;
    if row.iter().any(|cell| cell.is_empty()) {
        return Err(format!("{}: a field is empty", row[0]));
    }
    Ok(row)
}

/// A row of a role that the host runs. It has no rights of a reviewer, and the
/// host knows its own models alone.
fn parse_hosted(line: &str, role: HostRole) -> Result<Hosted, String> {
    let [id, specialty, rights, covers, cli, model, effort] = cells(line)?;
    if [specialty, rights, covers] != ["-"; 3] {
        return Err(format!(
            "{id}: it is no reviewer, so its specialty, rights and covers are `-`"
        ));
    }
    let setup = setup(id, cli, model, effort)?;
    if setup.cli != VendorProgram::Claude || model.split('-').count() < 3 {
        return Err(format!(
            "{id}: the host runs it, so its CLI is `claude` and its model `claude-<family>-<version>`"
        ));
    }
    Ok(Hosted { role, setup })
}

fn parse_row(line: &str) -> Result<Reviewer, String> {
    let [id, specialty, rights, covers, cli, model, effort] = cells(line)?;
    let role = ROLES
        .into_iter()
        .find(|role| role.id == id)
        .ok_or_else(|| format!("`{id}` is no reviewer of the panel"))?;
    for (what, given, want) in [
        (
            "its specialty is",
            specialty,
            role.specialty_name().to_owned(),
        ),
        ("its rights are", rights, role.rights_text()),
        ("it covers", covers, role.covers.unwrap_or("-").to_owned()),
    ] {
        if given != want {
            return Err(format!("{id}: {what} `{want}`, not `{given}`"));
        }
    }
    Ok(Reviewer {
        role,
        setup: setup(id, cli, model, effort)?,
    })
}

fn setup(id: &str, cli: &str, model: &str, effort: &str) -> Result<Setup, String> {
    let cli = VENDOR_DESCRIPTORS
        .get(cli)
        .ok_or_else(|| format!("{id}: `{cli}` is no CLI (claude, codex, cursor)"))?
        .program();
    if model.ends_with("-fast") {
        return Err(format!(
            "{id}: `{model}` is a dearer -fast mode; name the model itself"
        ));
    }
    Ok(Setup {
        cli,
        model: model.to_owned(),
        effort: (effort != "-").then(|| effort.to_owned()),
    })
}
