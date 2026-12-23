//! Protocol 2's per-machine bindings of sessions to transcripts (#9150).
//!
//! One file per session, named by the session's key, under
//! `$XDG_STATE_HOME/larch/implement-epic/bindings/` (when `XDG_STATE_HOME`
//! is set and absolute) or `$HOME/.local/state/larch/implement-epic/bindings/`:
//! outside any scratch directory, and kept after the run. A binding's
//! transcript path is checked where it is used, never trusted as written.

use super::write_atomic;
use larch_core::implement_epic::{
    bindings::{Binding, add_agents, binding_answers, parse_binding, render_binding},
    is_token,
    settings::ENV_PREFIX,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

thread_local! {
    static TEST_ENV: std::cell::RefCell<Option<BTreeMap<String, String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Read this thread's environment from `values` alone, or the process's
/// again with `None`.
#[cfg(test)]
pub fn set_test_env(values: Option<BTreeMap<String, String>>) {
    TEST_ENV.with(|slot| *slot.borrow_mut() = values);
}

/// Set one variable of this thread's test environment.
#[cfg(test)]
pub fn set_test_var(name: &str, value: &str) {
    TEST_ENV.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(BTreeMap::new)
            .insert(name.to_owned(), value.to_owned());
    });
}

/// An environment variable the transcript and binding rules read, and the
/// lookup every `implement-epic` setting goes through, those of
/// [`super::Run::settings`] included.
#[must_use]
pub fn env(name: &str) -> Option<String> {
    TEST_ENV
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|values| values.get(name).cloned())
        })
        .unwrap_or_else(|| from_process(name, || std::env::var(name).ok()))
}

/// [`env`] for a value that need not be UTF-8.
#[must_use]
pub fn env_os(name: &str) -> Option<std::ffi::OsString> {
    TEST_ENV
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|values| values.get(name).map(std::ffi::OsString::from))
        })
        .unwrap_or_else(|| from_process(name, || std::env::var_os(name)))
}

/// `read`'s value of `name` from the process environment. Unit tests share
/// one process with the operator's environment (#9374), so under test an
/// `implement-epic` setting is never read from it: a test that needs one
/// sets it with [`set_test_var`]. Nor is the installed larch's root, which
/// `scripts/larch.sh` exports to every job it starts: a test run as such a
/// job read the installed version where it expected none (#9491).
pub(super) fn from_process<T>(name: &str, read: impl FnOnce() -> Option<T>) -> Option<T> {
    if cfg!(test) && (name.starts_with(ENV_PREFIX) || name == "CLAUDE_PLUGIN_ROOT") {
        return None;
    }
    read()
}

/// The bgjob registry root, as bgjob finds it, from [`env_os`]: a test
/// thread's `LARCH_BGJOB_REGISTRY_ROOT` or `HOME`, else the process's.
#[must_use]
pub fn bgjob_registry_root() -> PathBuf {
    larch_core::registry_root_path(env_os(larch_core::ENV_BGJOB_REGISTRY_ROOT), env_os("HOME"))
}

/// larch's `implement-epic` state directory on this machine:
/// `$XDG_STATE_HOME/larch/implement-epic` when `XDG_STATE_HOME` is set and
/// absolute, else `$HOME/.local/state/larch/implement-epic`.
///
/// # Errors
/// Fails when neither an absolute `XDG_STATE_HOME` nor `HOME` is set.
pub fn state_dir() -> Result<PathBuf, String> {
    if let Some(dir) = env("XDG_STATE_HOME").filter(|dir| Path::new(dir).is_absolute()) {
        return Ok(Path::new(&dir).join("larch/implement-epic"));
    }
    let home = env("HOME")
        .filter(|home| !home.is_empty())
        .ok_or_else(|| "HOME is unset".to_owned())?;
    Ok(Path::new(&home).join(".local/state/larch/implement-epic"))
}

/// The directory binding files live in.
///
/// # Errors
/// As [`state_dir`].
pub fn bindings_dir() -> Result<PathBuf, String> {
    Ok(state_dir()?.join("bindings"))
}

fn binding_path(session: &str) -> Result<PathBuf, String> {
    if !is_token(session) {
        return Err(format!("`{session}` is no session key"));
    }
    Ok(bindings_dir()?.join(session))
}

/// Write a session's binding atomically.
///
/// # Errors
/// Fails on a malformed session key or a file error.
pub fn write_binding(binding: &Binding) -> Result<PathBuf, String> {
    let path = binding_path(&binding.session)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    write_atomic(&path, &render_binding(binding))?;
    Ok(path)
}

/// The binding of session `session` of `epic`, or none when there is no
/// file, or its file names another epic or another session.
///
/// # Errors
/// Fails on a malformed session key, an unreadable file, or a malformed binding.
pub fn read_binding(session: &str, epic: &str) -> Result<Option<Binding>, String> {
    let path = binding_path(session)?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let binding = parse_binding(&text).map_err(|why| format!("{}: {why}", path.display()))?;
    Ok(binding_answers(&binding, session, epic).then_some(binding))
}

/// Add the agents the session's binding doesn't list yet. Nothing is written
/// when the session has no binding.
///
/// # Errors
/// Fails on a malformed binding or a file error.
pub fn record_agents<'a>(
    session: &str,
    epic: &str,
    agents: impl IntoIterator<Item = &'a str>,
) -> Result<(), String> {
    let Some(mut binding) = read_binding(session, epic)? else {
        return Ok(());
    };
    if add_agents(&mut binding, agents) {
        write_binding(&binding)?;
    }
    Ok(())
}
