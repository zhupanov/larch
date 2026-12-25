//! A read during a live lift (#9198, rule 14).
//!
//! While a live process holds a project's lock, GitLab answers the lifted
//! values: a rule needs 0 approvals and `approvals_left` reads 0. So a read
//! of `approval_requirement` for that project puts back the values the
//! lift's state file recorded, and an MR rule recorded there only for a read
//! of the lock holder's MR. A state file left unrestored keeps every read of
//! the project as `left lifted by an earlier run: <state file>`.
//!
//! The live `approvals_left` can't say whether an approval is owed while a
//! setting that applies to the read is lifted. So a read a put-back value
//! applies to counts the approval as owed: the answer is `lift <items>`, as
//! for an unapproved MR with the settings in place, never `none`. It holds
//! only while the window lasts.

use std::path::{Path, PathBuf};

use super::{LiftPlace, LiftState, disk};
use crate::implement_epic::approvals::{GitLabBranch, GitLabChange};

/// Where a forge binding looks for a live lift: the lift's state directory,
/// and whether the process a lock's line names still holds it.
#[derive(Debug, Clone)]
pub struct LiftWatch {
    pub dir: PathBuf,
    pub holds: fn(&str) -> bool,
}

impl LiftWatch {
    /// What a read of the project `<host>_<project id>` must take into
    /// account, as [`live_lift`] finds it.
    #[must_use]
    pub fn read(&self, host: &str, project_id: u64) -> Option<LiveLift> {
        live_lift(&self.dir, host, project_id, &self.holds)
    }
}

/// What a project's state directory says about a live lift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveLift {
    /// A live process lifts the project now: its state file.
    Lifted(LiftState),
    /// A state file not marked restored that no live lift holds.
    Left(PathBuf),
}

/// What a read of the project `<host>_<project id>` must take into account:
/// `None` when no lift is under way and none is left.
///
/// A state directory or a
/// lock that can't be read counts as left: it proves nothing restored.
///
/// A state file counts as the live lift's when the project's lock is held
/// by a live process, names that file, and the file was written by that
/// process. Any other state file not marked restored is left, including one
/// an `approvals restore` is putting back now.
#[must_use]
pub fn live_lift(
    dir: &Path,
    host: &str,
    project_id: u64,
    holds: &dyn Fn(&str) -> bool,
) -> Option<LiveLift> {
    let place = LiftPlace {
        host: host.to_owned(),
        project_id,
    };
    let lock = place.lock(dir);
    let Ok(holder) = disk::live_holder(&lock, holds) else {
        return Some(LiveLift::Left(lock));
    };
    let Ok(outstanding) = disk::unrestored(dir, Some((host, project_id))) else {
        return Some(LiveLift::Left(dir.to_owned()));
    };
    let mut lifted = None;
    for path in outstanding {
        let state = disk::read_state(&path).ok();
        match (&holder, state) {
            (Some((pid, file)), Some(state)) if *file == path && state.pid == *pid => {
                lifted = Some(state);
            }
            _ => return Some(LiveLift::Left(path)),
        }
    }
    lifted.map(LiveLift::Lifted)
}

/// The recorded settings still outstanding whose live value is the lifted
/// one: `(name, original)`.
fn put_back<'s>(state: &'s LiftState, name: &str, live: &str) -> Option<&'s str> {
    state
        .outstanding_settings()
        .find(|setting| setting.name == name && setting.lifted == live)
        .map(|setting| setting.original.as_str())
}

/// Put the live lift `state`'s recorded values back into a branch's read.
///
/// Returns whether a put-back value applies to the branch. A recorded value
/// that doesn't parse makes its fact unread.
pub fn unlift_branch(branch: &mut GitLabBranch, state: &LiftState) -> bool {
    let mut applies = false;
    let protected = branch.protected.unwrap_or(true);
    let name = branch.branch.clone();
    if let Some(rules) = &mut branch.rules {
        let mut bad = false;
        for rule in rules.iter_mut() {
            let live = rule.required.to_string();
            if let Some(original) = put_back(state, &format!("rule {}", rule.name), &live) {
                match original.parse() {
                    Ok(required) => rule.required = required,
                    Err(_) => bad = true,
                }
                applies |= rule.applies(&name, protected);
            }
        }
        if bad {
            branch.rules = None;
        }
    }
    if let Some(protections) = &mut branch.protections {
        for protection in protections.iter_mut() {
            let live = protection.code_owners.to_string();
            let setting = format!("code owners on {}", protection.name);
            if let Some(original) = put_back(state, &setting, &live) {
                protection.code_owners = original == "true";
                applies = true;
            }
        }
    }
    if let Some(required) = branch.approvals_before_merge
        && let Some(original) = put_back(state, "approvals before merge", &required.to_string())
    {
        branch.approvals_before_merge = original.parse().ok();
        applies = true;
    }
    applies
}

/// Put the live lift `state`'s recorded MR rules back into the read of MR
/// `iid`, only when it is the lock holder's MR.
///
/// When a put-back value applies to the MR, here or on its branch
/// (`branch_applies`), the approval counts as owed.
pub fn unlift_change(change: &mut GitLabChange, state: &LiftState, iid: u64, branch_applies: bool) {
    let mut applies = branch_applies;
    if iid == state.pr
        && let Some(rules) = &mut change.mr_rules
    {
        let mut bad = false;
        for rule in rules.iter_mut() {
            let live = rule.required.to_string();
            if let Some(original) = put_back(state, &format!("MR rule {}", rule.name), &live) {
                match original.parse() {
                    Ok(required) => rule.required = required,
                    Err(_) => bad = true,
                }
                // A rule is recorded only when the MR had not satisfied it.
                rule.approved = false;
                applies = true;
            }
        }
        if bad {
            change.mr_rules = None;
        }
    }
    if applies {
        change.approval_owed = Some(true);
    }
}

#[cfg(test)]
mod tests;
