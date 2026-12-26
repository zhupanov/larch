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
    accounts::{AccountDecision, AccountRoute, VendorHome},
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
const UNCONFIGURED: &str = "unconfigured";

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
        Self::of_epic(&run.epic())
    }

    /// The record of `epic`, by its normalized reference.
    ///
    /// # Errors
    /// As [`Self::of`].
    pub fn of_epic(epic: &str) -> Result<Self, String> {
        Self::under("epics", epic)
    }

    /// The record of the audit whose run directory is `run`.
    ///
    /// # Errors
    /// As [`Self::of`].
    pub fn of_audit(run: &Path) -> Result<Self, String> {
        Self::under("audits", &run.to_string_lossy())
    }

    fn under(kind: &str, name: &str) -> Result<Self, String> {
        let evidence = evidence_path(&bindings::env_os).ok_or("HOME is not set")?;
        let state = evidence.parent().ok_or("HOME is not set")?;
        Ok(Self::at(state.join(kind).join(digest(name))))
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
                Err(_) if !decision.is_managed() => return Ok(()),
                written => written?,
            },
            Some(kept) if kept == mine => {}
            Some(_) => return Err(ANOTHER_BEGAN.to_owned()),
        }
        if decision.is_managed() {
            Ok(())
        } else {
            self.bind_ordinary(decision)
        }
    }

    /// Hold an epic without configured accounts to each vendor's home and way
    /// to sign in. What can't be told, and a renewed login, change nothing.
    fn bind_ordinary(&self, decision: &AccountDecision) -> Result<(), String> {
        for (key, account) in &decision.vendors {
            let VendorHome::Ordinary(home) = &account.home else {
                continue;
            };
            let Ok(home) = fs::canonicalize(home) else {
                continue;
            };
            let home = digest(&home.to_string_lossy());
            let route = account.route.as_str();
            let unknown = AccountRoute::Unknown.as_str();
            let name = format!("ordinary-{key}");
            let kept = self.read(&name)?;
            let known = match kept.as_deref().and_then(|kept| kept.split_once(' ')) {
                Some((kept_home, kept_route)) => {
                    let another = kept_route != route && kept_route != unknown && route != unknown;
                    if kept_home != home || another {
                        return Err(ANOTHER_BEGAN.to_owned());
                    }
                    kept_route != unknown || route == unknown
                }
                None => false,
            };
            if !known {
                // As in `bind`, without a state directory nothing is kept.
                let _ = self.write(&name, &format!("{home} {route}"));
            }
        }
        Ok(())
    }

    /// Whether the epic's own account holds the conversation `id`. Without
    /// configured accounts one that was never recorded is the operator's.
    ///
    /// # Errors
    /// Returns when the record can't be read.
    pub fn holds(&self, id: &str) -> Result<bool, String> {
        Ok(match self.read(SELECTION)?.as_deref() {
            None => true,
            Some(_) if self.read(&conversation(id))?.is_some() => true,
            Some(UNCONFIGURED) => self.read(REPLACED)?.is_none(),
            Some(_) => false,
        })
    }

    /// Whether the epic works under configured accounts.
    pub fn is_managed(&self) -> bool {
        self.read(SELECTION)
            .is_ok_and(|kept| kept.is_some_and(|kept| kept != UNCONFIGURED))
    }

    /// Whether `owner`, as [`owner`] names it, holds the conversation `id`.
    ///
    /// # Errors
    /// Returns when the record can't be read.
    pub fn is_held_by(&self, id: &str, owner: &str) -> Result<bool, String> {
        Ok(self
            .read(&conversation(id))?
            .map_or(owner == UNCONFIGURED, |kept| kept == owner))
    }

    /// Record the conversation `id` as `owner`'s. Without configured accounts
    /// nothing is written: [`Self::is_held_by`] reads that as the operator's.
    ///
    /// # Errors
    /// Returns when it can't be recorded.
    pub fn keep_for(&self, id: &str, owner: &str) -> Result<(), String> {
        if owner == UNCONFIGURED {
            return Ok(());
        }
        self.write(&conversation(id), owner)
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
    /// it isn't shown to be the epic's account's, so a new one starts.
    ///
    /// # Errors
    /// Returns when that can't be told or recorded.
    pub fn retire_conversation(&self, step_dir: &Path, cli: Cli) -> Result<(), String> {
        let Some(id) = last_session(step_dir, cli) else {
            return Ok(());
        };
        if self.holds(&id)? {
            return Ok(());
        }
        set_conversation_aside(step_dir, cli, &id)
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
    /// CLI changed, or a call failed to sign in, since it was last asked. A
    /// login that no file shows, such as one in the Keychain, is always asked.
    ///
    /// # Errors
    /// Says why the login can't be used: an infrastructure stop.
    pub fn recheck(&self, accounts: &Decision, cli: Cli) -> Result<(), String> {
        if !accounts.as_ref().is_ok_and(AccountDecision::is_managed) {
            return Ok(());
        }
        let program = cli.program();
        let vendor = account_vendor(program);
        let path = bindings::env("PATH");
        let name = format!("asked-{}", vendor.key());
        // As it is before the question: a change while it is asked is another
        // question.
        let asked = evidence_scope(accounts, program, path.as_deref());
        let watched = vendor.credential_file(Path::new("")).is_some();
        if watched && !asked.is_empty() && self.read(&name)?.as_deref() == Some(asked.as_str()) {
            return Ok(());
        }
        ask(accounts, cli)
            .and_then(|admission| self.bind_identities(&admission))
            .map_err(|why| infrastructure_stop(&why, "Nothing was called"))?;
        self.write(&name, &asked)
    }
}

/// The refusal of a session of another account than the epic's.
const ANOTHER_BEGAN: &str = "this epic began under another account; go on from a session of that account, or, if the operator says to replace it, run `reviewers --run <run> --replace-account` first";

/// The line of a call that an account's login stops, and what follows from it.
pub fn infrastructure_stop(why: &str, done: &str) -> String {
    format!(
        "infrastructure: {why}. {done}; hand back `escalate: infra`, and make the same call again after the repair"
    )
}

/// What a login that failed during a call of `cli` stops the call with, when
/// the epic works under configured accounts.
pub fn login_stop(account: Option<&EpicAccount>, cli: Cli) -> Option<String> {
    let vendor = account_vendor(cli.program());
    account.filter(|account| account.is_managed()).map(|_| {
        infrastructure_stop(
            &format!(
                "account {} signed-out: {name} ended the call as not signed in; sign in to {name} in this account's own directory",
                vendor.key(),
                name = vendor.display_name()
            ),
            "Its usage is recorded and no attempt is spent",
        )
    })
}

/// Ask `cli`'s login by this process's account whether a call may start.
fn ask(accounts: &Decision, cli: Cli) -> Result<AccountAdmission, String> {
    let runtime = LarchRuntime::current_thread()
        .map_err(|_| "could not start the local runtime".to_owned())?;
    let admission = runtime.block_on(admit_accounts(
        &TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
        accounts,
        &[cli.program()],
        evidence_path(&bindings::env_os).as_deref(),
        &Cancellation::new(),
    ));
    let refused = admission.refused.values().next().cloned();
    refused.map_or(Ok(admission), Err)
}

/// Who holds a conversation `cli` starts now: the selected account and the
/// identity of its login, which is asked, with nothing that names either.
///
/// # Errors
/// Says why the login can't be used.
pub fn owner(accounts: &Decision, cli: Cli) -> Result<String, String> {
    let decision = accounts.as_ref().map_err(ToString::to_string)?;
    if !decision.is_managed() {
        return Ok(UNCONFIGURED.to_owned());
    }
    let admission = ask(accounts, cli)?;
    let identity = admission
        .identities
        .get(account_vendor(cli.program()).key())
        .map_or("", String::as_str);
    Ok(digest(&format!("{} {identity}", selection(decision))))
}

/// Mark `cli`'s session `id` in `step_dir` as another account's.
///
/// # Errors
/// Names the file that can't be written.
pub fn set_conversation_aside(step_dir: &Path, cli: Cli, id: &str) -> Result<(), String> {
    write_atomic(
        &step_dir.join(panel_sessions::lost_file(cli.as_str())),
        &format!("{id}\n{ANOTHER_ACCOUNT}\n"),
    )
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
        .map_or_else(|| UNCONFIGURED.to_owned(), digest)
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
    use larch_core::accounts::{AccountDecision, AccountRoute, VendorAccount, VendorHome};
    use std::{collections::BTreeMap, fs};

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the record takes a decision that may have failed"
    )]
    fn under(label: Option<&str>) -> Decision {
        Ok(AccountDecision {
            label: label.map(str::to_owned),
            ..AccountDecision::default()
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
        epic.keep_conversation(step.path(), Cli::Codex)
            .expect("keep");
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

    /// Without configured accounts, another home or way to sign in is another
    /// login; what can't be told, and the same again, are not.
    #[test]
    fn an_epic_without_accounts_goes_on_only_under_the_login_it_began_with() {
        let state = tempfile::tempdir().expect("state");
        let homes = tempfile::tempdir().expect("homes");
        let epic = EpicAccount::at(state.path().join("epic"));
        let ordinary = |home: &str, route| -> Decision {
            let home = homes.path().join(home);
            fs::create_dir_all(&home).expect("home");
            Ok(AccountDecision {
                vendors: BTreeMap::from([(
                    "codex",
                    VendorAccount {
                        home: VendorHome::Ordinary(home),
                        route,
                        reason: "a test",
                    },
                )]),
                ..AccountDecision::default()
            })
        };
        epic.bind(&ordinary("one", AccountRoute::Unknown))
            .expect("not signed in yet");
        epic.bind(&ordinary("one", AccountRoute::Login))
            .expect("signed in");
        for same in [AccountRoute::Login, AccountRoute::Unknown] {
            epic.bind(&ordinary("one", same)).expect("the same login");
        }
        for (home, route) in [
            ("two", AccountRoute::Login),
            ("two", AccountRoute::Unknown),
            ("one", AccountRoute::ApiKey),
        ] {
            let why = epic.bind(&ordinary(home, route)).expect_err("another");
            assert!(why.contains("--replace-account"), "{why}");
        }
        epic.replace(&ordinary("two", AccountRoute::Login))
            .expect("the operator");
        epic.bind(&ordinary("two", AccountRoute::Login))
            .expect("replaced");
        epic.bind(&ordinary("one", AccountRoute::Login))
            .expect_err("the earlier");
        let kept = fs::read_to_string(state.path().join("epic/ordinary-codex")).expect("record");
        assert!(!kept.contains("two"), "{kept}");
    }
}
