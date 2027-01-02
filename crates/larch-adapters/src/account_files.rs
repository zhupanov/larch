//! The files an account setup writes: the operator's `larch.toml`, a new
//! Claude configuration's settings, and the launchers.
//!
//! A launcher is larch's own while it is byte for byte what larch wrote, which
//! a private record of digests says. Any other file is left as it is, and a
//! file that changed since it was read is not replaced.

use crate::{
    ConfinedPath, PathIntent, TemporaryRoot,
    accounts::{ACCOUNTS_FILE, read_regular, read_source},
    atomic_write_utf8,
    file_io::{FileIoError, StagedFile},
};
use larch_core::{
    account_vendors,
    accounts::{
        AccountRole, AccountVendor, AccountsFault, LARCH_ACCOUNT_ENV, LARCH_ACCOUNT_SELECTED_ENV,
        LARCH_ACCOUNTS_DOCUMENT_ENV, edit::EditFault, is_label, parse_accounts,
        setup::FileIdentity,
    },
    hex_lower,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write as _},
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

/// Where the launchers are, under the operator's home.
pub const LAUNCHER_DIRECTORY: &str = ".local/bin";
/// The terminal's way into the account commands.
pub const ACCOUNTS_LAUNCHER: &str = "larch-accounts";
const LARCH_PLUGIN: &str = "larch@larch-local";
const PLUGINS: &str = ".claude/plugins";
const RECORD: &str = "account-launchers.json";

fn failed(what: &str, error: &dyn std::fmt::Display) -> String {
    format!("{what} can't be written: {error}")
}

/// Make `directory` and what is missing above it, for the operator alone.
pub(crate) fn private_directories(directory: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}

/// `path` in its own directory, which is made where it is missing, by the
/// rules of the shared writer.
fn confined(path: &Path) -> Result<ConfinedPath, String> {
    let name = path.file_name().unwrap_or_default();
    let shown = name.to_string_lossy();
    let directory = path.parent().unwrap_or(path);
    private_directories(directory).map_err(|error| failed(&shown, &error.kind()))?;
    let root = TemporaryRoot::resolve(Some(directory)).map_err(|error| failed(&shown, &error))?;
    root.confine(root.path().join(name), PathIntent::Write)
        .map_err(|error| failed(&shown, &error))
}

pub(crate) fn write_private(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    let shown = path.file_name().unwrap_or_default().to_string_lossy();
    atomic_write_utf8(&confined(path)?, text, mode).map_err(|error| failed(&shown, &error))
}

/// Write `text` to `path` in place of `read`, what was there when the caller
/// decided on it; `None` for no file. What was put there since stays.
fn replace(path: &Path, read: Option<&str>, text: &str, mode: u32) -> Result<(), String> {
    replace_after(path, read, text, mode, |_| Ok(()))
}

/// [`replace`], with `staged` given the new file once it is on the disk beside
/// `path`. Only then is what is there compared, right before it is replaced.
fn replace_after(
    path: &Path,
    read: Option<&str>,
    text: &str,
    mode: u32,
    staged: impl FnOnce(FileIdentity) -> Result<(), String>,
) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let kind = |error: FileIoError| failed(&name, &error);
    let path = confined(path)?;
    let file =
        StagedFile::write(&path, mode, |file| file.write_all(text.as_bytes())).map_err(kind)?;
    staged(file.identity().map_err(kind)?)?;
    if file.publish_over(read).map_err(kind)? {
        Ok(())
    } else {
        Err(format!(
            "{name} was changed meanwhile, so it was left alone; try again"
        ))
    }
}

/// Change the operator's file by `edit`, when it still is `document`, and only
/// to one whose accounts can be read again. `announce` is given what names the
/// new version, and the file it is in, right before that takes the old one's
/// place.
pub(crate) fn edit_document(
    user_home: &Path,
    document: &str,
    vendors: &[&'static dyn AccountVendor],
    edit: impl FnOnce(&str) -> Result<String, EditFault>,
    announce: impl FnOnce(&str, FileIdentity) -> Result<(), String>,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let source = read_source(user_home).map_err(|error| error.to_string())?;
    if identity(source.as_deref()) != document {
        return Err(format!("~/{ACCOUNTS_FILE} was changed; try again"));
    }
    let text = source.as_deref().unwrap_or_default();
    let edited = edit(text).map_err(|error| error.to_string())?;
    if edited == text {
        return Ok(());
    }
    parse_accounts(&edited, user_home, vendors).map_err(|faults| {
        let faults: Vec<_> = faults.iter().map(AccountsFault::for_operator).collect();
        format!(
            "~/{ACCOUNTS_FILE} was left as it is, since the change would make it invalid: {}",
            faults.join("; ")
        )
    })?;
    let path = user_home.join(ACCOUNTS_FILE);
    let mode = fs::metadata(&path).map_or(0o600, |file| file.permissions().mode() & 0o777);
    replace_after(&path, source.as_deref(), &edited, mode, |file| {
        announce(&identity(Some(&edited)), file)
    })
}

/// What names a version of the operator's file; empty where there is none.
pub(crate) fn identity(source: Option<&str>) -> String {
    source.map_or_else(String::new, |source| hex_lower(&Sha256::digest(source)))
}

/// Enable the installed larch in a Claude configuration, and change nothing
/// else in it. Returns what the operator should know.
pub(crate) fn enable_larch(home: &Path) -> Result<Option<String>, String> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = home.join("settings.json");
    let (mut settings, read, mode) = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (json!({}), None, 0o600),
        Err(error) => return Err(failed("settings.json", &error.kind())),
        Ok(metadata) => {
            let read = fs::read_to_string(&path).ok();
            let settings = read
                .as_ref()
                .and_then(|text| serde_json::from_str::<Value>(text).ok());
            let enabled = settings
                .as_ref()
                .and_then(|settings| settings.get("enabledPlugins")?.get(LARCH_PLUGIN));
            if enabled == Some(&Value::Bool(true)) {
                return Ok(None);
            }
            match settings {
                Some(settings)
                    if metadata.is_file()
                        && enabled.is_none()
                        && settings.is_object()
                        && settings.get("enabledPlugins").is_none_or(Value::is_object) =>
                {
                    (settings, read, metadata.permissions().mode() & 0o777)
                }
                _ => {
                    return Ok(Some(
                        "larch is not enabled in this Claude configuration, whose own settings larch leaves alone; enable it there with /plugin".to_owned(),
                    ));
                }
            }
        }
    };
    settings["enabledPlugins"][LARCH_PLUGIN] = Value::Bool(true);
    let text = serde_json::to_string_pretty(&settings).map_err(|e| failed("settings.json", &e))?;
    replace(&path, read.as_deref(), &format!("{text}\n"), mode).map(|()| None)
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Variables that would give a session another login than its account's.
fn unset(vendors: &[&'static dyn AccountVendor]) -> String {
    let mut names: Vec<&str> = vendors
        .iter()
        .flat_map(|vendor| {
            let names = vendor.excluded_environment().iter().copied();
            names.chain(vendor.home_variable())
        })
        .chain([
            LARCH_ACCOUNT_ENV,
            LARCH_ACCOUNT_SELECTED_ENV,
            LARCH_ACCOUNTS_DOCUMENT_ENV,
        ])
        .collect();
    names.sort_unstable();
    names.dedup();
    format!("unset {}\n", names.join(" "))
}

/// The name of the launcher of `label`, for the vendor larch runs under.
#[must_use]
pub fn launcher_name(host: &dyn AccountVendor, label: &str) -> String {
    format!("{}-{label}", host.key())
}

/// Starts nothing in the operator's home directory, for an account with its own
/// configuration (#10229).
///
/// `~/.claude` is there also the configuration of a project. So such a session
/// installs the default account's plugins once more, for that project, and
/// saves permissions and plugin changes in the default account's settings.
const NOT_AT_HOME: &str = r#"if [ . -ef "$HOME" ]; then
  echo "larch: this account doesn't start in your home directory, where Claude Code would change the default account's settings and plugins. Start it in another folder." >&2
  exit 1
fi
"#;

/// What was put by hand before the launcher's last line until [`NOT_AT_HOME`]
/// was there, which takes its place.
const NOT_AT_HOME_BY_HAND: &str = r#"# Edited by hand until larch#10229 is fixed: in the home directory, the default
# account's settings would count as a project's and install larch a second time.
if [ "$(pwd -P)" = "$(cd "$HOME" && pwd -P)" ]; then
  set -- --setting-sources user "$@"
fi
"#;

/// The launcher that starts `host` under `home`, the account `label`'s.
///
/// It names the account too, so that a session whose commands lose the
/// directory is refused and not taken for the default directory's account.
#[must_use]
pub fn account_launcher(
    vendors: &[&'static dyn AccountVendor],
    host: &dyn AccountVendor,
    label: &str,
    home: &Path,
    user_home: &Path,
) -> String {
    // The host reads its default directory differently when it is named.
    let (selected, not_at_home) = host
        .home_variable()
        .filter(|_| home != host.default_home(user_home))
        .map_or_else(Default::default, |name| {
            let home = quoted(&home.to_string_lossy());
            (format!("export {name}={home}\n"), NOT_AT_HOME)
        });
    format!(
        "#!/bin/sh\n# Written by larch. Change accounts with {ACCOUNTS_LAUNCHER}.\n{}{selected}export {LARCH_ACCOUNT_ENV}={label}\nexport CLAUDE_CODE_PLUGIN_CACHE_DIR=\"$HOME/{PLUGINS}\"\n{not_at_home}exec {} \"$@\"\n",
        unset(vendors),
        host.executables()[0]
    )
}

/// Finds the one larch that is installed for this user, as `$root`, or stops.
///
/// The first installation's recipe in `docs/installation-and-setup.md` has the
/// same lines. The directory must be a release's own, right under larch's
/// cache and reached by no link below the plugins, and its manifest must name
/// that release. `scripts/larch.sh` verifies the executable itself.
pub const INSTALLED_ROOT: &str = r#"plugins="$HOME/.claude/plugins"
listed=$(claude plugin list --json) || { echo "claude plugin list failed, so larch can't be found; try again" >&2; exit 1; }
root=$(printf '%s\n' "$listed" | jq -r '[.[] | select(.id == "larch@larch-local" and .scope == "user") | .installPath] | if length == 1 then .[0] else "" end') || root=
version=${root##*/}
printf '%s' "$version" | tr '\n' ' ' | grep -Eqx '(0|[1-9][0-9]*)([.](0|[1-9][0-9]*)){2}' || root=
[ "$root" = "$plugins/cache/larch-local/larch/$version" ] || root=
real=$(cd "$plugins" 2>/dev/null && pwd -P) || root=
[ "$(cd "$root/scripts" 2>/dev/null && pwd -P)" = "$real/cache/larch-local/larch/$version/scripts" ] || root=
[ ! -L "$root/scripts/larch.sh" ] && [ -x "$root/scripts/larch.sh" ] || root=
[ ! -L "$root/.claude-plugin" ] && [ ! -L "$root/.claude-plugin/plugin.json" ] || root=
[ "$(jq -r .version "$root/.claude-plugin/plugin.json" 2>/dev/null)" = "$version" ] || root=
[ -n "$root" ] || { echo "larch is not installed for this user, or not as one whole release; install it as docs/installation-and-setup.md says" >&2; exit 1; }
"#;

/// The launcher of the account commands. It names no release: it asks the
/// installation which one is there.
#[must_use]
pub fn accounts_launcher(vendors: &[&'static dyn AccountVendor]) -> String {
    format!(
        r#"#!/bin/sh
# Written by larch. Runs the account commands of the installed larch.
set -eu
{unset}unset CLAUDECODE
export CLAUDE_CODE_PLUGIN_CACHE_DIR="$HOME/{PLUGINS}"
{INSTALLED_ROOT}export CLAUDE_PLUGIN_ROOT="$root"
export CLAUDE_PLUGIN_DATA="$HOME/{PLUGINS}/data/larch-larch-local"
exec "$root/scripts/larch.sh" accounts wizard "$@"
"#,
        unset = unset(vendors),
    )
}

/// The start of a launcher and its last line, which runs the command, without
/// the refusal between them.
fn launcher_parts(text: &str) -> Option<(&str, &str)> {
    let (start, _) = text.strip_suffix('\n')?.rsplit_once('\n')?;
    let (start, last) = text.split_at(start.len() + 1);
    let without = [NOT_AT_HOME, NOT_AT_HOME_BY_HAND]
        .iter()
        .find_map(|refusal| start.strip_suffix(refusal));
    Some((without.unwrap_or(start), last))
}

/// Whether the launcher `found` is one of those `recorded`. The refusal can be
/// in it although the record is of the launcher without it.
fn is_own(recorded: Option<&String>, found: &str) -> bool {
    let earlier = launcher_parts(found).map(|(start, last)| format!("{start}{last}"));
    let found = [identity(Some(found)), identity(earlier.as_deref())];
    recorded.is_some_and(|recorded| {
        recorded
            .split(' ')
            .any(|own| found.iter().any(|it| it == own))
    })
}

/// A launcher of an account with its own configuration that isn't known to
/// refuse the home directory.
struct StartsAtHome {
    name: String,
    /// What it is now, its mode, and what it has to be, where larch knows it.
    refusing: Option<(String, u32, String)>,
}

/// The launchers that aren't known to refuse the home directory, and why other
/// files can't be looked at.
#[derive(Default)]
struct Found {
    launchers: Vec<StartsAtHome>,
    unread: Vec<String>,
}

/// The largest file that can be a launcher.
const LAUNCHER_BYTES: u64 = 64 * 1024;

/// The launcher of an account with its own configuration as every release up to
/// 61.3.0 wrote it, without its last line. It stays as it is when what larch
/// writes changes: an upgrade can come from any of these releases.
const EARLIER_LAUNCHER: &str = r#"#!/bin/sh
# Written by larch. Change accounts with larch-accounts.
unset ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN ANTHROPIC_AWS_API_KEY ANTHROPIC_BASE_URL CLAUDE_CODE_OAUTH_REFRESH_TOKEN CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CODE_USE_ANTHROPIC_AWS CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_FOUNDRY CLAUDE_CODE_USE_VERTEX CLAUDE_CONFIG_DIR CODEX_ACCESS_TOKEN CODEX_API_KEY CODEX_HOME CURSOR_API_ENDPOINT CURSOR_API_KEY CURSOR_API_KEY_FILE CURSOR_AUTH_TOKEN CURSOR_AUTH_TOKEN_FILE GROK_BUILD_API_KEY LARCH_ACCOUNT LARCH_ACCOUNTS_DOCUMENT OPENAI_API_KEY OPENAI_BASE_URL
export CLAUDE_CONFIG_DIR=DIRECTORY
export CLAUDE_CODE_PLUGIN_CACHE_DIR="$HOME/.claude/plugins"
"#;
const EARLIER_LAST_LINE: &str = "exec claude \"$@\"\n";

/// `found` with the refusal, if it is one of an earlier larch byte for byte.
fn refusing_launcher(host: &dyn AccountVendor, user_home: &Path, found: &str) -> Option<String> {
    let mut lines = found.lines();
    let selected = lines.find_map(|line| {
        let line = line.strip_prefix("export CLAUDE_CONFIG_DIR='")?;
        line.strip_suffix('\'')
    })?;
    let home = PathBuf::from(selected.replace("'\\''", "'"));
    if home == host.default_home(user_home) {
        return None;
    }
    let start = EARLIER_LAUNCHER.replacen("DIRECTORY", &quoted(&home.to_string_lossy()), 1);
    (launcher_parts(found)? == (&start, EARLIER_LAST_LINE))
        .then(|| format!("{start}{NOT_AT_HOME}{EARLIER_LAST_LINE}"))
}

fn unrefusing_launchers(user_home: &Path) -> Found {
    let mut found = Found::default();
    let mut hosts = account_vendors().into_iter();
    let Some(host) = hosts.find(|vendor| vendor.role() == AccountRole::Host) else {
        return found;
    };
    let shown = |error: &io::Error| format!("~/{LAUNCHER_DIRECTORY}: {error}");
    let files = match fs::read_dir(user_home.join(LAUNCHER_DIRECTORY)) {
        Ok(files) => files,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                found.unread.push(shown(&error));
            }
            return found;
        }
    };
    for file in files {
        match file.and_then(|file| starts_at_home(host, user_home, &file)) {
            Ok(launcher) => found.launchers.extend(launcher),
            Err(error) => found.unread.push(shown(&error)),
        }
    }
    found
        .launchers
        .sort_by(|one, other| one.name.cmp(&other.name));
    found
}

/// `file` as a launcher of larch's that isn't known to refuse the home
/// directory.
fn starts_at_home(
    host: &dyn AccountVendor,
    user_home: &Path,
    file: &fs::DirEntry,
) -> io::Result<Option<StartsAtHome>> {
    let Ok(name) = file.file_name().into_string() else {
        return Ok(None);
    };
    let prefix = launcher_name(host, "");
    if !name.strip_prefix(&prefix).is_some_and(is_label) {
        return Ok(None);
    }
    let named = |error: io::Error| io::Error::new(error.kind(), format!("{name}: {error}"));
    // Larch writes no links, and what one leads to may not answer.
    let metadata = file.metadata().map_err(named)?;
    if !metadata.is_file() || metadata.len() > LAUNCHER_BYTES {
        return Ok(None);
    }
    let bytes = read_regular(&file.path(), LAUNCHER_BYTES).map_err(named)?;
    let text = String::from_utf8_lossy(&bytes);
    let header = EARLIER_LAUNCHER.lines().nth(1).unwrap_or_default();
    if !text.contains(header) || !text.contains("export CLAUDE_CONFIG_DIR=") {
        return Ok(None);
    }
    // The refusal counts where larch puts it, right before the last line.
    let start = text.trim_end_matches('\n').rsplit_once('\n');
    if start.is_some_and(|(start, _)| start.ends_with(NOT_AT_HOME.trim_end())) {
        return Ok(None);
    }
    let refusing = refusing_launcher(host, user_home, &text);
    let refusing = refusing.map(|new| (text.into_owned(), metadata.mode() & 0o777, new));
    Ok(Some(StartsAtHome { name, refusing }))
}

/// The launchers of accounts with their own configuration that aren't known to
/// refuse the home directory, and why other files can't be looked at.
#[must_use]
pub fn launchers_to_refresh(user_home: &Path) -> (Vec<String>, Vec<String>) {
    let Found { launchers, unread } = unrefusing_launchers(user_home);
    let names = launchers.into_iter().map(|launcher| launcher.name);
    (names.collect(), unread)
}

/// Have the launchers an earlier larch wrote refuse the home directory. Returns
/// what the operator should know.
///
/// Nothing else in them changes, and one that was edited is left alone. It goes
/// by their text and needs neither the accounts nor larch's record, which an
/// upgrade by an earlier release may not find.
#[must_use]
pub fn refresh_launchers(user_home: &Path) -> Vec<String> {
    let refresh = |StartsAtHome { name, refusing }| {
        let shown = format!("~/{LAUNCHER_DIRECTORY}/{name}");
        let path = user_home.join(LAUNCHER_DIRECTORY).join(&name);
        let written = refusing
            .ok_or_else(|| "it is not as larch wrote it, so it was left alone".to_owned())
            .and_then(|(found, mode, text)| replace(&path, Some(&found), &text, mode));
        match written {
            Ok(()) => format!("{shown} was updated: it no longer starts in your home directory"),
            Err(why) => format!(
                "Warning: {shown} may still start in your home directory: {why}. Don't start it there, or delete it and run larch-accounts setup."
            ),
        }
    };
    let Found { launchers, unread } = unrefusing_launchers(user_home);
    let unread = unread.into_iter().map(|why| {
        format!("Warning: larch can't tell whether an account's launcher starts in your home directory: {why}")
    });
    launchers.into_iter().map(refresh).chain(unread).collect()
}

/// The launchers larch wrote, by a record beside its account evidence.
pub(crate) struct Launchers<'a> {
    pub state: &'a Path,
    pub user_home: &'a Path,
}

impl Launchers<'_> {
    fn path(&self, name: &str) -> PathBuf {
        self.user_home.join(LAUNCHER_DIRECTORY).join(name)
    }

    fn record(&self) -> Result<BTreeMap<String, String>, String> {
        match fs::read_to_string(self.state.join(RECORD)) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|_| "larch's record of its launchers is damaged".to_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(format!("larch's record of its launchers: {}", error.kind())),
        }
    }

    fn keep(&self, record: &BTreeMap<String, String>) -> Result<(), String> {
        let text = serde_json::to_string(record).map_err(|error| failed(RECORD, &error))?;
        write_private(&self.state.join(RECORD), &text, 0o600)
    }

    /// The text of a launcher, `None` where there is none.
    fn found(&self, name: &str) -> Result<Option<String>, ()> {
        match fs::symlink_metadata(self.path(name)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Ok(metadata) if metadata.is_file() => {
                fs::read_to_string(self.path(name)).map(Some).map_err(drop)
            }
            Ok(_) | Err(_) => Err(()),
        }
    }

    /// Write the launcher `name`, unless a file there isn't larch's own.
    pub(crate) fn write(&self, name: &str, text: &str) -> Result<Option<String>, String> {
        let mut record = self.record()?;
        let found = self.found(name);
        let own = match &found {
            Ok(None) => true,
            Ok(Some(found)) => is_own(record.get(name), found),
            Err(()) => false,
        };
        let Some(found) = found.ok().filter(|_| own) else {
            return Ok(Some(format!(
                "~/{LAUNCHER_DIRECTORY}/{name} is there and not as larch wrote it, so it was left alone"
            )));
        };
        // Recorded with the earlier one first, so that larch knows its own
        // launcher after an interruption at any point.
        let before = record.clone();
        let new = identity(Some(text));
        let both = record.get(name).map(|old| format!("{old} {new}"));
        record.insert(name.to_owned(), both.unwrap_or_else(|| new.clone()));
        self.keep(&record)?;
        if let Err(why) = replace(&self.path(name), found.as_deref(), text, 0o755) {
            self.keep(&before)?;
            return Err(why);
        }
        record.insert(name.to_owned(), new);
        self.keep(&record)?;
        Ok(None)
    }

    /// Write the launcher `name` anew, where there is one of larch's own that
    /// says something else. Returns whether it did.
    pub(crate) fn renew(&self, name: &str, text: &str) -> Result<bool, String> {
        let Ok(Some(found)) = self.found(name) else {
            return Ok(false);
        };
        if found == text || !is_own(self.record()?.get(name), &found) {
            return Ok(false);
        }
        Ok(self.write(name, text)?.is_none())
    }

    /// Delete the launcher `name`, unless it was changed.
    pub(crate) fn remove(&self, name: &str) -> Result<Option<String>, String> {
        let mut record = self.record()?;
        let wrote = record.remove(name);
        let mut note = None;
        match self.found(name) {
            Ok(None) => {}
            Ok(Some(found)) if is_own(wrote.as_ref(), &found) => {
                fs::remove_file(self.path(name)).map_err(|error| failed(name, &error.kind()))?;
            }
            Ok(Some(_)) | Err(()) => {
                note = Some(format!(
                    "~/{LAUNCHER_DIRECTORY}/{name} is not as larch wrote it, so it was left alone"
                ));
            }
        }
        self.keep(&record)?;
        Ok(note)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_changed_since_it_was_read_stays() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("new/settings.json");
        replace(&path, None, "one", 0o600).expect("created");
        for read in [None, Some("other")] {
            let refused = replace(&path, read, "two", 0o600).expect_err("changed");
            assert!(refused.contains("was changed meanwhile"), "{refused}");
        }
        assert_eq!(fs::read_to_string(&path).expect("read"), "one");
        replace(&path, Some("one"), "two", 0o600).expect("replaced");
        assert_eq!(fs::read_to_string(&path).expect("read"), "two");
        let names = fs::read_dir(root.path().join("new")).expect("directory");
        assert_eq!(names.count(), 1, "nothing is left beside it");
        fs::remove_file(&path).expect("removed");
        replace(&path, Some("two"), "three", 0o600).expect_err("gone");
        // An edit while the new text is written.
        fs::write(&path, "two").expect("back");
        let edit = |_| {
            fs::write(&path, "edited").expect("edited");
            Ok(())
        };
        let refused = replace_after(&path, Some("two"), "three", 0o600, edit).expect_err("edited");
        assert!(refused.contains("was changed meanwhile"), "{refused}");
        assert_eq!(fs::read_to_string(&path).expect("read"), "edited");
        fs::remove_file(&path).expect("removed");
        let put = |_| {
            fs::write(&path, "put").expect("put");
            Ok(())
        };
        replace_after(&path, None, "three", 0o600, put).expect_err("put there");
        assert_eq!(fs::read_to_string(&path).expect("read"), "put");
    }

    #[test]
    fn a_file_with_another_name_or_in_another_directory_is_not_replaced() {
        let root = tempfile::tempdir().expect("root");
        let home = root.path().join("home");
        let (path, other) = (home.join("settings.json"), root.path().join("other"));
        private_directories(&home).expect("directory");
        fs::write(&other, "{}").expect("other");
        fs::hard_link(&other, &path).expect("hard link");
        let refused = enable_larch(&home).expect_err("two names");
        assert!(
            refused.contains("settings.json can't be written"),
            "{refused}"
        );
        fs::write(&path, "[]").expect("one file still");
        assert_eq!(fs::read_to_string(&other).expect("read"), "[]");
        fs::remove_file(&path).expect("removed");
        // The second name is given while the new text is written.
        fs::write(&path, "one").expect("file");
        let link = |_| {
            fs::hard_link(&path, home.join("second")).expect("hard link");
            Ok(())
        };
        replace_after(&path, Some("one"), "two", 0o600, link).expect_err("two names");
        assert_eq!(fs::read_to_string(&path).expect("read"), "one");
        // As is a directory that is another one by then.
        fs::remove_file(home.join("second")).expect("removed");
        let swap = |_| {
            fs::rename(&home, root.path().join("moved")).expect("moved");
            fs::create_dir(&home).expect("another");
            fs::write(&path, "one").expect("file");
            Ok(())
        };
        replace_after(&path, Some("one"), "two", 0o600, swap).expect_err("another directory");
        assert_eq!(fs::read_to_string(&path).expect("read"), "one");
    }

    #[test]
    fn a_launcher_larch_did_not_write_is_not_its_own_whatever_it_says() {
        let root = tempfile::tempdir().expect("root");
        let (state, user_home) = (root.path().join("state"), root.path().join("home"));
        let launchers = Launchers {
            state: &state,
            user_home: &user_home,
        };
        let path = launchers.path("claude-one");
        private_directories(path.parent().expect("parent")).expect("directory");
        fs::write(&path, "text").expect("someone's");
        assert!(
            launchers
                .write("claude-one", "text")
                .expect("asked")
                .is_some()
        );
        assert!(launchers.remove("claude-one").expect("asked").is_some());
        assert_eq!(fs::read_to_string(&path).expect("read"), "text");

        fs::remove_file(&path).expect("removed");
        for text in ["text", "newer"] {
            assert_eq!(launchers.write("claude-one", text), Ok(None));
        }
        // Interrupted after the record and before the file.
        let mut record = launchers.record().expect("record");
        record.insert(
            "claude-one".to_owned(),
            format!("{} next", identity(Some("newer"))),
        );
        launchers.keep(&record).expect("kept");
        assert_eq!(launchers.write("claude-one", "last"), Ok(None));
        assert_eq!(launchers.remove("claude-one"), Ok(None));
        assert!(!path.exists());
    }

    #[test]
    fn an_edit_that_no_longer_reads_is_not_written() {
        let root = tempfile::tempdir().expect("root");
        let vendors = larch_core::account_vendors();
        let edit = |text: &str| {
            let text = text.to_owned();
            edit_document(root.path(), "", &vendors, |_| Ok(text), |_, _| Ok(()))
        };
        let refused = edit("[accounts.one]\nclaude = \"/a/../b\"\n").expect_err("invalid");
        assert!(refused.contains("would make it invalid"), "{refused}");
        assert!(!root.path().join(ACCOUNTS_FILE).exists());
        edit("[accounts.one]\nclaude = \"/a/b\"\n").expect("written");
    }
}
