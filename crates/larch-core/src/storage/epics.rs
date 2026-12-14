//! Where a repository's epics live: the `[larch-epics]` table of the root
//! `tools-config.toml`.
//!
//! The table is separate from `[larch]` because every released larch refuses
//! any `[larch]` key it does not know, while it ignores tables it does not
//! own. Validation here is strict: a mistyped key that were silently ignored
//! would send a bare epic number to the wrong place.

use super::config::{STORAGE_CONFIG_RELPATH, StorageConfigurationError, load_repository_config};
use crate::{
    GitHubRepositoryRef,
    gitlab::{GitLabHost, GitLabNamespacePath},
};
use std::path::Path;

/// The table naming where the repository's epics live.
pub const EPICS_TABLE: &str = "larch-epics";
/// The GitHub `owner/repo` holding the repository's epics.
pub const EPIC_REPO_FIELD: &str = "epic_repo";
/// The URL of the GitLab group holding the repository's epics.
pub const EPIC_GROUP_URL_FIELD: &str = "epic_group_url";

/// A GitLab group named by `epic_group_url`: its host and its full path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpicGroup {
    pub host: GitLabHost,
    pub group: GitLabNamespacePath,
}

/// The validated `[larch-epics]` keys; `None` where a key is unset.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EpicHomes {
    pub repo: Option<GitHubRepositoryRef>,
    pub group: Option<EpicGroup>,
}

/// Read and validate `[larch-epics]` from `repo_root`'s `tools-config.toml`.
///
/// A missing file or table means both keys are unset. The file is read under
/// the rules of the run-log storage reader: a regular file, not a symlink,
/// readable, valid TOML.
///
/// # Errors
///
/// Returns [`StorageConfigurationError`] for a file those rules refuse, a
/// `[larch-epics]` that is not a table, an unknown key, or a key whose value
/// is not what it wants.
pub fn read_epic_homes(repo_root: &Path) -> Result<EpicHomes, StorageConfigurationError> {
    let Some(raw) = load_repository_config(repo_root)? else {
        return Ok(EpicHomes::default());
    };
    let Some(value) = raw.get(EPICS_TABLE) else {
        return Ok(EpicHomes::default());
    };
    let table = value
        .as_table()
        .ok_or_else(|| refusal(&format!("[{EPICS_TABLE}] must be a table")))?;
    if let Some(key) = table
        .keys()
        .find(|key| ![EPIC_REPO_FIELD, EPIC_GROUP_URL_FIELD].contains(&key.as_str()))
    {
        return Err(refusal(&format!(
            "[{EPICS_TABLE}] may hold only {EPIC_REPO_FIELD} and {EPIC_GROUP_URL_FIELD}; \
             found {key:?}"
        )));
    }
    let text = |field: &str| -> Result<Option<&str>, StorageConfigurationError> {
        match table.get(field) {
            None => Ok(None),
            Some(toml::Value::String(text)) if !text.is_empty() => Ok(Some(text)),
            Some(_) => Err(refusal(&format!(
                "[{EPICS_TABLE}].{field} must be a non-empty string"
            ))),
        }
    };
    let repo = text(EPIC_REPO_FIELD)?
        .map(|text| {
            parse_epic_repo(text).ok_or_else(|| {
                refusal(&format!(
                    "[{EPICS_TABLE}].{EPIC_REPO_FIELD} must be a GitHub `owner/repo`"
                ))
            })
        })
        .transpose()?;
    let group = text(EPIC_GROUP_URL_FIELD)?
        .map(|text| {
            parse_epic_group_url(text).map_err(|wants| {
                refusal(&format!(
                    "[{EPICS_TABLE}].{EPIC_GROUP_URL_FIELD} must be {wants}"
                ))
            })
        })
        .transpose()?;
    Ok(EpicHomes { repo, group })
}

fn refusal(detail: &str) -> StorageConfigurationError {
    StorageConfigurationError::new(format!("{STORAGE_CONFIG_RELPATH}: {detail}"))
}

/// Parse `owner/repo`: two segments, each a valid GitHub name.
fn parse_epic_repo(text: &str) -> Option<GitHubRepositoryRef> {
    let (owner, name) = text.split_once('/')?;
    GitHubRepositoryRef::new(owner, name).ok()
}

/// Parse `https://<host>/<group path>` or `https://<host>/groups/<group path>`
/// with one optional trailing `/`.
///
/// # Errors
///
/// Returns what the URL wants, for the caller's message.
pub fn parse_epic_group_url(text: &str) -> Result<EpicGroup, &'static str> {
    const SHAPE: &str = "an https URL of a GitLab group, `https://<host>/<group path>`";
    let rest = text
        .strip_prefix("https://")
        .ok_or("an https URL; larch only talks to GitLab over https")?;
    if rest.contains(['?', '#']) {
        return Err("a GitLab group URL with no query or fragment");
    }
    let (authority, path) = rest.split_once('/').ok_or(SHAPE)?;
    if authority.contains('@') {
        return Err("a GitLab group URL with no user name or password");
    }
    let host = GitLabHost::parse(authority).map_err(|_| SHAPE)?;
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.split('/').any(|segment| segment == "-") {
        return Err("the URL of a GitLab group, not of a page inside it (no `/-/` segment)");
    }
    let path = path.strip_prefix("groups/").unwrap_or(path);
    if path == "groups" {
        return Err(SHAPE);
    }
    let group = GitLabNamespacePath::parse(path).map_err(|_| SHAPE)?;
    Ok(EpicGroup { host, group })
}

#[cfg(test)]
mod tests {
    use super::{EpicHomes, parse_epic_group_url, read_epic_homes};
    use std::path::Path;
    use tempfile::tempdir;

    fn homes(contents: &str) -> Result<EpicHomes, String> {
        let dir = tempdir().expect("tempdir");
        std::fs::write(dir.path().join("tools-config.toml"), contents).expect("write");
        read_epic_homes(dir.path()).map_err(|error| error.to_string())
    }

    fn refusal(contents: &str) -> String {
        homes(contents).expect_err(contents)
    }

    #[test]
    fn a_missing_file_or_table_sets_neither_key() {
        let dir = tempdir().expect("tempdir");
        assert_eq!(read_epic_homes(dir.path()), Ok(EpicHomes::default()));
        assert_eq!(
            homes("[larch]\nstorage_base_uri = \"s3://b\"\n"),
            Ok(EpicHomes::default())
        );
        assert_eq!(homes("[larch-epics]\n"), Ok(EpicHomes::default()));
    }

    #[test]
    fn both_keys_are_read_and_validated() {
        let read = homes(
            "[larch-epics]\nepic_repo = \"acme/planning\"\n\
             epic_group_url = \"https://GitLab.example.com/groups/acme/tools/\"\n",
        )
        .expect("homes");
        let repo = read.repo.expect("repo");
        assert_eq!((repo.owner(), repo.name()), ("acme", "planning"));
        let group = read.group.expect("group");
        assert_eq!(group.host.authority(), "gitlab.example.com");
        assert_eq!(group.group.as_str(), "acme/tools");
    }

    #[test]
    fn group_url_forms_agree_and_ports_follow_the_host_parser() {
        for url in [
            "https://gitlab.example.com/acme/tools",
            "https://gitlab.example.com/acme/tools/",
            "https://gitlab.example.com/groups/acme/tools",
            "https://gitlab.example.com/groups/acme/tools/",
        ] {
            let group = parse_epic_group_url(url).expect(url);
            assert_eq!(group.group.as_str(), "acme/tools", "{url}");
        }
        let ported = parse_epic_group_url("https://gitlab.example.com:8443/acme").expect("port");
        assert_eq!(ported.host.authority(), "gitlab.example.com:8443");
        assert!(parse_epic_group_url("https://gitlab.example.com:0/acme").is_err());
    }

    #[test]
    fn invalid_tables_keys_and_values_are_refused_naming_the_key() {
        let cases = [
            ("larch-epics = 3\n", "[larch-epics] must be a table"),
            (
                "[larch-epics]\nepic_repos = \"a/b\"\n",
                "found \"epic_repos\"",
            ),
            (
                "[larch-epics]\nepic_repo = 3\n",
                "epic_repo must be a non-empty string",
            ),
            (
                "[larch-epics]\nepic_repo = \"\"\n",
                "epic_repo must be a non-empty string",
            ),
            (
                "[larch-epics]\nepic_repo = \"planning\"\n",
                "epic_repo must be a GitHub",
            ),
            (
                "[larch-epics]\nepic_repo = \"a/b/c\"\n",
                "epic_repo must be a GitHub",
            ),
            (
                "[larch-epics]\nepic_repo = \"../b\"\n",
                "epic_repo must be a GitHub",
            ),
            (
                "[larch-epics]\nepic_group_url = \"http://gitlab.example.com/acme\"\n",
                "epic_group_url must be an https URL",
            ),
            (
                "[larch-epics]\nepic_group_url = \"https://me@gitlab.example.com/acme\"\n",
                "no user name or password",
            ),
            (
                "[larch-epics]\nepic_group_url = \"https://me:pw@gitlab.example.com/acme\"\n",
                "no user name or password",
            ),
            (
                "[larch-epics]\nepic_group_url = \"https://gitlab.example.com/acme?x=1\"\n",
                "no query or fragment",
            ),
            (
                "[larch-epics]\nepic_group_url = \"https://gitlab.example.com/acme#top\"\n",
                "no query or fragment",
            ),
            (
                "[larch-epics]\nepic_group_url = \"https://gitlab.example.com/groups/acme/-/epics\"\n",
                "no `/-/` segment",
            ),
            (
                "[larch-epics]\nepic_group_url = \"https://gitlab.example.com/\"\n",
                "epic_group_url must be an https URL of a GitLab group",
            ),
            (
                "[larch-epics]\nepic_group_url = \"https://gitlab.example.com/acme//\"\n",
                "epic_group_url must be an https URL of a GitLab group",
            ),
            (
                "[larch-epics]\nepic_group_url = true\n",
                "epic_group_url must be a non-empty string",
            ),
        ];
        for (contents, expected) in cases {
            let error = refusal(contents);
            assert!(error.contains(expected), "{contents}: {error}");
            assert!(error.starts_with("tools-config.toml: "), "{error}");
        }
    }

    #[test]
    fn the_file_rules_of_the_storage_reader_apply() {
        assert!(refusal("[larch-epics\n").contains("malformed TOML"));
        let dir = tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("tools-config.toml")).expect("mkdir");
        assert!(read_epic_homes(dir.path()).is_err());
        #[cfg(unix)]
        {
            let dir = tempdir().expect("tempdir");
            let target = dir.path().join("actual.toml");
            std::fs::write(&target, "[larch-epics]\nepic_repo = \"a/b\"\n").expect("target");
            std::os::unix::fs::symlink(&target, dir.path().join("tools-config.toml"))
                .expect("symlink");
            let error = read_epic_homes(Path::new(dir.path())).expect_err("symlink");
            assert!(error.to_string().contains("refusing symlink"), "{error}");
        }
    }

    #[test]
    fn the_new_table_does_not_trip_the_strict_larch_table() {
        let dir = tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("tools-config.toml"),
            "[larch]\nstorage_base_uri = \"s3://zhupanov\"\n\n[larch-epics]\n\
             epic_repo = \"acme/planning\"\n\
             epic_group_url = \"https://gitlab.example.com/acme/tools\"\n",
        )
        .expect("write");
        let resolution = crate::resolve_run_log_storage(
            dir.path(),
            &std::collections::HashMap::new(),
            "git@github.com:org/repo.git",
        )
        .expect("storage");
        assert_eq!(
            resolution.storage().map(crate::ToolRepositoryStorage::uri),
            Some("s3://zhupanov/larch/repo".to_owned())
        );
        assert!(read_epic_homes(dir.path()).expect("homes").group.is_some());
    }
}
