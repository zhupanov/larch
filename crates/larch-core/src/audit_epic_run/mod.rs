//! `/audit-epic-run` (#9213): the frame every verb of
//! `larch audit-epic-run` shares.
//!
//! `start` claims one run directory per audit and records there what every
//! later verb needs: the audit's id, the epic and its forge, and where the
//! audit would be filed. A later verb reads those facts from `run.tsv` with
//! [`read_run`] and never resolves them again, so it can't act on another
//! epic than the one its directory holds.
//!
//! * [`decisions`]: what the operator decided on earlier audits.
//! * [`figures`]: the numbers an audit's proposal may quote, from those tables.
//! * [`filing`]: what an audit files, and how a rerun finds a lost write.
//! * [`panel`]: the reviewers' snapshot, stage and answers.
//! * [`proposal`]: the check of a proposal against those numbers.
//! * [`read`]: the tables `read` makes of the epic's records.
//! * [`settings`]: the `LARCH_AUDIT_EPIC_RUN_<NAME>` environment variables.
//! * [`vote`]: the merged list and the thread of each round of the vote.

pub mod decisions;
pub mod figures;
pub mod filing;
pub mod panel;
pub mod proposal;
pub mod read;
pub mod settings;
pub mod vote;

use crate::{
    EPIC_GROUP_URL_FIELD, EPIC_REPO_FIELD, EPICS_TABLE, EpicHomes,
    implement_epic::{
        forge::ForgeKind,
        ledger::{is_session_id, session_id},
        table::one_line,
        utc_seconds,
    },
};
use std::{
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

/// The directory under the scratch directory that holds the run directories.
pub const RUNS_DIR: &str = "audit-epic-run";
/// The file of a run directory that holds the audit's facts.
pub const RUN_FILE: &str = "run.tsv";
/// `run.tsv`'s key for the time of `read`, which alone writes it.
const READ_KEY: &str = "read";
/// How many ids `start` draws before it gives up claiming a directory.
const CLAIM_ATTEMPTS: u32 = 5;

/// The run directory's name for an epic: its reference with every character
/// outside `[A-Za-z0-9._-]` replaced by `_`.
#[must_use]
pub fn epic_slug(epic: &str) -> String {
    epic.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// A run directory this audit alone owns, and the id it was claimed under.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claim {
    pub audit: String,
    pub dir: PathBuf,
}

impl Claim {
    /// Claim `<scratch>/audit-epic-run/<epic slug>-<audit id>` for an audit
    /// that started at `started`, drawing the id's suffix from `suffix`.
    ///
    /// The directory is made with an exclusive create, never found and then
    /// taken: two audits of one second may draw one name, and only one of
    /// them may have it.
    ///
    /// # Errors
    /// Refuses when `<scratch>/audit-epic-run` is a symlink, which could lead
    /// out of `scratch`, when every drawn name is taken, or when a directory
    /// can't be made; nothing is left behind.
    pub fn take(
        scratch: &Path,
        epic: &str,
        started: i64,
        mut suffix: impl FnMut() -> u16,
    ) -> Result<Self, String> {
        let runs = scratch.join(RUNS_DIR);
        if runs.is_symlink() {
            return Err(format!("{} is a symlink", runs.display()));
        }
        let slug = epic_slug(epic);
        for _ in 0..CLAIM_ATTEMPTS {
            let audit = session_id(started, suffix());
            let dir = runs.join(format!("{slug}-{audit}"));
            // Another audit's refused start may remove an empty `runs`
            // between these two calls: that is a lost draw too.
            match fs::create_dir_all(&runs).and_then(|()| fs::create_dir(&dir)) {
                Ok(()) => return Ok(Self { audit, dir }),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound
                    ) => {}
                Err(error) => {
                    remove_empty(&runs);
                    return Err(format!("cannot claim {}: {error}", dir.display()));
                }
            }
        }
        remove_empty(&runs);
        Err(format!(
            "cannot claim a run directory under {}",
            runs.display()
        ))
    }

    /// Remove the claimed directory, after a later check of `start` failed.
    pub fn release(self) {
        let _ = fs::remove_dir_all(&self.dir);
        if let Some(runs) = self.dir.parent() {
            remove_empty(runs);
        }
    }
}

/// Remove the directory of run directories if no audit holds one in it.
fn remove_empty(runs: &Path) {
    let _ = fs::remove_dir(runs);
}

/// Where an audit would be filed: a place on the epic's own forge, or none.
/// Exactly one of the two fields is set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Destination {
    /// `owner/repo` on GitHub, the group path on GitLab.
    pub place: Option<String>,
    /// The setting to set, when there is no place.
    pub key: Option<String>,
}

/// Resolve where an audit of an epic on `forge` at `host` would be filed.
///
/// Only the epic's own forge counts: a key for the other forge is never a
/// fallback.
///
/// # Errors
/// Refuses a GitLab group on another host than the epic's.
pub fn destination(forge: ForgeKind, host: &str, homes: &EpicHomes) -> Result<Destination, String> {
    let (place, field) = match forge {
        ForgeKind::GitHub => (
            homes
                .repo
                .as_ref()
                .map(|repo| format!("{}/{}", repo.owner(), repo.name())),
            EPIC_REPO_FIELD,
        ),
        ForgeKind::GitLab => {
            if let Some(group) = &homes.group
                && group.host.authority() != host
            {
                return Err(format!(
                    "[{EPICS_TABLE}] {EPIC_GROUP_URL_FIELD} is on {}, not on the epic's host {host}",
                    group.host
                ));
            }
            (
                homes
                    .group
                    .as_ref()
                    .map(|group| group.group.as_str().to_owned()),
                EPIC_GROUP_URL_FIELD,
            )
        }
    };
    let key = place.is_none().then(|| format!("[{EPICS_TABLE}] {field}"));
    Ok(Destination { place, key })
}

/// The facts `start` records in `run.tsv` and every later verb reads there.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunFacts {
    pub audit: String,
    pub epic: String,
    pub forge: ForgeKind,
    pub host: String,
    pub open: bool,
    pub url: String,
    pub title: String,
    /// The start, in Unix seconds.
    pub started: i64,
    /// The larch version that started the audit.
    pub larch: String,
    pub dry_run: bool,
    pub destination: Destination,
    /// When `read` read the epic, in Unix seconds; `None` before it did.
    pub read: Option<i64>,
}

impl RunFacts {
    /// `open` or `closed`.
    #[must_use]
    pub const fn state(&self) -> &'static str {
        if self.open { "open" } else { "closed" }
    }

    /// Render `run.tsv`: one `<key><tab><value>` pair a line.
    #[must_use]
    pub fn render(&self) -> String {
        let started = utc_seconds(self.started);
        let pairs = [
            ("audit", self.audit.as_str()),
            ("epic", &self.epic),
            ("forge", self.forge.as_str()),
            ("host", &self.host),
            ("state", self.state()),
            ("url", &self.url),
            ("title", &self.title),
            ("started", &started),
            ("larch", &self.larch),
            ("dry-run", if self.dry_run { "yes" } else { "no" }),
            (
                "destination",
                self.destination.place.as_deref().unwrap_or("none"),
            ),
            (
                "destination-key",
                self.destination.key.as_deref().unwrap_or("-"),
            ),
        ];
        let mut text = String::new();
        for (key, value) in pairs {
            let _ = writeln!(text, "{key}\t{}", one_line(value));
        }
        if let Some(read) = self.read {
            let _ = writeln!(text, "{READ_KEY}\t{}", utc_seconds(read));
        }
        text
    }

    /// Parse `run.tsv`.
    ///
    /// # Errors
    /// Names the first key that is missing or holds no value `start` writes.
    pub fn parse(text: &str) -> Result<Self, String> {
        let value = |key: &str| value_of(text, key);
        let malformed = |key: &str| format!("has a malformed {key}");
        let flag = |key: &str, yes: &str, no: &str| match value(key)? {
            text if text == yes => Ok(true),
            text if text == no => Ok(false),
            _ => Err(malformed(key)),
        };
        let forge = match value("forge")?.as_str() {
            "github" => ForgeKind::GitHub,
            "gitlab" => ForgeKind::GitLab,
            _ => return Err(malformed("forge")),
        };
        // A GitLab group may be named `none`: only the key says there is no
        // destination.
        let destination = match (value("destination")?, value("destination-key")?) {
            (place, key) if key == "-" => Destination {
                place: Some(place),
                key: None,
            },
            (place, key) if place == "none" => Destination {
                place: None,
                key: Some(key),
            },
            _ => return Err(malformed("destination-key")),
        };
        Ok(Self {
            audit: Some(value("audit")?)
                .filter(|audit| is_session_id(audit))
                .ok_or_else(|| malformed("audit"))?,
            epic: value("epic")?,
            forge,
            host: value("host")?,
            open: flag("state", "open", "closed")?,
            url: value("url")?,
            title: value("title")?,
            started: crate::implement_epic::parse_utc(&value("started")?)
                .ok_or_else(|| malformed("started"))?,
            larch: value("larch")?,
            dry_run: flag("dry-run", "yes", "no")?,
            destination,
            read: match value(READ_KEY) {
                Ok(read) => Some(
                    crate::implement_epic::parse_utc(&read).ok_or_else(|| malformed(READ_KEY))?,
                ),
                Err(_) => None,
            },
        })
    }
}

/// The value of `key` in a file of a key, a tab and a value a line.
fn value_of(text: &str, key: &str) -> Result<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(name, value)| (name == key).then(|| value.to_owned()))
        .ok_or_else(|| format!("has no {key}"))
}

/// Read the facts of the run directory a later verb was given.
///
/// # Errors
/// Refuses a directory with no `run.tsv`, and one that can't be read or
/// parsed.
pub fn read_run(dir: &Path) -> Result<RunFacts, String> {
    let file = dir.join(RUN_FILE);
    let text = fs::read_to_string(&file).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!(
                "{} has no {RUN_FILE}: run larch audit-epic-run start first",
                dir.display()
            )
        } else {
            format!("{}: {error}", file.display())
        }
    })?;
    RunFacts::parse(&text).map_err(|why| format!("{} {why}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::{Claim, Destination, RUNS_DIR, RunFacts, destination, epic_slug, read_run};
    use crate::{
        EpicHomes, GitHubRepositoryRef,
        implement_epic::{forge::ForgeKind, ledger::is_session_id},
        parse_epic_group_url,
    };
    use std::fs;

    /// 2026-12-13T10:15:00Z.
    const STARTED: i64 = 1_797_156_900;

    fn homes(repo: bool, group: bool) -> EpicHomes {
        EpicHomes {
            repo: repo.then(|| GitHubRepositoryRef::new("acme", "audits").expect("repo")),
            group: group.then(|| {
                parse_epic_group_url("https://gitlab.example.com/acme/tools").expect("group")
            }),
        }
    }

    fn facts() -> RunFacts {
        RunFacts {
            audit: "20261213T101500Z-9f3a".to_owned(),
            epic: "acme/tools&7".to_owned(),
            forge: ForgeKind::GitLab,
            host: "gitlab.example.com".to_owned(),
            open: false,
            url: "https://gitlab.example.com/groups/acme/tools/-/epics/7".to_owned(),
            title: "[EPIC] Ship it".to_owned(),
            started: STARTED,
            larch: "58.1.2".to_owned(),
            dry_run: true,
            destination: Destination {
                place: None,
                key: Some("[larch-epics] epic_group_url".to_owned()),
            },
            read: None,
        }
    }

    #[test]
    fn a_slug_keeps_only_safe_characters() {
        assert_eq!(epic_slug("acme/widgets#12"), "acme_widgets_12");
        assert_eq!(epic_slug("acme/tools&7"), "acme_tools_7");
        assert_eq!(epic_slug("a.b/c-d#1"), "a.b_c-d_1");
    }

    #[test]
    fn a_taken_name_draws_another_suffix_and_five_refuse() {
        let scratch = tempfile::tempdir().expect("scratch");
        let runs = scratch.path().join(RUNS_DIR);
        let first = Claim::take(scratch.path(), "acme/x#7", STARTED, || 0x9f3a).expect("first");
        assert_eq!(first.audit, "20261213T101500Z-9f3a");
        assert_eq!(first.dir, runs.join("acme_x_7-20261213T101500Z-9f3a"));
        // The slugs of `acme/x#7` and `acme_x#7` are one, so the names collide.
        let mut suffixes = [0x9f3a_u16, 0x0001].into_iter();
        let second = Claim::take(scratch.path(), "acme_x#7", STARTED, || {
            suffixes.next().expect("a draw")
        })
        .expect("second");
        assert_eq!(second.audit, "20261213T101500Z-0001");
        assert!(is_session_id(&second.audit));
        assert_ne!(first.dir, second.dir);

        let mut drawn = 0;
        let error = Claim::take(scratch.path(), "acme/x#7", STARTED, || {
            drawn += 1;
            0x9f3a
        })
        .expect_err("taken");
        assert_eq!(drawn, 5);
        assert_eq!(
            error,
            format!("cannot claim a run directory under {}", runs.display())
        );

        // Releasing one claim leaves the other audit's directory alone.
        second.release();
        assert!(first.dir.is_dir());
        first.release();
        assert!(!runs.exists());
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_refused() {
        let scratch = tempfile::tempdir().expect("scratch");
        let file = scratch.path().join("file");
        fs::write(&file, "").expect("file");
        let error = Claim::take(&file, "acme/x#7", STARTED, || 1).expect_err("a file");
        assert!(error.starts_with("cannot claim "), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_directory_of_runs_is_refused_and_not_followed() {
        let root = tempfile::tempdir().expect("root");
        let scratch = root.path().join("scratch");
        let other = root.path().join("other");
        fs::create_dir(&scratch).expect("scratch");
        fs::create_dir(&other).expect("other");
        let runs = scratch.join(RUNS_DIR);
        std::os::unix::fs::symlink(&other, &runs).expect("symlink");
        assert_eq!(
            Claim::take(&scratch, "acme/x#7", STARTED, || 1),
            Err(format!("{} is a symlink", runs.display()))
        );
        assert_eq!(fs::read_dir(&other).expect("other").count(), 0);
        assert!(runs.is_symlink());
    }

    #[test]
    fn the_destination_is_on_the_epics_forge_only() {
        let github = |homes| destination(ForgeKind::GitHub, "github.com", &homes);
        let gitlab = |homes| destination(ForgeKind::GitLab, "gitlab.example.com", &homes);
        let place = |place: &str| {
            Ok(Destination {
                place: Some(place.to_owned()),
                key: None,
            })
        };
        let unset = |key: &str| {
            Ok(Destination {
                place: None,
                key: Some(key.to_owned()),
            })
        };
        assert_eq!(github(homes(true, true)), place("acme/audits"));
        assert_eq!(github(homes(false, true)), unset("[larch-epics] epic_repo"));
        assert_eq!(gitlab(homes(true, true)), place("acme/tools"));
        assert_eq!(
            gitlab(homes(true, false)),
            unset("[larch-epics] epic_group_url")
        );
        assert_eq!(
            destination(ForgeKind::GitLab, "gitlab.other.com", &homes(false, true)),
            Err(
                "[larch-epics] epic_group_url is on gitlab.example.com, not on the epic's host gitlab.other.com"
                    .to_owned()
            )
        );
    }

    #[test]
    fn run_facts_round_trip_one_pair_a_line() {
        let facts = facts();
        let text = facts.render();
        assert_eq!(
            text,
            "audit\t20261213T101500Z-9f3a\n\
             epic\tacme/tools&7\n\
             forge\tgitlab\n\
             host\tgitlab.example.com\n\
             state\tclosed\n\
             url\thttps://gitlab.example.com/groups/acme/tools/-/epics/7\n\
             title\t[EPIC] Ship it\n\
             started\t2026-12-13T10:15:00Z\n\
             larch\t58.1.2\n\
             dry-run\tyes\n\
             destination\tnone\n\
             destination-key\t[larch-epics] epic_group_url\n"
        );
        assert_eq!(RunFacts::parse(&text), Ok(facts.clone()));

        let read = RunFacts {
            read: Some(STARTED + 60),
            ..facts.clone()
        };
        let after = read.render();
        assert_eq!(after, format!("{text}read\t2026-12-13T10:16:00Z\n"));
        assert_eq!(RunFacts::parse(&after), Ok(read));
        assert_eq!(
            RunFacts::parse(&format!("{text}read\tsoon\n")),
            Err("has a malformed read".to_owned())
        );

        let hostile = RunFacts {
            title: "one\ntwo\tepic\tacme/other#1".to_owned(),
            ..facts
        };
        let read = RunFacts::parse(&hostile.render()).expect("parsed");
        assert_eq!(read.title, "one two epic acme/other#1");
        assert_eq!(read.epic, "acme/tools&7");
    }

    #[test]
    fn a_group_named_none_is_a_destination() {
        let facts = RunFacts {
            destination: Destination {
                place: Some("none".to_owned()),
                key: None,
            },
            ..facts()
        };
        let text = facts.render();
        assert!(
            text.ends_with("destination\tnone\ndestination-key\t-\n"),
            "{text}"
        );
        assert_eq!(RunFacts::parse(&text), Ok(facts));
    }

    #[test]
    fn a_directory_without_a_whole_run_file_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(
            read_run(dir.path()),
            Err(format!(
                "{} has no run.tsv: run larch audit-epic-run start first",
                dir.path().display()
            ))
        );
        let file = dir.path().join("run.tsv");
        let whole = facts().render();
        for (text, why) in [
            (whole.replace("epic\tacme/tools&7\n", ""), "has no epic"),
            (whole.replace("Z-9f3a", ""), "has a malformed audit"),
            // 21 bytes, with byte 16 inside the `é`.
            (
                whole.replace("20261213T101500Z-9f3a", "20261213T101500é9f3a"),
                "has a malformed audit",
            ),
            (whole.replace("\tgitlab\n", "\tother\n"), "malformed forge"),
            (whole.replace("\tclosed\n", "\tmerged\n"), "malformed state"),
            (whole.replace("\tyes\n", "\ttrue\n"), "malformed dry-run"),
            (
                whole.replace("\tnone\n", "\tacme/audits\n"),
                "malformed destination-key",
            ),
        ] {
            fs::write(&file, text).expect("write");
            let error = read_run(dir.path()).expect_err(why);
            assert!(error.contains(why), "{error}");
        }
        fs::write(&file, whole).expect("write");
        assert_eq!(read_run(dir.path()), Ok(facts()));
    }
}
