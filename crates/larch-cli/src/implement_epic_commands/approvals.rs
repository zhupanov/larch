//! `approvals read` (#9197): what one PR at a head owes before it may merge,
//! as the run's forge reads it from the PR's own base branch. `approvals
//! restore` (#9198): put back what a killed or failed GitLab lift left.

use super::{
    ApprovalsReadArgs, ApprovalsRestoreArgs, LiftSectionArgs, Outcome, Run, Verb,
    binding::with_forge,
};
use crate::gitlab_service::{current_gitlab_origin, with_gitlab_client};
use larch_adapters::gitlab::{GitLabRunForge, LiftWallClock};
use larch_core::gitlab::GitLabLifecycleConfig;
use larch_core::implement_epic::lift::{
    ReportLine, RestoreWord, alive,
    binding::{LiftRun, Restored, restore_state},
    disk, lift_settings, restore_exit,
};
use larch_core::implement_epic::{
    ci::full_sha,
    forge::{ApprovalTarget, ForgeKind, Kept, MergeMethod, Requirement, RunForge},
    landing::admin_merge_method,
    lift::text_for,
    table::{Step, one_line, project_of},
};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Arc;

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
/// Names the read that failed, or a GitLab lift of `project` left
/// unrestored.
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
    // A GitLab lift left unrestored is a passing machine state, not the
    // project's policy, and its state file is a local path: it fails the
    // read rather than becoming a `kept` note in an issue body.
    if matches!(requirement, Requirement::Kept(Kept::LeftLifted(_))) {
        return Err(format!(
            "a GitLab approval lift of {project} was left unrestored: run `larch implement-epic approvals restore` first"
        ));
    }
    Ok(text_for(kind, &settings.default_branch, &requirement))
}

/// A restore line's detail: the settings left, or what was left lifted.
fn restore_detail(word: RestoreWord, lines: &[ReportLine]) -> String {
    let named: Vec<String> = lines
        .iter()
        .filter_map(|line| match (word, line) {
            (RestoreWord::ChangedLeft, ReportLine::ChangedLeft(setting))
            | (RestoreWord::Left, ReportLine::LeftLifted { setting, .. }) => Some(setting.clone()),
            (RestoreWord::Left, ReportLine::AutoMergeUnresolved { iid, .. }) => {
                Some(format!("!{iid}"))
            }
            (RestoreWord::Left, ReportLine::LiftedNone(why)) => Some(why.clone()),
            _ => None,
        })
        .collect();
    if named.is_empty() {
        String::new()
    } else {
        format!(" {}", named.join(", "))
    }
}

/// Restore one state file lifted on `host`: a file that can't be read, was
/// lifted on another host, or that the restore refuses is `left` with why.
async fn restore_one(run: &LiftRun<'_>, host: &str, file: &Path) -> Restored {
    let left = |why: String| Restored {
        word: RestoreWord::Left,
        lines: vec![ReportLine::LiftedNone(why)],
    };
    match disk::read_state(file) {
        Err(why) => left(why),
        Ok(state) if state.host != host => left(format!(
            "lifted on {}, not on this clone's {host}",
            state.host
        )),
        Ok(_) => restore_state(run, file).await.unwrap_or_else(left),
    }
}

/// The state files a restore with no `--state` reads: every one in the
/// state directory not marked restored. A directory that is not there has
/// none.
///
/// # Errors
/// A state directory that is there but can't be read.
fn leftovers(dir: &Path) -> Result<Vec<PathBuf>, String> {
    match std::fs::read_dir(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {error}", dir.display()))
        }
        _ => Ok(disk::unrestored(dir, None)),
    }
}

/// Restore `files` lifted on `host`: one line a file, then the `merged,
/// left`, `auto-merge not set again` and `merged in the window` lines; exit
/// 3 when any file is `left`.
async fn restore_files(run: &LiftRun<'_>, host: &str, files: &[PathBuf]) -> Outcome {
    let mut lines = Vec::new();
    let mut after = Vec::new();
    let mut words = Vec::new();
    for file in files {
        let restored = restore_one(run, host, file).await;
        lines.push(format!(
            "{} {}{}",
            restored.word,
            file.display(),
            restore_detail(restored.word, &restored.lines)
        ));
        after.extend(
            restored
                .lines
                .iter()
                .filter(|line| {
                    matches!(
                        line,
                        ReportLine::MergedLeft(_)
                            | ReportLine::AutoMergeNotSetAgain { .. }
                            | ReportLine::MergedInWindow(_)
                    )
                })
                .map(ToString::to_string),
        );
        words.push(restored.word);
    }
    lines.extend(after);
    let code = u8::try_from(restore_exit(&words)).unwrap_or(1);
    Outcome::with_code(lines, code)
}

#[cfg(test)]
thread_local! {
    static TEST_LIFT: std::cell::RefCell<Option<(Arc<larch_test_support::FakeRunForge>, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// Restore through `forge`, a fake GitLab, as a lift on `host`, with the
/// fake's lift environment.
#[cfg(test)]
pub fn set_test_lift(forge: Option<(Arc<larch_test_support::FakeRunForge>, String)>) {
    TEST_LIFT.with(|slot| *slot.borrow_mut() = forge);
}

/// Restore the state files given, or every leftover in the state directory.
///
/// # Errors
/// A malformed setting, a state directory that can't be read, or a GitLab
/// origin that is missing.
pub fn approvals_restore(args: &ApprovalsRestoreArgs) -> Verb {
    let settings = lift_settings(super::bindings::env)?;
    let files = if args.state.is_empty() {
        leftovers(&settings.state_dir)?
    } else {
        args.state.clone()
    };
    if files.is_empty() {
        return Ok(Outcome::ok(Vec::new()));
    }
    #[cfg(test)]
    if let Some((forge, host)) = TEST_LIFT.with(|slot| slot.borrow().clone()) {
        use larch_test_support::FakeLiftClock;
        use std::sync::atomic::Ordering;
        let env = forge.state().lift_env.clone();
        let clock = FakeLiftClock(Arc::clone(&env.clock));
        let signalled = || env.signalled.load(Ordering::SeqCst);
        let run = LiftRun {
            forge: &*forge,
            lift: &*forge,
            settings: &settings,
            pid: env.pid,
            alive: &env.alive,
            clock: &clock,
            signalled: &signalled,
        };
        let runtime =
            larch_adapters::runtime::LarchRuntime::new().map_err(|error| error.to_string())?;
        return Ok(runtime.block_on(restore_files(&run, &host, &files)));
    }
    let origin =
        current_gitlab_origin().ok_or_else(|| "a restore needs a GitLab origin".to_owned())?;
    let config = GitLabLifecycleConfig::from_lookup(|name| std::env::var(name).ok())
        .map_err(|error| error.to_string())?;
    // The host as the lift records it (the origin URL's host): no port.
    let host = origin.host.name().to_owned();
    with_gitlab_client(&origin, async |client, cancellation| {
        let forge = GitLabRunForge::new(client, config, cancellation);
        let signalled = || false;
        let run = LiftRun {
            forge: &forge,
            lift: &forge,
            settings: &settings,
            pid: std::process::id(),
            alive: &alive,
            clock: &LiftWallClock,
            signalled: &signalled,
        };
        Ok(restore_files(&run, &host, &files).await)
    })
    .map_err(crate::github_service::ServiceFailure::into_detail)
}

/// Protocol 2's restore at every session's start and checkpoint (#9200):
/// `approvals restore` of every leftover state file, each of its lines as
/// `approvals`, a tab, and the line. A restore that can't run at all, its
/// directory unreadable or the command failing with an exit other than 0 or
/// 3, is `approvals\tfailed <why>` with the last line of its error. No
/// leftover prints nothing.
#[must_use]
pub fn restore_lines() -> Vec<String> {
    let failed = |why: &str| {
        let last = why
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("no reason given");
        vec![format!("approvals\tfailed {}", one_line(last))]
    };
    match approvals_restore(&ApprovalsRestoreArgs { state: Vec::new() }) {
        Ok(outcome) if matches!(outcome.code, 0 | 3) => outcome
            .lines
            .iter()
            .map(|line| format!("approvals\t{line}"))
            .collect(),
        Ok(outcome) => failed(
            &outcome
                .lines
                .last()
                .cloned()
                .unwrap_or_else(|| format!("exit {}", outcome.code)),
        ),
        Err(why) => failed(&why),
    }
}
