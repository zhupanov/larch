//! GitLab's lift state files on disk (#9198), and who holds a project's
//! approvals lock. The lock itself and the per-PR count are
//! [`super::ApprovalsLock`] and [`super::lifts_used`], shared with GitHub.

use std::fs;
use std::path::{Path, PathBuf};

use super::{LiftState, is_project_state, lock_holder, replace};

/// The pid and state file of the lock at `path`'s live holder, if any. The
/// lock's line is [`super::lock_line`] with the state file as its detail.
#[must_use]
pub fn live_holder(path: &Path, alive: &dyn Fn(u32) -> bool) -> Option<(u32, PathBuf)> {
    let line = fs::read_to_string(path).ok()?;
    let (pid, state) = lock_holder(&line)?;
    alive(pid).then(|| (pid, PathBuf::from(state)))
}

/// Write a state file whole.
///
/// # Errors
/// When it does not serialize or cannot be written.
pub fn write_state(path: &Path, state: &LiftState) -> Result<(), String> {
    replace(path, &state.to_json()?)
}

/// Read a state file.
///
/// # Errors
/// When it cannot be read or is not a lift state.
pub fn read_state(path: &Path) -> Result<LiftState, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    LiftState::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
}

/// The state files in `dir` not marked restored, oldest first, of one
/// project when `project` names its host and id. A file that does not parse
/// counts as unrestored, so a damaged one is never passed over.
#[must_use]
pub fn unrestored(dir: &Path, project: Option<(&str, u64)>) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            match project {
                Some((host, id)) => is_project_state(name, host, id),
                None => is_state_name(name),
            }
        })
        .filter(|path| read_state(path).map_or(true, |state| !state.restored))
        .collect();
    found.sort();
    found
}

fn is_state_name(name: &str) -> bool {
    name.strip_suffix(".json").is_some_and(|stem| {
        let mut parts = stem.rsplitn(3, '.');
        let pid = parts.next().unwrap_or_default();
        let utc = parts.next().unwrap_or_default();
        let project = parts.next().unwrap_or_default();
        pid.parse::<u32>().is_ok()
            && !utc.is_empty()
            && project
                .rsplit_once('_')
                .is_some_and(|(host, id)| !host.is_empty() && id.parse::<u64>().is_ok())
    })
}

#[cfg(test)]
mod tests {
    use super::super::{ApprovalsLock, LiftPlace, lock_line, state_path};
    use super::*;

    #[test]
    fn the_live_holder_is_read_from_the_shared_lock_line() {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable lift state directory
        let place = LiftPlace {
            host: "h".to_owned(),
            project_id: 1,
        };
        let lock = place.lock(dir.path());
        let state = dir.path().join("h_1.20261217T000000Z.5.json");
        let held = ApprovalsLock::take(&lock, &lock_line(5, &state.display().to_string()), &|_| {
            true
        })
        .expect("take")
        .expect("held");
        assert_eq!(live_holder(&lock, &|_| true), Some((5, state)));
        assert_eq!(live_holder(&lock, &|_| false), None);
        drop(held);
        assert_eq!(live_holder(&lock, &|_| true), None);
    }

    #[test]
    fn unrestored_lists_a_project_s_files_not_marked_restored() {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable lift state directory
        let mut state = LiftState::new("h".into(), 4, 12, "a".repeat(40), 77);
        let left = state_path(dir.path(), "h", 4, "20261217T000000Z", 77);
        write_state(&left, &state).expect("write");
        state.restored = true;
        let done = state_path(dir.path(), "h", 4, "20261216T000000Z", 77);
        write_state(&done, &state).expect("write");
        let other = state_path(dir.path(), "h", 5, "20261217T000000Z", 77);
        write_state(
            &other,
            &LiftState::new("h".into(), 5, 1, "b".repeat(40), 77),
        )
        .expect("write");
        assert_eq!(unrestored(dir.path(), Some(("h", 4))), vec![left.clone()]);
        assert_eq!(unrestored(dir.path(), None), vec![left, other]);
    }
}
