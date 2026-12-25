//! GitLab's lift state files on disk (#9198), and who holds a project's
//! approvals lock. The lock itself and the per-PR count are
//! [`super::ApprovalsLock`] and [`super::lifts_used`], shared with GitHub.

use std::fs;
use std::path::{Path, PathBuf};

use super::{LiftState, is_project_state, lock_holder, replace};
use crate::implement_epic::holder;

/// The pid and state file of the lock at `path`'s live holder, if any.
///
/// The lock's line is [`super::lock_line`] with the state file as its detail. A
/// line cut short is judged by its pid, as [`super::ApprovalsLock::take`]
/// does; its state file is then empty.
///
/// # Errors
/// A lock that is there but can't be read, a link to nothing included.
pub fn live_holder(
    path: &Path,
    holds: &dyn Fn(&str) -> bool,
) -> Result<Option<(u32, PathBuf)>, String> {
    let missing = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    let unread = |error: std::io::Error| format!("{}: {error}", path.display());
    // Asked of the name itself: a link to nothing is there, and unreadable.
    let symlink = match fs::symlink_metadata(path) {
        Err(error) if missing(&error) => return Ok(None),
        answer => answer.map_err(unread)?.is_symlink(),
    };
    let line = match fs::read_to_string(path) {
        // Released since.
        Err(error) if missing(&error) && !symlink => return Ok(None),
        answer => answer.map_err(unread)?,
    };
    let state = lock_holder(&line).map_or("", |(_, state)| state);
    Ok(holder::pid(&line)
        .filter(|_| holds(&line))
        .map(|pid| (pid, PathBuf::from(state))))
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
/// project when `project` names its host and id.
///
/// A file that does not parse
/// counts as unrestored, so a damaged one is never passed over. A directory
/// that is not there has none.
///
/// # Errors
/// A directory or an entry that is there but can't be read: whether a lift is
/// outstanding is then unknown.
pub fn unrestored(dir: &Path, project: Option<(&str, u64)>) -> Result<Vec<PathBuf>, String> {
    let unread = |error: std::io::Error| format!("{}: {error}", dir.display());
    // Asked of the name itself: a link to nothing is there, and unreadable.
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        answer => answer.map_err(unread)?,
    };
    let paths = fs::read_dir(dir)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(unread)?;
    let mut found: Vec<PathBuf> = paths
        .into_iter()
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
    Ok(found)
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
        let held = ApprovalsLock::take(
            &lock,
            &lock_line(5, &state.display().to_string(), None),
            &|_| true,
        )
        .expect("take")
        .expect("held");
        assert_eq!(live_holder(&lock, &|_| true), Ok(Some((5, state))));
        assert_eq!(live_holder(&lock, &|_| false), Ok(None));
        drop(held);
        assert_eq!(live_holder(&lock, &|_| true), Ok(None));
    }

    #[test]
    fn a_damaged_lock_is_held_abandoned_or_unreadable() {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable lift state directory
        let lock = dir.path().join("h_1.lock");
        // Cut short: its pid still says who holds it.
        fs::write(&lock, "5").expect("write");
        assert_eq!(live_holder(&lock, &|_| true), Ok(Some((5, PathBuf::new()))));
        assert_eq!(live_holder(&lock, &|_| false), Ok(None));
        // No pid: abandoned, and taken over.
        for line in ["", "x /s/a\n"] {
            fs::write(&lock, line).expect("write");
            assert_eq!(live_holder(&lock, &|_| true), Ok(None), "{line:?}");
            let taken = ApprovalsLock::take(&lock, &lock_line(6, "/s/b", None), &|_| true);
            assert!(taken.expect("take").is_some(), "{line:?}");
        }
        std::os::unix::fs::symlink(dir.path().join("absent"), &lock).expect("link");
        live_holder(&lock, &|_| true).expect_err("a link to nothing");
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
        assert_eq!(
            unrestored(dir.path(), Some(("h", 4))),
            Ok(vec![left.clone()])
        );
        assert_eq!(unrestored(dir.path(), None), Ok(vec![left, other]));
        // Never made is clean; a link to nothing, or a file in its place, is not.
        let absent = dir.path().join("absent");
        assert_eq!(unrestored(&absent, None), Ok(Vec::new()));
        std::os::unix::fs::symlink(&absent, dir.path().join("link")).expect("link");
        unrestored(&dir.path().join("link"), None).expect_err("a link to nothing");
        unrestored(&done, None).expect_err("a file");
    }
}
