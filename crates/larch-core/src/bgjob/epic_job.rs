//! Which jobs are an epic's landings and reviewer calls, and the time their
//! stops give them (#9775).

use super::RegistryEntry;
use std::{env, path::Path, time::Duration};

/// The seconds an epic job has between its TERM and the KILL of what is left.
const EPIC_STOP_GRACE_S: f64 = 60.0;
/// A test's shorter grace.
pub const ENV_TEST_STOP_GRACE_S: &str = "LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S";

/// The grace of an epic job's stop, `raw` a test's override or empty.
///
/// # Errors
///
/// Refuses a malformed override.
pub fn epic_stop_grace(raw: &str) -> Result<Duration, String> {
    crate::parse_timing_override(
        raw,
        ENV_TEST_STOP_GRACE_S,
        EPIC_STOP_GRACE_S,
        "implement-epic stop grace",
    )
    .map(Duration::from_secs_f64)
    .map_err(|error| error.to_string())
}

/// [`epic_stop_grace`] with the override of this process's environment.
///
/// # Errors
///
/// Refuses a malformed override.
pub fn epic_stop_grace_from_env() -> Result<Duration, String> {
    epic_stop_grace(&env::var(ENV_TEST_STOP_GRACE_S).unwrap_or_default())
}

/// Whether `command` runs larch's own entry point on an epic landing or a
/// reviewer call. The same words as another program's data do not count.
#[must_use]
pub fn is_epic_command(command: &[String]) -> bool {
    let [program, domain, verb, ..] = command else {
        return false;
    };
    is_larch(program) && domain == "implement-epic" && is_epic_verb(verb)
}

fn is_larch(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .is_some_and(|name| name == "larch.sh" || name == "larch")
}

fn is_epic_verb(verb: &str) -> bool {
    matches!(verb, "land" | "review-cli")
}

/// The grace a stop gives the whole job of `entry`: the recorded one, or for
/// an epic job of a larch that recorded none the usual one. `None` for every
/// other job.
///
/// # Errors
///
/// Refuses a malformed test override.
pub fn entry_stop_grace(entry: &RegistryEntry) -> Result<Option<Duration>, String> {
    if let Some(grace) = entry.teardown_grace_ms {
        return Ok(Some(Duration::from_millis(grace)));
    }
    if is_epic_worker(&entry.child.command_signature) {
        return epic_stop_grace_from_env().map(Some);
    }
    Ok(None)
}

/// Whether a worker's recorded command line, `<larch> bgjob start <command>`,
/// runs an epic job. Its words are parted by spaces alone, so a program with a
/// space in its path counts only when it is a file.
fn is_epic_worker(signature: &str) -> bool {
    let Some((_, command)) = signature.split_once(" bgjob start ") else {
        return false;
    };
    let Some((program, arguments)) = command.split_once(" implement-epic ") else {
        return false;
    };
    is_larch(program)
        && arguments.split(' ').next().is_some_and(is_epic_verb)
        && (!program.contains(' ') || Path::new(program).is_file())
}

#[cfg(test)]
mod tests {
    use super::{is_epic_command, is_epic_worker};

    #[test]
    fn only_larch_on_a_landing_or_a_reviewer_call_is_an_epic_job() {
        for (command, epic) in [
            ("/p/scripts/larch.sh implement-epic land --run r", true),
            ("/p/bin/larch implement-epic review-cli --run r", true),
            ("/p/scripts/larch.sh implement-epic record --run r", false),
            ("/p/scripts/larch.sh bgjob wait implement-epic land", false),
            ("/bin/sh -c true implement-epic land", false),
            ("/bin/sh -c /p/larch.sh implement-epic land", false),
            ("/bin/echo implement-epic land", false),
            ("larch.sh", false),
        ] {
            let words: Vec<String> = command.split(' ').map(str::to_owned).collect();
            assert_eq!(is_epic_command(&words), epic, "{command}");
            let worker = format!("/p/bin/larch bgjob start {command}");
            assert_eq!(is_epic_worker(&worker), epic, "{worker}");
        }
        assert!(!is_epic_worker("/p/larch.sh implement-epic land"));
    }

    #[test]
    fn an_older_worker_under_a_path_with_a_space_is_known_by_its_file() {
        let root = tempfile::tempdir().expect("root");
        let program = root.path().join("a b/larch.sh");
        let worker = format!(
            "larch bgjob start {} implement-epic land --run r",
            program.display()
        );
        assert!(!is_epic_worker(&worker));
        std::fs::create_dir(root.path().join("a b")).expect("directory");
        std::fs::write(&program, "").expect("program");
        assert!(is_epic_worker(&worker));
    }
}
