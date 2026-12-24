//! What authorizes a landing to lift one PR's owed approval (#9204), read
//! live each time the landing asks: before the project's lock, again under
//! it after `land --check`, and last just before the privileged call.
//!
//! Two authorizations, tried in this order: (a) the step's issue carries a
//! lift section honoured for the PR's project; (b) the run's `lifts` row for
//! the PR, with the record behind it still valid: the operator's used
//! `lift` answer, or an open standing grant and its `granted.tsv` entry. The
//! row covers the PR at its head, at a head that makes the same change, or
//! at a head `lift-carry` carries it to. Nothing else authorizes a lift: no
//! epic row, no hand-written file, no agent's word.

use super::{
    Run,
    ledger::{RUN_TSV, read_pairs},
    lift_carry,
    lifting::{loop_dir, newest_carry},
};
use larch_core::implement_epic::{
    evidence::{Checked, Evidence, granted_holds},
    forge::{Authorization, LiftKind, RunForge},
    landing::same_change,
    lift::{Honoured, lift_section_honoured},
    operator_answers::Lift,
    table::{Step, project_of},
};
use std::path::Path;

/// What the landing read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Authorized {
    /// The lift may go ahead on this authorization.
    Yes(Authorization),
    /// Nothing authorizes it, and why.
    No(String),
    /// The operator's lift was given at another head and `lift-carry` says
    /// it does not carry: the carry record, or why none was written.
    NotCarried(String),
}

/// Why the operator's lift (b) authorizes nothing.
enum Refused {
    No(String),
    NotCarried(String),
}

/// Read what authorizes lifting `pr` of `step` at `head`.
pub(super) async fn authorize(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
    head: &str,
) -> Authorized {
    let project = project_of(pr).unwrap_or_default();
    let section = match &step.issue {
        Some(issue) => match lift_section_honoured(forge, issue, project).await {
            Honoured::Honoured => {
                return Authorized::Yes(Authorization {
                    kind: LiftKind::Section,
                    reference: issue.clone(),
                    words: String::new(),
                });
            }
            Honoured::NotHonoured(why) => why,
        },
        None => format!("{} has no issue", step.name),
    };
    match operator(forge, run, step, pr, head).await {
        Ok(authorization) => Authorized::Yes(authorization),
        Err(Refused::NotCarried(record)) => Authorized::NotCarried(record),
        Err(Refused::No(why)) => Authorized::No(format!("{section}; {why}")),
    }
}

/// (b): the run's `lifts` row for `pr`, valid and covering `head`.
async fn operator(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
    head: &str,
) -> Result<Authorization, Refused> {
    let no = Refused::No;
    let lifts = Evidence::<Lift>::read(&run.dir).map_err(|why| no(why.into()))?;
    let lift = lifts.of(pr).map_err(no)?;
    if lift.head != head && !same(forge, pr, &lift.head, head).await {
        carried(forge, run, step, pr, &lift.head, head).await?;
    }
    let dir = loop_dir(run).ok_or_else(|| Refused::No("the run has no loop".to_owned()))?;
    valid(run, &dir, &lift).map_err(no)?;
    let (kind, reference) = lift.grant.as_ref().map_or_else(
        || (LiftKind::Answer, lift.question.clone()),
        |grant| (LiftKind::Grant, grant.clone()),
    );
    Ok(Authorization {
        kind,
        reference,
        words: String::new(),
    })
}

/// Whether the record behind `lift` still holds: the used answer with no
/// hold after it, which needs neither grant ledger, or the open grant in the
/// operator's explicit words and its `granted.tsv` entry.
fn valid(run: &Run, dir: &Path, lift: &Checked<Lift>) -> Result<(), String> {
    if lift.grant.is_none() {
        return Evidence::read(dir)?.holds(lift);
    }
    let loop_id = read_pairs(&run.dir.join(RUN_TSV))
        .get("loop_id")
        .cloned()
        .unwrap_or_default();
    granted_holds(
        &Evidence::read(dir)?,
        &Evidence::read(dir)?,
        lift,
        &loop_id,
        &run.dir.display().to_string(),
    )
}

/// Whether `head` makes the change `lifted` made, both read from the PR's
/// target branch (a forge rebase). A read that fails says no.
async fn same(forge: &dyn RunForge, pr: &str, lifted: &str, head: &str) -> bool {
    let Some(project) = project_of(pr) else {
        return false;
    };
    let Ok(change) = forge.read_change(pr).await else {
        return false;
    };
    match (
        forge.diff(project, &change.base, lifted).await,
        forge.diff(project, &change.base, head).await,
    ) {
        (Ok(left), Ok(right)) => same_change(&left, &right),
        _ => false,
    }
}

/// Whether the lift at `from` carries to `to`: the step's newest carry
/// record for the PR when it is from `from` to `to`, else `lift-carry` run
/// now.
async fn carried(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
    from: &str,
    to: &str,
) -> Result<(), Refused> {
    let recorded = newest_carry(run, &step.name, pr)
        .map_err(Refused::No)?
        .filter(|(carry, _)| carry.from == from && carry.to == to);
    let (carry, record) = match recorded {
        Some((carry, path)) => (carry, Some(path)),
        None => lift_carry::carry(forge, run, &step.name, pr, from, to)
            .await
            .map_err(|why| Refused::No(format!("lift-carry failed: {why}")))?,
    };
    carry.not_carried.map_or(Ok(()), |why| {
        Err(Refused::NotCarried(
            record.map_or(why, |path| path.display().to_string()),
        ))
    })
}
