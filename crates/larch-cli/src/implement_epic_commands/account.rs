//! The account an epic works under (#9834).
//!
//! The first session's selection, the identity behind each login and the
//! conversations held under them are kept in the operator's private state
//! directory, apart from the run directory and the forge. So a later session
//! of the epic is held to them too, and nothing of an account is published.

use super::{Run, bindings, write_atomic};
use larch_adapters::{
    NoopProcessObserver, TokioProcessRunner,
    account_health::{AccountAdmission, admit_accounts, evidence_path},
    accounts::{AccountError, evidence_scope},
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    account_vendor,
    accounts::AccountDecision,
    hex_lower,
    implement_epic::{panel_pins::Cli, panel_sessions},
};
use sha2::{Digest as _, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

type Decision = Result<AccountDecision, AccountError>;

/// The mark of a session that another account's login holds, on the second
/// line of the CLI's lost-session file.
pub const ANOTHER_ACCOUNT: &str = "another account";

const SELECTION: &str = "selection";
const REPLACED: &str = "replaced";

/// An epic's private account record: one small file per fact, so that calls
/// of several steps at once never write over each other.
pub struct EpicAccount {
    directory: PathBuf,
}

fn digest(text: &str) -> String {
    hex_lower(&Sha256::digest(text))
}

fn failed(error: &io::Error) -> String {
    format!(
        "larch's private account record of this epic can't be used: {}",
        error.kind()
    )
}

impl EpicAccount {
    /// The record of `run`'s epic.
    ///
    /// # Errors
    /// Says that the operator's state directory is unknown.
    pub fn of(run: &Run) -> Result<Self, String> {
        let evidence = evidence_path(&bindings::env_os).ok_or("HOME is not set")?;
        let state = evidence.parent().ok_or("HOME is not set")?;
        Ok(Self::at(state.join("epics").join(digest(&run.epic()))))
    }

    pub const fn at(directory: PathBuf) -> Self {
        Self { directory }
    }

    fn read(&self, name: &str) -> Result<Option<String>, String> {
        match fs::read_to_string(self.directory.join(name)) {
            Ok(text) => Ok(Some(text.trim().to_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(failed(&error)),
        }
    }

    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt as _;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)
            .map_err(|error| failed(&error))?;
        write_atomic(&self.directory.join(name), &format!("{text}\n"))
    }

    /// Hold the epic to the account it began under: the first call records
    /// it, and each later one must have the same.
    ///
    /// # Errors
    /// Refuses another account than the epic's, or a record that can't be kept.
    pub fn bind(&self, accounts: &Decision) -> Result<(), String> {
        let decision = accounts.as_ref().map_err(ToString::to_string)?;
        let mine = selection(decision);
        match self.read(SELECTION)? {
            None => match self.write(SELECTION, &mine) {
                // Ordinary operation needs no state directory.
                Err(_) if !decision.is_managed() => Ok(()),
                written => written,
            },
            Some(kept) if kept == mine => Ok(()),
            Some(_) => Err("this epic began under another account; go on from a session of that account, or, if the operator says to replace it, run `reviewers --run <run> --replace-account` first".to_owned()),
        }
    }

    /// Hold each login to the identity the epic first used it by.
    ///
    /// # Errors
    /// Names a vendor signed in as someone else, or a record that can't be
    /// kept.
    pub fn bind_identities(&self, admission: &AccountAdmission) -> Result<(), String> {
        for (key, identity) in &admission.identities {
            let name = format!("identity-{key}");
            match self.read(&name)? {
                None => self.write(&name, identity)?,
                Some(kept) if kept == *identity => {}
                Some(_) => {
                    return Err(format!(
                        "account {key} identity-mismatch: this epic used {key} as someone else; sign in as the same user and workspace, or, if the operator says to replace it, run `reviewers --run <run> --replace-account`"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Put this process's account in the epic's place for the earlier one, by
    /// the operator's word. No conversation of the earlier one goes on.
    ///
    /// # Errors
    /// As [`Self::bind`].
    pub fn replace(&self, accounts: &Decision) -> Result<(), String> {
        let decision = accounts.as_ref().map_err(ToString::to_string)?;
        // First, so that a replacement cut short resumes no conversation.
        self.write(REPLACED, "")?;
        for entry in fs::read_dir(&self.directory).map_err(|error| failed(&error))? {
            let entry = entry.map_err(|error| failed(&error))?;
            if entry.file_name() != REPLACED {
                fs::remove_file(entry.path()).map_err(|error| failed(&error))?;
            }
        }
        self.write(SELECTION, &selection(decision))
    }

    /// Before a call of `cli` in `step_dir`: set the CLI's session aside when
    /// an account the epic no longer has holds it, so a new one starts.
    ///
    /// # Errors
    /// Returns when that can't be told or recorded.
    pub fn retire_conversation(&self, step_dir: &Path, cli: Cli) -> Result<(), String> {
        if self.read(REPLACED)?.is_none() {
            return Ok(());
        }
        let Some(id) = last_session(step_dir, cli) else {
            return Ok(());
        };
        if self.read(&conversation(&id))?.is_some() {
            return Ok(());
        }
        write_atomic(
            &step_dir.join(panel_sessions::lost_file(cli.as_str())),
            &format!("{id}\n{ANOTHER_ACCOUNT}\n"),
        )
    }

    /// After a call: record the session it left as this account's.
    ///
    /// # Errors
    /// Returns when it can't be recorded.
    pub fn keep_conversation(&self, step_dir: &Path, cli: Cli) -> Result<(), String> {
        let Some(id) = last_session(step_dir, cli) else {
            return Ok(());
        };
        if self.read(SELECTION)?.is_none() || held_by_another(step_dir, cli.as_str(), &id) {
            return Ok(());
        }
        self.write(&conversation(&id), "")
    }

    /// Ask a managed login again before a call when its credential or its
    /// CLI changed, or a call failed to sign in, since it was last asked.
    ///
    /// # Errors
    /// Says why the login can't be used: an infrastructure stop.
    pub fn recheck(&self, accounts: &Decision, cli: Cli) -> Result<(), String> {
        if !accounts.as_ref().is_ok_and(AccountDecision::is_managed) {
            return Ok(());
        }
        let program = cli.program();
        let path = bindings::env("PATH");
        let name = format!("asked-{}", account_vendor(program).key());
        let scope = || evidence_scope(accounts, program, path.as_deref());
        let asked = scope();
        if !asked.is_empty() && self.read(&name)?.as_deref() == Some(asked.as_str()) {
            return Ok(());
        }
        let runtime = LarchRuntime::current_thread()
            .map_err(|_| "could not start the local runtime".to_owned())?;
        let admission = runtime.block_on(admit_accounts(
            &TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            accounts,
            &[program],
            evidence_path(&bindings::env_os).as_deref(),
            &Cancellation::new(),
        ));
        admission
            .refused
            .into_values()
            .next()
            .map_or(Ok(()), Err)
            .and_then(|()| self.bind_identities(&AccountAdmission {
                refused: std::collections::BTreeMap::new(),
                ..admission
            }))
            .map_err(|why| {
                format!("infrastructure: {why}. Nothing was called; hand back `escalate: infra`, and make the same call again after the repair")
            })?;
        self.write(&name, &scope())
    }
}

/// Whether `file`'s lost-session mark says another account holds `id`.
pub fn held_by_another(step_dir: &Path, cli: &str, id: &str) -> bool {
    fs::read_to_string(step_dir.join(panel_sessions::lost_file(cli))).is_ok_and(|text| {
        let mut lines = text.lines();
        lines.next() == Some(id) && lines.next() == Some(ANOTHER_ACCOUNT)
    })
}

fn selection(decision: &AccountDecision) -> String {
    decision
        .label
        .as_deref()
        .map_or_else(|| "unconfigured".to_owned(), digest)
}

fn conversation(id: &str) -> String {
    format!("conversation-{}", digest(id))
}

fn last_session(step_dir: &Path, cli: Cli) -> Option<String> {
    let names = super::file_names(step_dir);
    let file = panel_sessions::last_session_file(cli.as_str(), names.iter().map(String::as_str))?;
    let text = fs::read_to_string(step_dir.join(&file)).ok()?;
    panel_sessions::session_id(&file, &text).ok()
}

#[cfg(test)]
mod tests {
    use super::{AccountAdmission, Cli, Decision, EpicAccount, held_by_another};
    use larch_core::accounts::AccountDecision;
    use std::{collections::BTreeMap, fs};

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the record takes a decision that may have failed"
    )]
    fn under(label: Option<&str>) -> Decision {
        Ok(AccountDecision {
            label: label.map(str::to_owned),
            host_setting: None,
            vendors: BTreeMap::new(),
        })
    }

    #[test]
    fn an_epic_goes_on_only_under_the_account_and_identity_it_began_with() {
        let state = tempfile::tempdir().expect("state");
        let epic = EpicAccount::at(state.path().join("epic"));
        epic.bind(&under(Some("work"))).expect("the first call");
        epic.bind(&under(Some("work"))).expect("the same account");
        epic.bind(&under(Some("home")))
            .expect_err("another account");
        epic.bind(&under(None)).expect_err("no account");
        let kept = fs::read_to_string(state.path().join("epic/selection")).expect("record");
        assert!(!kept.contains("work"));

        let signed_in = |identity: &str| AccountAdmission {
            identities: BTreeMap::from([("codex", identity.to_owned())]),
            ..AccountAdmission::default()
        };
        epic.bind_identities(&signed_in("one")).expect("first");
        epic.bind_identities(&signed_in("one")).expect("repaired");
        epic.bind_identities(&signed_in("two")).expect_err("else");
        epic.replace(&under(Some("home"))).expect("the operator");
        epic.bind(&under(Some("home"))).expect("replaced");
        epic.bind_identities(&signed_in("two")).expect("replaced");
        epic.bind(&under(Some("work"))).expect_err("the earlier");
    }

    #[test]
    fn a_replaced_account_leaves_its_conversations_behind() {
        let state = tempfile::tempdir().expect("state");
        let step = tempfile::tempdir().expect("step");
        let epic = EpicAccount::at(state.path().join("epic"));
        let (old, new) = (
            "0198a5e4-0000-7000-8000-000000000001",
            "0198a5e4-0000-7000-8000-000000000002",
        );
        let session = |number: u32, id: &str| {
            let file = larch_core::implement_epic::panel_sessions::session_file("codex", number);
            fs::write(step.path().join(file), format!("{id}\n")).expect("session");
        };
        let retired = |id: &str| {
            epic.retire_conversation(step.path(), Cli::Codex)
                .expect("retire");
            held_by_another(step.path(), "codex", id)
        };
        epic.bind(&under(Some("work"))).expect("bind");
        session(0, old);
        assert!(!retired(old));
        epic.replace(&under(Some("home"))).expect("replace");
        assert!(retired(old));
        // A call that made no session claims none.
        epic.keep_conversation(step.path(), Cli::Codex)
            .expect("keep");
        assert!(retired(old));
        session(2, new);
        epic.keep_conversation(step.path(), Cli::Codex)
            .expect("keep");
        assert!(!retired(new));
    }
}
