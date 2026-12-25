//! What a lift of an owed approval asks of this machine on either forge: the
//! stop signals it watches, and whether a line's process still holds an
//! approvals lock.

use crate::SystemProcessIdentityHost;
use crate::process_identity::probe_system_process_birth_identity;
use larch_core::ProcessBirthIdentityProbeOutput;
use larch_core::implement_epic::{holder, lift::alive};
use std::sync::atomic::{AtomicBool, Ordering};

/// HUP, INT and TERM, caught from a lift's start, so the lift stops and
/// restores when one arrives. Tokio keeps a handler for the rest of the
/// process once one is installed, as `loop-start`'s does.
pub struct Stops {
    #[cfg(unix)]
    signals: std::sync::Mutex<Vec<tokio::signal::unix::Signal>>,
    seen: AtomicBool,
}

impl Stops {
    /// Catch the three signals, inside the runtime; `None` when one can't be
    /// caught.
    pub fn catch() -> Option<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let signals = [
                SignalKind::hangup(),
                SignalKind::interrupt(),
                SignalKind::terminate(),
            ]
            .into_iter()
            .map(signal)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
            Some(Self {
                signals: std::sync::Mutex::new(signals),
                seen: AtomicBool::new(false),
            })
        }
        #[cfg(not(unix))]
        {
            Some(Self {
                seen: AtomicBool::new(false),
            })
        }
    }

    /// Whether one of them has arrived since the lift started.
    pub fn seen(&self) -> bool {
        #[cfg(unix)]
        if !self.seen.load(Ordering::SeqCst) {
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            let arrived = self.signals.lock().is_ok_and(|mut signals| {
                signals
                    .iter_mut()
                    .any(|signal| signal.poll_recv(&mut context).is_ready())
            });
            if arrived {
                self.seen.store(true, Ordering::SeqCst);
            }
        }
        self.seen.load(Ordering::SeqCst)
    }
}

/// When the process `pid` started, as the system's own record of its birth:
/// the same whatever the time zone, and never another process's. `None` when
/// it can't be read.
#[must_use]
pub fn process_start(pid: u32) -> Option<String> {
    let pid = i32::try_from(pid).ok()?;
    match probe_system_process_birth_identity(pid) {
        ProcessBirthIdentityProbeOutput::Identity(identity) => Some(identity.wire_value()),
        _ => None,
    }
}

/// Whether the process an approvals lock's `line` names may still hold it.
///
/// The start the line records settles it. On a line without one, or when it
/// can't be compared, the process holds the lock while it lives and isn't
/// shown to be another program than larch.
#[must_use]
pub fn lift_holder(line: &str) -> bool {
    holder::held(line, &process_start, &larch_lives)
}

/// Whether `pid` lives and may be larch: a process whose program can't be
/// read may be.
fn larch_lives(pid: u32) -> bool {
    alive(pid)
        && i32::try_from(pid).is_ok_and(|pid| {
            // The host's probe runs on a runtime of its own, which a caller
            // inside one can't start.
            std::thread::scope(|scope| {
                scope
                    .spawn(|| SystemProcessIdentityHost::new().program(pid))
                    .join()
                    .ok()
                    .flatten()
            })
            .is_none_or(|program| may_be_larch(&program))
        })
}

/// Whether the program `ps` names may be larch. `ps` gives its path on macOS,
/// which may hold spaces, and its name alone on Linux.
fn may_be_larch(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    name.is_empty() || name.starts_with("larch")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reused_pid_holds_no_lock() {
        let own = std::process::id();
        let legacy = |pid: u32| format!("{pid} /s/a\n");
        let started =
            |pid: u32, start: Option<String>| holder::with_start(&legacy(pid), start.as_deref());
        assert!(lift_holder(&legacy(own)), "this test is larch's");
        let ours = process_start(own);
        assert!(ours.is_some() && lift_holder(&started(own, ours)));
        let mut other = std::process::Command::new("/bin/sleep") // lint-subprocess-via-runner: ok a process that is no larch
            .arg("60")
            .spawn()
            .expect("sleep");
        let (living, held) = (alive(other.id()), lift_holder(&legacy(other.id())));
        let start = process_start(other.id());
        // The start settles it, whatever the program; another's is replaced.
        let same = lift_holder(&started(other.id(), start.clone()));
        let parent = std::os::unix::process::parent_id();
        let reused = lift_holder(&started(parent, start));
        other.kill().expect("kill");
        other.wait().expect("wait");
        assert!(living && !held);
        assert!(same && !reused);
        assert!(!lift_holder(&legacy(other.id())), "it has ended");
    }

    #[test]
    fn a_program_is_judged_by_its_whole_path() {
        for (program, larch) in [
            ("/Users/a b/bin/larch", true),
            ("larch", true),
            ("", true),
            ("/opt/larch tools/vim", false),
            ("bash", false),
        ] {
            assert_eq!(may_be_larch(program), larch, "{program}");
        }
    }
}
