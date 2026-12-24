//! What the stops of one job learned, kept beside its registry row (#9775).
//!
//! The first TERM can end the very processes that tie a job's other groups to
//! it. A stop therefore stores each member's identity before the signal, and a
//! later stop goes on from there when the first was cut short. It stores that a
//! group is about to be asked, and once the TERM is sent, when that was: only
//! the second is a TERM to a later stop.
//!
//! The file is only appended to, one JSON line a record, so the job's daemon
//! and a sweep can store into it at once. Each line names the daemon of its
//! job, and a line of an earlier job with the same row path is ignored.

use super::{ProcessBirthIdentity, RecordedProcessIdentity};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    path::PathBuf,
};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;

/// One thing a stop learned or did.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "kebab-case")]
pub(super) enum StopRecord {
    /// A member of a group of the job, or with no identity a group whose
    /// members could not be bound to it.
    Member {
        pgid: i32,
        sid: i32,
        identity: Option<RecordedProcessIdentity>,
    },
    /// A group is about to have its TERM. Alone it does not show that the
    /// group had it.
    Asking { pgid: i32 },
    /// A group had its TERM, by the wall clock in milliseconds.
    Term { pgid: i32, at_ms: u64 },
}

#[derive(Serialize, Deserialize)]
struct Line {
    /// The PID, start time and birth identity of the job's daemon.
    daemon: String,
    #[serde(flatten)]
    record: StopRecord,
}

/// The stored evidence of one job's stops.
pub(super) struct StopEvidence {
    path: PathBuf,
    daemon: String,
}

impl StopEvidence {
    pub(super) fn new(path: PathBuf, daemon: &RecordedProcessIdentity) -> Self {
        let birth = daemon
            .birth_identity
            .as_ref()
            .map_or_else(String::new, ProcessBirthIdentity::wire_value);
        Self {
            path,
            daemon: format!("{} {} {birth}", daemon.pid, daemon.start_time),
        }
    }

    /// The records of this job. A line cut short by its writer's end is
    /// skipped: that writer had not signaled on it.
    ///
    /// # Errors
    ///
    /// A file that is there and cannot be read safely.
    pub(super) fn load(&self) -> Result<Vec<StopRecord>, String> {
        match fs::symlink_metadata(&self.path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
            Ok(metadata) if !metadata.is_file() => {
                return Err("stop evidence is not a regular file".to_owned());
            }
            Ok(_) => {}
        }
        let bytes = match fs::read(&self.path) {
            // The job's end removes the file with the row.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            read => read.map_err(|error| error.to_string())?,
        };
        Ok(bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<Line>(line).ok())
            .filter(|line| line.daemon == self.daemon)
            .map(|line| line.record)
            .collect())
    }

    /// Append `record` durably. Whether it is stored.
    pub(super) fn store(&self, record: &StopRecord) -> bool {
        let Ok(json) = serde_json::to_string(&Line {
            daemon: self.daemon.clone(),
            record: record.clone(),
        }) else {
            return false;
        };
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
        // The line break before the record parts it from one cut short.
        options
            .open(&self.path)
            .and_then(|mut file| {
                file.write_all(format!("\n{json}\n").as_bytes())?;
                file.sync_data()
            })
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{StopEvidence, StopRecord};
    use crate::{ProcessBirthIdentity, RecordedProcessIdentity};
    use std::fs;

    fn identity(birth: u64) -> RecordedProcessIdentity {
        RecordedProcessIdentity {
            pid: 7,
            pgid: 7,
            start_time: "Fri Jul 3 17:01:02 2026".to_owned(),
            birth_identity: Some(ProcessBirthIdentity::Darwin {
                seconds: birth,
                microseconds: 1,
            }),
            command_signature: "a \"command\"".to_owned(),
            expected_signature: String::new(),
        }
    }

    #[test]
    fn records_are_the_jobs_own_and_survive_a_line_cut_short() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("stop.jsonl");
        let evidence = StopEvidence::new(path.clone(), &identity(1));
        assert_eq!(evidence.load(), Ok(Vec::new()));
        let member = StopRecord::Member {
            pgid: 7,
            sid: 5,
            identity: Some(identity(3)),
        };
        let term = StopRecord::Term { pgid: 7, at_ms: 9 };
        assert!(evidence.store(&member));
        let mut text = fs::read_to_string(&path).expect("evidence");
        text.push_str(&text.clone()[..20]);
        fs::write(&path, text).expect("a line cut short");
        let asking = StopRecord::Asking { pgid: 7 };
        assert!(evidence.store(&asking) && evidence.store(&term));
        assert_eq!(evidence.load(), Ok(vec![member, asking, term]));
        // A later job with the same row path.
        assert_eq!(StopEvidence::new(path, &identity(2)).load(), Ok(Vec::new()));
    }

    #[cfg(unix)]
    #[test]
    fn evidence_behind_a_symlink_is_neither_read_nor_written() {
        let root = tempfile::tempdir().expect("root");
        let target = root.path().join("target");
        fs::write(&target, "").expect("target");
        let path = root.path().join("stop.jsonl");
        std::os::unix::fs::symlink(&target, &path).expect("symlink");
        let evidence = StopEvidence::new(path, &identity(1));
        assert!(evidence.load().is_err());
        assert!(!evidence.store(&StopRecord::Term { pgid: 7, at_ms: 9 }));
        assert_eq!(fs::read_to_string(target).expect("target"), "");
    }
}
