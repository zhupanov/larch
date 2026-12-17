//! `approvals read` (#9197): what one PR at a head owes before it may merge,
//! as the run's forge reads it from the PR's own base branch.

use super::{ApprovalsReadArgs, LiftSectionArgs, Outcome, Run, Verb, binding::with_forge};
use larch_core::implement_epic::{
    ci::full_sha,
    forge::{ApprovalTarget, ForgeKind, Kept, MergeMethod, Requirement, RunForge},
    landing::admin_merge_method,
    lift::text_for,
    table::{Step, project_of},
};

/// Print `none`, `lift <what>` or `kept <why>` for one PR at its head;
/// writes nothing. A PR that can't be read at all is `kept unreadable: PR`,
/// and a project whose merge methods can't be read `kept unreadable: merge
/// methods`.
///
/// # Errors
/// A malformed `--pr` or `--head`, or a run that can't be opened.
pub fn approvals_read(args: &ApprovalsReadArgs) -> Verb {
    full_sha(&args.head)?;
    let Some(project) = project_of(&args.pr) else {
        return Err(format!("`{}` is no PR reference", args.pr));
    };
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _pace| {
        let requirement = match admin_merge_methods(forge, &run, project, &args.pr).await {
            Some(methods) => {
                let target = ApprovalTarget::Change {
                    change: &args.pr,
                    head: &args.head,
                    methods: &methods,
                };
                forge
                    .approval_requirement(target)
                    .await
                    .unwrap_or_else(|_| Requirement::Kept(Kept::Unreadable("PR".to_owned())))
            }
            None => Requirement::Kept(Kept::Unreadable("merge methods".to_owned())),
        };
        Ok(Outcome::ok(vec![requirement.to_string()]))
    })
}

/// The merge methods a lift's admin merge could use for `pr`, from the
/// run's order and the project's allowed methods. A PR of no step is given
/// the method for a step that keeps its commits and for one that does not,
/// so neither is missed. GitLab reads none of them.
async fn admin_merge_methods(
    forge: &dyn RunForge,
    run: &Run,
    project: &str,
    pr: &str,
) -> Option<Vec<MergeMethod>> {
    let kind = forge.kind();
    if kind == ForgeKind::GitLab {
        return Some(Vec::new());
    }
    let allowed = forge.settings(project).await.ok()?.methods;
    let order = Run::settings().ok()?.merge_method;
    let table = run.table().ok()?;
    let keeps = table
        .steps
        .iter()
        .find(|step| step.mr.iter().any(|mr| mr == pr))
        .map(Step::keeps_commits);
    Some(methods_for(kind, &order, &allowed, keeps))
}

/// The admin merge methods for a step that keeps its commits (`keeps`), or
/// for both kinds of step when `keeps` is `None`.
fn methods_for(
    kind: ForgeKind,
    order: &[MergeMethod],
    allowed: &[MergeMethod],
    keeps: Option<bool>,
) -> Vec<MergeMethod> {
    let mut methods = Vec::new();
    for keep_commits in [false, true] {
        if keeps.is_none_or(|keeps| keeps == keep_commits)
            && let Some(method) = admin_merge_method(kind, order, allowed, keep_commits)
            && !methods.contains(&method)
        {
            methods.push(method);
        }
    }
    methods
}

/// `lift-section` (#9201): what an issue filed in `project` carries about
/// its project's approval requirement on the default branch, with no PR:
/// nothing for `none`, the one-line note for `kept`, the section for `lift`.
///
/// # Errors
/// A read that fails, with the reason; nothing is printed.
pub fn lift_section(args: &LiftSectionArgs) -> Verb {
    with_forge(
        &super::binding::checkout_reference(),
        async |forge, _pace| {
            let text = lift_text(forge, &args.project).await?;
            Ok(Outcome::ok(text.lines().map(str::to_owned).collect()))
        },
    )
}

/// The text `lift-section` prints for `project`, one string ending in a
/// newline, or empty for `none`.
///
/// # Errors
/// Names the read that failed.
pub async fn lift_text(forge: &dyn RunForge, project: &str) -> Result<String, String> {
    let kind = forge.kind();
    let settings = forge
        .settings(project)
        .await
        .map_err(|_| format!("can't read {project}'s settings"))?;
    let methods = if kind == ForgeKind::GitLab {
        Vec::new()
    } else {
        let order = Run::settings()
            .map_err(|why| format!("can't read the run's settings: {why}"))?
            .merge_method;
        methods_for(kind, &order, &settings.methods, None)
    };
    let target = ApprovalTarget::Branch {
        project,
        branch: &settings.default_branch,
        methods: &methods,
    };
    let requirement = forge
        .approval_requirement(target)
        .await
        .map_err(|_| format!("can't read {project}'s approval requirement"))?;
    Ok(text_for(kind, &settings.default_branch, &requirement))
}
