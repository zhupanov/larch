//! `approvals read` (#9197): what one PR at a head owes before it may merge,
//! as the run's forge reads it from the PR's own base branch.

use super::{ApprovalsReadArgs, Outcome, Run, Verb, binding::with_forge};
use larch_core::implement_epic::{
    ci::full_sha,
    forge::{ApprovalTarget, Kept, Requirement},
    table::project_of,
};

/// Print `none`, `lift <what>` or `kept <why>` for one PR at its head;
/// writes nothing. A PR that can't be read at all is `kept unreadable: PR`.
///
/// # Errors
/// A malformed `--pr` or `--head`, or a run that can't be opened.
pub fn approvals_read(args: &ApprovalsReadArgs) -> Verb {
    full_sha(&args.head)?;
    if project_of(&args.pr).is_none() {
        return Err(format!("`{}` is no PR reference", args.pr));
    }
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _pace| {
        let target = ApprovalTarget::Change {
            change: &args.pr,
            head: &args.head,
        };
        let requirement = forge
            .approval_requirement(target)
            .await
            .unwrap_or_else(|_| Requirement::Kept(Kept::Unreadable("PR".to_owned())));
        Ok(Outcome::ok(vec![requirement.to_string()]))
    })
}
