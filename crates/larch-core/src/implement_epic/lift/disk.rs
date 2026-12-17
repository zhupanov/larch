//! The approval lift's files on disk (#9198): the project lock with its
//! takeovers, the state file, and the per-PR lift count.
//!
//! A lock's content is written whole to a file of its own and hard-linked
//! into place, so it is never seen half-written. A lock whose process is gone
//! is taken over under `<lock>.take`, held the same way; a dead takeover's
//! lock is taken over under `<lock>.take.take`. Only its holder removes a
//! lock.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{LiftState, is_project_state, parse_count, parse_lock, takeover_path};

/// How deep takeovers of takeovers go: `<lock>.take` and `<lock>.take.take`.
const TAKEOVER_DEPTH: u32 = 2;

fn temporary(path: &Path, pid: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(
        ".new-{pid}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
    ));
    PathBuf::from(name)
}

/// Write `content` to a file of its own, then hard-link it to `path`.
fn link_whole(path: &Path, content: &str, pid: u32) -> Result<std::io::Result<()>, String> {
    let aside = temporary(path, pid);
    fs::write(&aside, content).map_err(|error| format!("{}: {error}", aside.display()))?;
    let linked = fs::hard_link(&aside, path);
    let _ = fs::remove_file(&aside);
    Ok(linked)
}

/// Replace `path` with `content`, whole: written aside, then renamed over it.
///
/// # Errors
/// When the file cannot be written or renamed into place.
pub fn write_whole(path: &Path, content: &str, pid: u32) -> Result<(), String> {
    let aside = temporary(path, pid);
    fs::write(&aside, content).map_err(|error| format!("{}: {error}", aside.display()))?;
    fs::rename(&aside, path).map_err(|error| {
        let _ = fs::remove_file(&aside);
        format!("{}: {error}", path.display())
    })
}

/// Take the lock at `path` with `content`, taking a dead holder's lock over.
///
/// `alive` says whether a pid's process lives. Returns whether this process
/// now holds it. However many processes take over one dead lock at once,
/// exactly one ends up holding it.
///
/// # Errors
/// When a lock file cannot be written.
pub fn take_lock(
    path: &Path,
    content: &str,
    pid: u32,
    alive: &dyn Fn(u32) -> bool,
) -> Result<bool, String> {
    take_at(path, content, pid, alive, 0)
}

fn take_at(
    path: &Path,
    content: &str,
    pid: u32,
    alive: &dyn Fn(u32) -> bool,
    depth: u32,
) -> Result<bool, String> {
    loop {
        match link_whole(path, content, pid)? {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
        let held = match fs::read_to_string(path) {
            Ok(held) => held,
            // Its holder removed it between the link and the read: try again.
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if parse_lock(&held).is_some_and(|(holder, _)| alive(holder)) {
            return Ok(false);
        }
        if depth >= TAKEOVER_DEPTH {
            return Ok(false);
        }
        let take = takeover_path(path);
        if !take_at(&take, content, pid, alive, depth + 1)? {
            return Ok(false);
        }
        let taken = match fs::read_to_string(path) {
            Ok(now) if now == held => write_whole(path, content, pid).map(|()| true),
            Ok(_) => Ok(false),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                link_whole(path, content, pid).map(|linked| linked.is_ok())
            }
            Err(error) => Err(format!("{}: {error}", path.display())),
        };
        release_lock(&take, content);
        return taken;
    }
}

/// Remove the lock at `path` only when it holds `content`: only its holder
/// removes a lock.
pub fn release_lock(path: &Path, content: &str) {
    if fs::read_to_string(path).is_ok_and(|held| held == content) {
        let _ = fs::remove_file(path);
    }
}

/// The pid and state file of the lock at `path`'s live holder, if any.
#[must_use]
pub fn live_holder(path: &Path, alive: &dyn Fn(u32) -> bool) -> Option<(u32, PathBuf)> {
    fs::read_to_string(path)
        .ok()
        .and_then(|held| parse_lock(&held))
        .filter(|(holder, _)| alive(*holder))
}

/// Write a state file whole.
///
/// # Errors
/// When it does not serialize or cannot be written.
pub fn write_state(path: &Path, state: &LiftState) -> Result<(), String> {
    write_whole(path, &state.to_json()?, state.pid)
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

/// The lifts taken so far from the count file at `path`.
///
/// # Errors
/// When the file cannot be read, or holds no number.
pub fn read_count(path: &Path) -> Result<u32, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse_count(Some(&text)),
        Err(error) if error.kind() == ErrorKind::NotFound => parse_count(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Write the count file at `path`.
///
/// # Errors
/// When it cannot be written.
pub fn write_count(path: &Path, taken: u32, pid: u32) -> Result<(), String> {
    write_whole(path, &format!("{taken}\n"), pid)
}

#[cfg(test)]
mod tests {
    use super::super::{lock_content, lock_path};
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn twelve_takers_of_one_dead_lock_leave_exactly_one_holder() {
        for round in 0..20 {
            let dir = tempfile::tempdir().expect("dir");
            let lock = lock_path(dir.path(), "gitlab.example.com", 7);
            fs::write(&lock, lock_content(1, Path::new("/s/dead.json"))).expect("dead lock");
            let barrier = Arc::new(Barrier::new(12));
            #[expect(
                clippy::needless_collect,
                reason = "every thread starts before any is joined"
            )]
            let holders: Vec<_> = (0..12u32)
                .map(|index| {
                    let barrier = Arc::clone(&barrier);
                    let lock = lock.clone();
                    std::thread::spawn(move || {
                        let pid = 1000 + index;
                        let content = lock_content(pid, Path::new("/s/new.json"));
                        barrier.wait();
                        let held = take_lock(&lock, &content, pid, &|holder| holder >= 1000)
                            .expect("take");
                        (held, content)
                    })
                })
                .collect();
            let results: Vec<_> = holders
                .into_iter()
                .map(|holder| holder.join().expect("join"))
                .collect();
            let winners: Vec<_> = results.iter().filter(|(held, _)| *held).collect();
            assert_eq!(winners.len(), 1, "round {round}");
            let winner = &winners[0].1;
            assert_eq!(&fs::read_to_string(&lock).expect("lock"), winner);
            release_lock(&lock, winner);
            let left: Vec<_> = fs::read_dir(dir.path())
                .expect("read")
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .collect();
            assert!(left.is_empty(), "round {round}: {left:?}");
        }
    }

    #[test]
    fn a_live_lock_is_not_taken_and_only_its_holder_removes_it() {
        let dir = tempfile::tempdir().expect("dir");
        let lock = lock_path(dir.path(), "h", 1);
        let mine = lock_content(5, Path::new("/s/a.json"));
        assert!(take_lock(&lock, &mine, 5, &|_| true).expect("take"));
        let theirs = lock_content(6, Path::new("/s/b.json"));
        assert!(!take_lock(&lock, &theirs, 6, &|_| true).expect("busy"));
        release_lock(&lock, &theirs);
        assert!(lock.exists());
        assert_eq!(
            live_holder(&lock, &|_| true),
            Some((5, PathBuf::from("/s/a.json")))
        );
        release_lock(&lock, &mine);
        assert!(!lock.exists());
    }

    #[test]
    fn a_dead_takeover_is_taken_over_under_take_take() {
        let dir = tempfile::tempdir().expect("dir");
        let lock = lock_path(dir.path(), "h", 1);
        fs::write(&lock, lock_content(2, Path::new("/s/a.json"))).expect("dead");
        fs::write(
            takeover_path(&lock),
            lock_content(3, Path::new("/s/b.json")),
        )
        .expect("dead take");
        let mine = lock_content(9, Path::new("/s/c.json"));
        assert!(take_lock(&lock, &mine, 9, &|pid| pid == 9).expect("take"));
        // The dead takeover's file was replaced and removed by its new holder.
        assert!(!takeover_path(&lock).exists());
        assert!(!takeover_path(&takeover_path(&lock)).exists());
    }

    #[test]
    fn unrestored_lists_a_project_s_files_not_marked_restored() {
        let dir = tempfile::tempdir().expect("dir");
        let mut state = LiftState::new("h".into(), 4, 12, "a".repeat(40), 77);
        let left = super::super::state_path(dir.path(), "h", 4, "20261217T000000Z", 77);
        write_state(&left, &state).expect("write");
        state.restored = true;
        let done = super::super::state_path(dir.path(), "h", 4, "20261216T000000Z", 77);
        write_state(&done, &state).expect("write");
        let other = super::super::state_path(dir.path(), "h", 5, "20261217T000000Z", 77);
        write_state(
            &other,
            &LiftState::new("h".into(), 5, 1, "b".repeat(40), 77),
        )
        .expect("write");
        assert_eq!(unrestored(dir.path(), Some(("h", 4))), vec![left.clone()]);
        assert_eq!(unrestored(dir.path(), None), vec![left, other]);
        let count = super::super::count_path(dir.path(), "h", 4, 12);
        assert_eq!(read_count(&count), Ok(0));
        write_count(&count, 2, 77).expect("count");
        assert_eq!(read_count(&count), Ok(2));
    }
}
