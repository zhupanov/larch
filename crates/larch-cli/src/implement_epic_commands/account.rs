//! The account an epic works under (#9834).
//!
//! The first session's selection, the identity behind each login and the
//! conversations held under them are kept in the operator's private state
//! directory, apart from the run directory and the forge. So a later session
//! of the epic is held to them too, and nothing of an account is published.

use super::programs::programs;
use super::{
    Run, bindings,
    ledger::remove_file,
    locks::{LoopHolder, Processes, SystemProcesses, loop_holder, loop_line},
    write_atomic,
};
use crate::child_process::ShutdownScope;
use larch_adapters::{
    account_health::{
        AccountAdmission, admit_accounts, evidence_path, identity_holders, lock_accounts,
    },
    accounts::{AccountError, evidence_scope},
    runtime::LarchRuntime,
    vendor_auth::ProbeUpdateLock,
};
use larch_core::{
    account_vendor, account_vendors,
    accounts::{
        AccountDecision, AccountKind, AccountRole, AccountRoute, VendorAccount, VendorHome,
    },
    hex_lower,
    implement_epic::{panel_pins::Cli, panel_sessions},
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

type Decision = Result<AccountDecision, AccountError>;

/// One fact of a record: its file's name and text.
type Fact = (String, String);

/// One fact a start wrote, and what the record had in its place.
pub struct Change {
    name: String,
    written: String,
    before: Option<String>,
}

/// The mark of a session that another account's login holds, on the second
/// line of the CLI's lost-session file.
pub const ANOTHER_ACCOUNT: &str = "another account";

const EPICS: &str = "epics";
const AUDITS: &str = "audits";
/// Before the process that calls a reviewer of an audit, in the name of the
/// fact that says so.
const RUNNING: &str = "running-";
const SELECTION: &str = "selection";
/// Names the fact whether the work is a private or a corporate account's. It
/// stays, also when another account takes the earlier one's place.
const KIND: &str = "type";
/// Names the fact that the epic began under the account it is held to. A
/// replacement takes it away, and a record of before there were types has none.
const NEVER_REPLACED: &str = "never-replaced";
/// The identities confirmed for the accounts, in larch's state directory.
const EVIDENCE: &str = "accounts.json";
/// Names the lock that the epic's loop holds while it runs.
const LOOP: &str = "loop";
const UNCONFIGURED: &str = "unconfigured";

/// An epic's private account record: one small file per fact, so that calls
/// of several steps at once never write over each other.
pub struct EpicAccount {
    directory: PathBuf,
}

/// What is known of the type of the account that work began under.
enum Began {
    /// It began under no account, or not yet.
    Free,
    Under(AccountKind),
    /// Under an account of which nothing tells the type any more.
    Untold,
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
        Self::under(EPICS, epic)
    }

    /// The record of the audit whose run directory is `run`.
    ///
    /// # Errors
    /// As [`Self::of`].
    pub fn of_audit(run: &Path) -> Result<Self, String> {
        // One audit by any spelling of its directory.
        let run = fs::canonicalize(run).unwrap_or_else(|_| run.to_path_buf());
        Self::under(AUDITS, &run.to_string_lossy())
    }

    fn under(kind: &str, name: &str) -> Result<Self, String> {
        let evidence = evidence_path(&bindings::env_os).ok_or("HOME is not set")?;
        let state = evidence.parent().ok_or("HOME is not set")?;
        Ok(Self::at(state.join(kind).join(digest(name))))
    }

    pub const fn at(directory: PathBuf) -> Self {
        Self { directory }
    }

    /// Say that this process works under the account of `accounts`, until the
    /// guard is dropped. Without configured accounts there is nothing to say.
    /// The record is a private or a corporate account's from then on.
    ///
    /// # Errors
    /// Refuses an account of the other type, or returns when it can't be
    /// recorded.
    pub fn running(&self, accounts: &Decision) -> Result<Option<Running>, String> {
        let decision = accounts.as_ref().map_err(ToString::to_string)?;
        if !decision.is_managed() {
            self.unbound_kind(decision)?;
            return Ok(None);
        }
        let _lock = self.lock()?;
        self.keep_kind(decision)?;
        let processes = SystemProcesses::new();
        for (path, line) in self.runners()? {
            // What a killed call left.
            if !is_live(&line, &processes) {
                remove_file(&path)?;
            }
        }
        let own = std::process::id();
        let birth = processes.birth(own);
        let mark = selection(decision);
        let line = loop_line(own, birth.as_deref(), &self.directory, &mark)?;
        let name = format!("{RUNNING}{own}");
        self.write(&name, line.trim_end())?;
        Ok(Some(Running(self.directory.join(name))))
    }

    /// Hold the lock of the accounts, so that a setup sees what is recorded
    /// under it, or has changed the account before.
    fn lock(&self) -> Result<ProbeUpdateLock, String> {
        let state = self.directory.parent().and_then(Path::parent);
        let state = state.ok_or("larch's state has no directory")?;
        lock_accounts(state)
    }

    /// The facts that hold the epic to its account: all but the loop's lock
    /// and the processes at work, which say nothing of the account.
    fn facts(&self) -> Result<BTreeMap<String, String>, String> {
        let entries = match fs::read_dir(&self.directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            entries => entries.map_err(|error| failed(&error))?,
        };
        let mut facts = BTreeMap::new();
        for entry in entries {
            let entry = entry.map_err(|error| failed(&error))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != LOOP
                && !name.starts_with(RUNNING)
                && let Some(text) = self.read(&name)?
            {
                facts.insert(name, text);
            }
        }
        Ok(facts)
    }

    /// Whether this record is still to be put at `now`, the record of the
    /// epic's reference since its repository has another name (#10130). With
    /// `begun`, an earlier call may have put it there.
    ///
    /// # Errors
    /// Refuses a record at `now` that is not this very one.
    pub fn moves_to(&self, now: &Self, begun: bool) -> Result<bool, String> {
        let (own, there) = (self.facts()?, now.facts()?);
        let moved = begun && own.is_empty();
        if there.is_empty() || there == own || moved {
            return Ok(!own.is_empty());
        }
        Err("larch's private account record of the epic's new reference is another one than that of the old: this run would go on under an account it did not begin with".to_owned())
    }

    /// Put this record at `now`, as [`Self::moves_to`] allows.
    ///
    /// # Errors
    /// As [`Self::moves_to`], or a record that can't be written.
    pub fn relocate(&self, now: &Self) -> Result<(), String> {
        let _lock = self.lock()?;
        if !self.moves_to(now, true)? {
            return Ok(());
        }
        // What is there is this record again, or holds no account.
        match fs::remove_dir_all(&now.directory) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(failed(&error)),
            _ => {}
        }
        fs::rename(&self.directory, &now.directory).map_err(|error| failed(&error))
    }

    /// The facts of [`Self::running`]: each one's file and line.
    fn runners(&self) -> Result<Vec<(PathBuf, String)>, String> {
        let entries = match fs::read_dir(&self.directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.map_err(|error| failed(&error))?,
        };
        let mut runners = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| failed(&error))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            // One that ended meanwhile is none.
            if name.starts_with(RUNNING)
                && let Some(line) = self.read(&name)?
            {
                runners.push((entry.path(), line));
            }
        }
        Ok(runners)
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
        self.keep(|| self.unbound(accounts))
    }

    /// Refuse what [`Self::bind`] refuses, and record nothing.
    ///
    /// # Errors
    /// As [`Self::bind`].
    pub fn check(&self, accounts: &Decision) -> Result<(), String> {
        self.unbound(accounts).map(drop)
    }

    /// [`Self::bind`] and [`Self::bind_identities`] for a start that may still
    /// fail, with the `lock` of its loop. `accounts` is asked once the accounts
    /// are locked, so that a pairing that was replaced before is refused. Each
    /// fact is in `changes` before it is written, so that [`Self::undo`] also
    /// finds what a failure among them left.
    ///
    /// # Errors
    /// As [`Self::bind`] and [`Self::bind_identities`].
    pub fn bind_start(
        &self,
        accounts: impl FnOnce() -> Decision,
        admission: &AccountAdmission,
        lock: &Path,
        changes: &mut Vec<Change>,
    ) -> Result<(), String> {
        let _lock = self.lock()?;
        let mut lacking = self.unbound(&accounts())?;
        lacking.extend(self.unbound_identities(admission)?);
        let lock = lock.to_string_lossy().into_owned();
        if self.read(LOOP)?.as_ref() != Some(&lock) {
            lacking.push((LOOP.to_owned(), lock));
        }
        for (name, written) in lacking {
            changes.push(Change {
                before: self.read(&name)?,
                name: name.clone(),
                written: written.clone(),
            });
            self.write(&name, &written)?;
        }
        Ok(())
    }

    /// Put back what a failed start's `changes` replaced and remove what they
    /// added. A fact that is no longer the start's own stays.
    ///
    /// # Errors
    /// Returns the first fact's failure, once each was tried.
    pub fn undo(&self, changes: Vec<Change>) -> Result<(), String> {
        let mut undone = Ok(());
        for change in changes.into_iter().rev() {
            let one = self.read(&change.name).and_then(|now| {
                if now.as_ref() != Some(&change.written) {
                    return Ok(());
                }
                change.before.as_ref().map_or_else(
                    || remove_file(&self.directory.join(&change.name)),
                    |before| self.write(&change.name, before),
                )
            });
            undone = undone.and(one);
        }
        undone
    }

    /// Record the facts `lacking` names. It is asked again under the accounts'
    /// lock, so that of two first calls at once the later one is held to what
    /// the earlier one recorded.
    fn keep(&self, lacking: impl Fn() -> Result<Vec<Fact>, String>) -> Result<(), String> {
        if lacking()?.is_empty() {
            return Ok(());
        }
        let _lock = self.lock()?;
        lacking()?
            .into_iter()
            .try_for_each(|(name, text)| self.write(&name, &text))
    }

    /// What the record of `accounts` lacks yet, once nothing in it is another
    /// account's.
    fn unbound(&self, accounts: &Decision) -> Result<Vec<Fact>, String> {
        let decision = accounts.as_ref().map_err(ToString::to_string)?;
        let mine = selection(decision);
        let mut lacking = Vec::new();
        match self.read(SELECTION)? {
            None => {
                if decision.is_managed() {
                    lacking.push((NEVER_REPLACED.to_owned(), "yes".to_owned()));
                }
                lacking.push((SELECTION.to_owned(), mine));
            }
            Some(kept) if kept == mine => {}
            Some(_) => {
                self.require_kind(decision)?;
                return Err(ANOTHER_BEGAN.to_owned());
            }
        }
        lacking.extend(self.unbound_kind(decision)?);
        if !decision.is_managed() {
            lacking.extend(self.unbound_ordinary(decision)?);
        }
        Ok(lacking)
    }

    /// The type of `decision`'s account, where the record has none yet. A
    /// record of before there were types gets one only once it is shown to be
    /// that account's: its name alone may be another account's by now.
    fn unbound_kind(&self, decision: &AccountDecision) -> Result<Vec<Fact>, String> {
        match (self.read(KIND)?, decision.kind) {
            (None, Some(kind)) => match self.began(decision)? {
                Began::Under(began) if began != kind => Err(ANOTHER_KIND.to_owned()),
                Began::Untold => Ok(Vec::new()),
                _ => Ok(vec![(KIND.to_owned(), kind.as_str().to_owned())]),
            },
            (None, None) => Ok(Vec::new()),
            (Some(kept), Some(kind)) if kept == kind.as_str() => Ok(Vec::new()),
            (Some(_), _) => Err(ANOTHER_KIND.to_owned()),
        }
    }

    /// Refuse an account that isn't shown to be of the type the epic began
    /// under. One that began without accounts has no type.
    fn require_kind(&self, decision: &AccountDecision) -> Result<(), String> {
        match self.began(decision)? {
            Began::Free => Ok(()),
            Began::Untold => Err(UNTOLD_KIND.to_owned()),
            Began::Under(kind) if Some(kind) == decision.kind => Ok(()),
            Began::Under(_) => Err(ANOTHER_KIND.to_owned()),
        }
    }

    /// What is known of the type the work began under. A record of before
    /// there were types has the digest of its account's name, which another
    /// account can have since, and those of its logins' identities.
    fn began(&self, decision: &AccountDecision) -> Result<Began, String> {
        if let Some(kept) = self.read(KIND)? {
            return Ok(AccountKind::named(&kept).map_or(Began::Untold, Began::Under));
        }
        let Some(selected) = self.read(SELECTION)?.filter(|kept| kept != UNCONFIGURED) else {
            return Ok(Began::Free);
        };
        // These two names said what an account was.
        let named = AccountKind::ALL.into_iter();
        if let Some(kind) = named
            .into_iter()
            .find(|kind| digest(kind.as_str()) == selected)
        {
            return Ok(Began::Under(kind));
        }
        let state = self.directory.parent().and_then(Path::parent);
        let evidence = state
            .ok_or("larch's state has no directory")?
            .join(EVIDENCE);
        let mut kinds = Vec::new();
        for vendor in account_vendors() {
            let Some(identity) = self.read(&format!("identity-{}", vendor.key()))? else {
                continue;
            };
            let holders = identity_holders(&evidence, vendor.key(), &identity)?;
            kinds.extend(holders.iter().filter_map(|label| decision.kinds.get(label)));
        }
        kinds.sort_unstable();
        kinds.dedup();
        Ok(match kinds[..] {
            [kind] => Began::Under(kind),
            _ => Began::Untold,
        })
    }

    /// Hold this record of an audit to the type of this process's account, and
    /// refuse to audit `epic` where that one began under the other type.
    /// Where no account can be selected nothing is recorded: no reviewer is
    /// called then.
    ///
    /// # Errors
    /// Refuses the other type, or returns when it can't be recorded.
    pub fn begin_audit(&self, accounts: &Decision, epic: &Self) -> Result<(), String> {
        let Ok(decision) = accounts else {
            return Ok(());
        };
        self.keep(|| {
            if matches!(epic.began(decision)?, Began::Under(kind) if Some(kind) != decision.kind) {
                return Err(ANOTHER_KIND.to_owned());
            }
            self.unbound_kind(decision)
        })
    }

    /// Record the type of `decision`'s account where there is none yet.
    fn keep_kind(&self, decision: &AccountDecision) -> Result<(), String> {
        let mut lacking = self.unbound_kind(decision)?.into_iter();
        lacking.try_for_each(|(name, text)| self.write(&name, &text))
    }

    /// Hold an epic without configured accounts to each vendor's home and way
    /// to sign in. A way that can't be told, and a renewed login, change
    /// nothing.
    fn unbound_ordinary(&self, decision: &AccountDecision) -> Result<Vec<Fact>, String> {
        let mut lacking = Vec::new();
        for (key, account) in &decision.vendors {
            let Some((home, route)) = ordinary_login(account)? else {
                continue;
            };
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
                lacking.push((name, format!("{home} {route}")));
            }
        }
        Ok(lacking)
    }

    /// Whether the epic's own account is recorded to hold the conversation
    /// `id`.
    ///
    /// # Errors
    /// Returns when the record can't be read.
    pub fn holds(&self, id: &str) -> Result<bool, String> {
        Ok(self.read(&conversation(id))?.is_some())
    }

    /// Whether the epic works under configured accounts.
    pub fn is_managed(&self) -> bool {
        self.read(SELECTION)
            .is_ok_and(|kept| kept.is_some_and(|kept| kept != UNCONFIGURED))
    }

    /// Whether `owner`, as [`owner`] names it, is recorded to hold the
    /// conversation `id`.
    ///
    /// # Errors
    /// Returns when the record can't be read.
    pub fn is_held_by(&self, id: &str, owner: &str) -> Result<bool, String> {
        Ok(self.read(&conversation(id))?.as_deref() == Some(owner))
    }

    /// Record the conversation `id` as `owner`'s.
    ///
    /// # Errors
    /// Returns when it can't be recorded.
    pub fn keep_for(&self, id: &str, owner: &str) -> Result<(), String> {
        self.write(&conversation(id), owner)
    }

    /// Hold each login to the identity the epic first used it by.
    ///
    /// # Errors
    /// Names a vendor signed in as someone else, or a record that can't be
    /// kept.
    pub fn bind_identities(&self, admission: &AccountAdmission) -> Result<(), String> {
        self.keep(|| self.unbound_identities(admission))
    }

    /// Refuse what [`Self::bind_identities`] refuses, and record nothing.
    ///
    /// # Errors
    /// As [`Self::bind_identities`].
    pub fn check_identities(&self, admission: &AccountAdmission) -> Result<(), String> {
        self.unbound_identities(admission).map(drop)
    }

    fn unbound_identities(&self, admission: &AccountAdmission) -> Result<Vec<Fact>, String> {
        let mut lacking = Vec::new();
        for (key, identity) in &admission.identities {
            let name = format!("identity-{key}");
            match self.read(&name)? {
                None => lacking.push((name, identity.clone())),
                Some(kept) if kept == *identity => {}
                Some(_) => {
                    return Err(format!(
                        "account {key} identity-mismatch: this epic used {key} as someone else; sign in as the same user and workspace, or, if the operator says to replace it, run `reviewers --run <run> --replace-account`"
                    ));
                }
            }
        }
        Ok(lacking)
    }

    /// Refuse a replacement by an account of the other type, and change nothing.
    ///
    /// # Errors
    /// As [`Self::replace`].
    pub fn may_replace(&self, accounts: &Decision) -> Result<(), String> {
        self.require_kind(accounts.as_ref().map_err(ToString::to_string)?)
    }

    /// Put this process's account in the epic's place for the earlier one, by
    /// the operator's word. No conversation of the earlier one goes on, and an
    /// account of the other type is never put there.
    ///
    /// # Errors
    /// As [`Self::bind`], and refuses an account of the other type.
    pub fn replace(&self, accounts: &Decision) -> Result<(), String> {
        let decision = accounts.as_ref().map_err(ToString::to_string)?;
        let _lock = self.lock()?;
        self.require_kind(decision)?;
        // Before what shows the type of an older record goes.
        if let Some(kind) = decision
            .kind
            .filter(|_| !self.directory.join(KIND).exists())
        {
            self.write(KIND, kind.as_str())?;
        }
        // The selection last, so that a replacement cut short still refuses
        // the new account.
        match fs::read_dir(&self.directory) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(|error| failed(&error))?;
                    if ![SELECTION, KIND, LOOP]
                        .iter()
                        .any(|kept| entry.file_name() == *kept)
                    {
                        fs::remove_file(entry.path()).map_err(|error| failed(&error))?;
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(&error)),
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

    /// Record the conversation `id`, which a call under this account had, as
    /// the account's.
    ///
    /// # Errors
    /// Returns when it can't be recorded.
    pub fn keep_conversation(&self, id: &str) -> Result<(), String> {
        self.write(&conversation(id), "")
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

/// The refusal of a session whose account is of another type than the one the
/// work began under. Nothing lifts it.
const ANOTHER_KIND: &str = "this work began under an account of another type, private or corporate, and larch never mixes them; go on from a session of an account of the type it began under";

/// The refusal where the type of the account the work began under can't be told.
const UNTOLD_KIND: &str = "larch can't tell whether this epic began under a private or a corporate account, since that account is no longer in ~/.config/larch/larch.toml; add it there again with the logins it had, then replace it";

/// How the line begins of a call that an account's login stops.
pub const INFRASTRUCTURE: &str = "infrastructure: ";

/// The line of a call that an account's login stops, and what follows from it.
pub fn infrastructure_stop(why: &str, done: &str) -> String {
    format!(
        "{INFRASTRUCTURE}{why}. {done}; hand back `escalate: infra`, and make the same call again after the repair"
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
        &programs(),
        accounts,
        &[cli.program()],
        evidence_path(&bindings::env_os).as_deref(),
        ShutdownScope::enter().cancellation(),
    ));
    let refused = admission.refused.values().next().cloned();
    refused.map_or(Ok(admission), Err)
}

/// Refuse a managed account whose host, which the session itself runs under,
/// was not shown to be signed in as someone.
///
/// # Errors
/// Says why its login can't be used.
pub fn require_host(accounts: &Decision, admission: &AccountAdmission) -> Result<(), String> {
    if !accounts.as_ref().is_ok_and(AccountDecision::is_managed) {
        return Ok(());
    }
    for vendor in account_vendors() {
        let key = vendor.key();
        if vendor.role() == AccountRole::Host && !admission.identities.contains_key(key) {
            return Err(admission.refused.get(key).cloned().unwrap_or_else(|| {
                format!("account {key} indeterminate: no one is shown to be signed in")
            }));
        }
    }
    Ok(())
}

/// Who holds a conversation `cli` starts now, with nothing that names them:
/// the selected account and the identity of its login, which is asked, or
/// without configured accounts the login's home and way to sign in.
///
/// # Errors
/// Says why the login can't be used.
pub fn owner(accounts: &Decision, cli: Cli) -> Result<String, String> {
    let decision = accounts.as_ref().map_err(ToString::to_string)?;
    if !decision.is_managed() {
        let login = decision
            .vendor(account_vendor(cli.program()).key())
            .map(ordinary_login)
            .transpose()?
            .flatten();
        let (home, route) = login.unwrap_or_default();
        return Ok(digest(&format!("{UNCONFIGURED} {home} {route}")));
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

/// Whether the process a loop's `line` names is another one that still runs.
fn is_live(line: &str, processes: &dyn Processes) -> bool {
    matches!(
        loop_holder(Some(line), std::process::id(), processes),
        LoopHolder::Live { .. }
    )
}

/// Says, while it lives, that a process works under an account.
#[must_use]
pub struct Running(PathBuf);

impl Drop for Running {
    fn drop(&mut self) {
        // One that stays names a process that is gone, which counts for none.
        let _ = remove_file(&self.0);
    }
}

/// Why the logins of the account `label` must stay as they are: the loop of an
/// epic under it runs, or a reviewer of an audit is called.
///
/// # Errors
/// Returns when their records can't be read.
pub fn in_use(label: &str) -> Result<Option<String>, String> {
    let evidence = evidence_path(&bindings::env_os).ok_or("HOME is not set")?;
    let state = evidence.parent().ok_or("HOME is not set")?;
    // The setup asks from its own runtime, and reading a process needs another
    // one, which can't run or end on the same thread.
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| in_use_at(state, label, &SystemProcesses::new()));
        asked
            .join()
            .unwrap_or_else(|_| Err("the epics' loops could not be read".to_owned()))
    })
}

fn records(state: &Path, kind: &str) -> Result<Vec<EpicAccount>, String> {
    let entries = match fs::read_dir(state.join(kind)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(|error| failed(&error))?,
    };
    entries
        .map(|entry| {
            Ok(EpicAccount::at(
                entry.map_err(|error| failed(&error))?.path(),
            ))
        })
        .collect()
}

fn in_use_at(
    state: &Path,
    label: &str,
    processes: &dyn Processes,
) -> Result<Option<String>, String> {
    let own = digest(label);
    for audit in records(state, AUDITS)? {
        for (_, line) in audit.runners()? {
            if line.ends_with(&format!("\t{own}")) && is_live(&line, processes) {
                return Ok(Some(format!(
                    "a reviewer of an audit works under the {label} account; wait for it to end first"
                )));
            }
        }
    }
    for epic in records(state, EPICS)? {
        if epic.read(SELECTION)?.as_deref() != Some(&own) {
            continue;
        }
        let Some(lock) = epic.read(LOOP)? else {
            continue;
        };
        let line = match fs::read_to_string(&lock) {
            Ok(line) => Some(line),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("{lock}: {error}")),
        };
        match loop_holder(line.as_deref(), std::process::id(), processes) {
            LoopHolder::Free => {}
            LoopHolder::Live { pid, .. } => {
                return Ok(Some(format!(
                    "an epic's loop runs under the {label} account, in process {pid}; end it first"
                )));
            }
            LoopHolder::Unknown => {
                return Err(format!(
                    "whether an epic's loop runs under the {label} account can't be told: {}",
                    super::locks::unknown_loop(Path::new(&lock))
                ));
            }
        }
    }
    Ok(None)
}

fn selection(decision: &AccountDecision) -> String {
    decision
        .label
        .as_deref()
        .map_or_else(|| UNCONFIGURED.to_owned(), digest)
}

/// The home of a login without configured accounts, as a digest, and its way
/// to sign in. A home that isn't there yet is known by the directory it would
/// be in, so that making it changes nothing.
fn ordinary_login(account: &VendorAccount) -> Result<Option<(String, &'static str)>, String> {
    let VendorHome::Ordinary(home) = &account.home else {
        return Ok(None);
    };
    let home = std::path::absolute(home).map_err(|error| failed(&error))?;
    let (there, rest) = home
        .ancestors()
        .find_map(|there| {
            let real = fs::canonicalize(there).ok()?;
            Some((real, home.strip_prefix(there).ok()?))
        })
        .ok_or_else(|| "a vendor's home can't be told".to_owned())?;
    // Joined by its parts, so that no trailing slash makes another home.
    let home: PathBuf = there.components().chain(rest.components()).collect();
    Ok(Some((
        digest(&home.to_string_lossy()),
        account.route.as_str(),
    )))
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
    use super::super::locks::stand_ins::StandIn;
    use super::{
        AUDITS, AccountAdmission, Cli, Decision, EPICS, EVIDENCE, EpicAccount, KIND,
        NEVER_REPLACED, SystemProcesses, held_by_another, in_use_at,
    };
    use larch_core::accounts::{
        AccountDecision, AccountKind, AccountRoute, VendorAccount, VendorHome,
    };
    use std::{
        collections::BTreeMap, fs, os::unix::fs::PermissionsExt as _, path::Path, sync::Barrier,
    };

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

    /// As [`under`], a private account.
    fn private(label: &str) -> Decision {
        of_kind(label, AccountKind::Private, &[])
    }

    /// As [`under`], an account of `kind` among the configured `kinds`.
    fn of_kind(label: &str, kind: AccountKind, kinds: &[(&str, AccountKind)]) -> Decision {
        let kinds = kinds
            .iter()
            .map(|(label, kind)| ((*label).to_owned(), *kind));
        under(Some(label)).map(|decision| AccountDecision {
            kind: Some(kind),
            kinds: kinds.collect(),
            ..decision
        })
    }

    #[test]
    fn an_epic_never_goes_on_under_an_account_of_the_other_type() {
        let state = tempfile::tempdir().expect("state");
        let epic = |name: &str| EpicAccount::at(state.path().join(EPICS).join(name));
        let (own, work) = (AccountKind::Private, AccountKind::Corporate);
        let refused = |epic: &EpicAccount, accounts: &Decision| {
            for why in [epic.bind(accounts), epic.replace(accounts)] {
                let why = why.expect_err("the other type");
                assert!(why.contains("never mixes"), "{why}");
                assert!(!why.contains("--replace-account"), "{why}");
            }
        };
        let one = epic("one");
        one.bind(&of_kind("a", own, &[])).expect("the first");
        refused(&one, &of_kind("b", work, &[]));
        refused(&one, &under(None));
        let why = one.bind(&of_kind("c", own, &[])).expect_err("another one");
        assert!(why.contains("--replace-account"), "{why}");
        assert_eq!(one.read(NEVER_REPLACED), Ok(Some("yes".to_owned())));
        one.replace(&of_kind("c", own, &[])).expect("the same type");
        one.bind(&of_kind("c", own, &[])).expect("replaced");
        assert_eq!(one.read(NEVER_REPLACED), Ok(None));
        refused(&one, &of_kind("b", work, &[]));
        // The same account, called the other type since.
        refused(&one, &of_kind("c", work, &[]));

        // Records of before there were types.
        let evidence = r#"{"schema":1,"accounts":{"gone":{"codex":"else"},"renamed":{"codex":"who known"},"same":{"codex":"who same"}}}"#;
        let path = state.path().join(EVIDENCE);
        fs::write(&path, evidence).expect("evidence");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("private");
        for (name, kinds, kind) in [
            // Another account has the name by now.
            ("gone", vec![("gone", own)], None),
            ("known", vec![("renamed", work)], Some(work)),
            ("corporate", vec![], Some(work)),
        ] {
            let old = epic(name);
            old.bind(&under(Some(name))).expect("an earlier larch");
            old.bind_identities(&AccountAdmission {
                identities: BTreeMap::from([("codex", format!("who {name}"))]),
                ..AccountAdmission::default()
            })
            .expect("its login");
            for new in [own, work] {
                let replaced = old.replace(&of_kind("new", new, &kinds));
                assert_eq!(replaced.is_ok(), kind == Some(new), "{name}: {replaced:?}");
                if replaced.is_ok() {
                    break;
                }
            }
        }
        let same = epic("same");
        same.bind(&under(Some("same"))).expect("an earlier larch");
        let now = of_kind("same", work, &[("same", work)]);
        same.bind(&now).expect("the same name");
        assert_eq!(same.read(KIND), Ok(None), "the name alone shows nothing");
        same.bind_identities(&AccountAdmission {
            identities: BTreeMap::from([("codex", "who same".to_owned())]),
            ..AccountAdmission::default()
        })
        .expect("its login");
        same.bind(&now).expect("the same account");
        refused(&same, &of_kind("same", own, &[]));
        // One without accounts has no type until it is given an account.
        let free = epic("free");
        free.bind(&under(None)).expect("none");
        free.replace(&of_kind("a", own, &[])).expect("an account");
        refused(&free, &under(None));
    }

    #[test]
    fn an_audit_never_calls_under_an_account_of_the_other_type() {
        let state = tempfile::tempdir().expect("state");
        let audit = EpicAccount::at(state.path().join(AUDITS).join("one"));
        let running = |kind| audit.running(&of_kind("a", kind, &[])).map(drop);
        assert!(audit.running(&under(None)).expect("free").is_none());
        running(AccountKind::Corporate).expect("the first");
        running(AccountKind::Corporate).expect("the same type");
        running(AccountKind::Private).expect_err("the other type");
        assert!(audit.running(&under(None)).is_err(), "no account");

        // Bound at its start, and by the epic it is about.
        let epic = EpicAccount::at(state.path().join(EPICS).join("one"));
        epic.bind(&of_kind("a", AccountKind::Private, &[]))
            .expect("bound");
        let other = EpicAccount::at(state.path().join(AUDITS).join("two"));
        let begin = |kind| other.begin_audit(&of_kind("b", kind, &[]), &epic);
        begin(AccountKind::Corporate).expect_err("the epic's is private");
        other
            .begin_audit(&under(None), &epic)
            .expect_err("no account");
        begin(AccountKind::Private).expect("the epic's type");
        other
            .running(&of_kind("b", AccountKind::Corporate, &[]))
            .map(drop)
            .expect_err("bound");
    }

    #[test]
    fn an_epic_goes_on_only_under_the_account_and_identity_it_began_with() {
        let state = tempfile::tempdir().expect("state");
        let epic = EpicAccount::at(state.path().join(EPICS).join("one"));
        epic.bind(&private("work")).expect("the first call");
        epic.bind(&private("work")).expect("the same account");
        epic.bind(&private("home")).expect_err("another account");
        epic.bind(&under(None)).expect_err("no account");
        let kept = fs::read_to_string(state.path().join("epics/one/selection")).expect("record");
        assert!(!kept.contains("work"));

        let signed_in = |identity: &str| AccountAdmission {
            identities: BTreeMap::from([("codex", identity.to_owned())]),
            ..AccountAdmission::default()
        };
        epic.bind_identities(&signed_in("one")).expect("first");
        epic.bind_identities(&signed_in("one")).expect("repaired");
        epic.bind_identities(&signed_in("two")).expect_err("else");
        epic.replace(&private("home")).expect("the operator");
        epic.bind(&private("home")).expect("replaced");
        epic.bind_identities(&signed_in("two")).expect("replaced");
        epic.bind(&private("work")).expect_err("the earlier");
    }

    /// First calls of two accounts at once: the epic is one's, and each call of
    /// the other is refused, also by the identity of a login (#9998).
    #[test]
    fn of_two_accounts_first_calls_at_once_one_is_refused() {
        for _ in 0..50 {
            let state = tempfile::tempdir().expect("state");
            let epic = EpicAccount::at(state.path().join(EPICS).join("one"));
            let barrier = Barrier::new(8);
            let bound = std::thread::scope(|scope| {
                let calls = [0, 1, 0, 1, 0, 1, 0, 1].map(|own| {
                    let (epic, barrier) = (&epic, &barrier);
                    scope.spawn(move || {
                        let label = ["work", "home"][own];
                        let admission = AccountAdmission {
                            identities: BTreeMap::from([("codex", label.to_owned())]),
                            ..AccountAdmission::default()
                        };
                        barrier.wait();
                        let selected = epic.bind(&under(Some(label))).is_ok();
                        (own, selected, epic.bind_identities(&admission).is_ok())
                    })
                });
                calls.map(|call| call.join().expect("a call"))
            });
            for kept in [
                bound.map(|(own, selected, _)| (own, selected)),
                bound.map(|(own, _, identified)| (own, identified)),
            ] {
                let holder = kept.iter().find(|(_, held)| *held).expect("one's").0;
                assert!(
                    kept.iter().all(|(own, held)| *held == (*own == holder)),
                    "{kept:?}"
                );
            }
        }
    }

    /// A start that fails leaves the record as it found it, also when it fails
    /// among the facts.
    #[test]
    fn a_failed_start_gives_back_what_it_bound() {
        let state = tempfile::tempdir().expect("state");
        let record = state.path().join(EPICS).join("one");
        let epic = EpicAccount::at(record.clone());
        let signed_in = |keys: &[&'static str]| AccountAdmission {
            identities: keys.iter().map(|key| (*key, "ada".to_owned())).collect(),
            ..AccountAdmission::default()
        };
        let facts = || {
            let mut facts: Vec<_> = fs::read_dir(&record)
                .expect("record")
                .map(|entry| entry.expect("fact").path())
                .filter(|path| path.is_file())
                .map(|path| fs::read_to_string(path).expect("fact"))
                .collect();
            facts.sort();
            facts
        };
        let mut changes = Vec::new();
        // The second fact's directory is a link to nothing, so it isn't there
        // and can't be written.
        fs::create_dir_all(&record).expect("record");
        std::os::unix::fs::symlink("absent", record.join("identity-x")).expect("link");
        epic.bind_start(
            || under(Some("work")),
            &signed_in(&["claude", "x/y"]),
            Path::new("/lock"),
            &mut changes,
        )
        .expect_err("a failed write");
        assert_eq!(facts().len(), 3);
        epic.undo(changes).expect("undone");
        assert_eq!(facts(), Vec::<String>::new());

        let ordinary = |route| -> Decision {
            Ok(AccountDecision {
                vendors: BTreeMap::from([(
                    "codex",
                    VendorAccount {
                        home: VendorHome::Ordinary(state.path().to_path_buf()),
                        route,
                        reason: "a test",
                    },
                )]),
                ..AccountDecision::default()
            })
        };
        epic.bind(&ordinary(AccountRoute::Unknown))
            .expect("another account's first start");
        let earlier = facts();
        let mut changes = Vec::new();
        epic.bind_start(
            || ordinary(AccountRoute::Login),
            &signed_in(&["claude"]),
            Path::new("/lock"),
            &mut changes,
        )
        .expect("bound");
        assert_ne!(facts(), earlier);
        epic.undo(changes).expect("undone");
        assert_eq!(facts(), earlier);
    }

    #[test]
    fn an_account_is_in_use_while_the_loop_of_its_epic_runs() {
        let state = tempfile::tempdir().expect("state");
        let lock = state.path().join("epic.loop");
        let epics = state.path().join(EPICS);
        let epic = EpicAccount::at(epics.join("one"));
        let in_use = |label: &str| {
            in_use_at(state.path(), label, &SystemProcesses::new())
                .expect("told")
                .is_some()
        };
        assert!(!in_use("work"));
        epic.bind_start(
            || private("work"),
            &AccountAdmission::default(),
            &lock,
            &mut Vec::new(),
        )
        .expect("bound");
        assert!(!in_use("work"), "the loop holds no lock");
        let another = StandIn::new();
        let parent = another.pid();
        let line = |start: &str| format!("{parent}\t{start}\t/loop\tmark\n");
        fs::write(&lock, line("-")).expect("lock");
        assert!(in_use("work") && !in_use("home"));
        epic.replace(&private("home")).expect("replaced");
        assert!(in_use("home") && !in_use("work"));
        fs::write(&lock, "999999999\t-\t/loop\tmark\n").expect("lock");
        assert!(!in_use("home"), "its process is gone");
        fs::write(&lock, "no process\n").expect("lock");
        let untold = in_use_at(state.path(), "home", &SystemProcesses::new());
        let why = untold.expect_err("no loop is told to be gone");
        assert!(why.contains(&lock.display().to_string()), "{why}");
    }

    #[test]
    fn an_account_is_in_use_while_an_audits_reviewer_is_called() {
        let state = tempfile::tempdir().expect("state");
        let audit = EpicAccount::at(state.path().join(AUDITS).join("one"));
        let in_use =
            |label: &str| in_use_at(state.path(), label, &SystemProcesses::new()).expect("told");
        assert!(audit.running(&under(None)).expect("told").is_none());
        let running = audit.running(&under(Some("work"))).expect("recorded");
        let (own, line) = audit.runners().expect("runners").remove(0);
        // Another live process under the account, and one that is gone.
        let another = StandIn::new();
        let parent = another.pid();
        let digest = line.rsplit('\t').next().expect("a mark");
        audit
            .write("running-1", &format!("{parent}\t-\t/run\t{digest}"))
            .expect("another");
        audit
            .write("running-2", &format!("999999999\t-\t/run\t{digest}"))
            .expect("a killed one");
        let why = in_use("work").expect("in use");
        assert!(why.contains("a reviewer of an audit"), "{why}");
        assert!(in_use("home").is_none());
        drop(running);
        assert!(!own.exists());
        let _again = audit.running(&under(Some("work"))).expect("recorded");
        let left: Vec<_> = audit.runners().expect("runners");
        assert!(
            left.iter().all(|(path, _)| !path.ends_with("running-2")),
            "{left:?}"
        );
        fs::remove_file(state.path().join(AUDITS).join("one/running-1")).expect("ended");
        assert!(in_use("work").is_none());
    }

    #[test]
    fn a_replaced_account_leaves_its_conversations_behind() {
        let state = tempfile::tempdir().expect("state");
        let step = tempfile::tempdir().expect("step");
        let epic = EpicAccount::at(state.path().join(EPICS).join("one"));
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
        epic.bind(&private("work")).expect("bind");
        session(0, old);
        epic.keep_conversation(old).expect("keep");
        assert!(!retired(old));
        epic.replace(&private("home")).expect("replace");
        assert!(retired(old));
        session(2, new);
        epic.keep_conversation(new).expect("keep");
        assert!(!retired(new));
    }

    /// Without configured accounts, another home or way to sign in is another
    /// login; what can't be told, and the same again, are not.
    #[test]
    fn an_epic_without_accounts_goes_on_only_under_the_login_it_began_with() {
        let state = tempfile::tempdir().expect("state");
        let homes = tempfile::tempdir().expect("homes");
        let epic = EpicAccount::at(state.path().join(EPICS).join("one"));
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
        let kept =
            fs::read_to_string(state.path().join("epics/one/ordinary-codex")).expect("record");
        assert!(!kept.contains("two"), "{kept}");

        // A home that isn't there yet is a home, and so is its key a way.
        let epic = EpicAccount::at(state.path().join(EPICS).join("another"));
        epic.check(&ordinary("one", AccountRoute::Login))
            .expect("free");
        assert!(!epic.directory.exists(), "nothing is kept");
        epic.bind(&ordinary("one", AccountRoute::Login))
            .expect("the first");
        let absent = |route| -> Decision {
            let decision = ordinary("absent", route).expect("a decision");
            fs::remove_dir(homes.path().join("absent")).expect("absent");
            Ok(decision)
        };
        epic.bind(&absent(AccountRoute::ApiKey))
            .expect_err("another home and a key");
        let epic = EpicAccount::at(state.path().join(EPICS).join("third"));
        epic.bind(&absent(AccountRoute::ApiKey)).expect("the first");
        epic.bind(&absent(AccountRoute::Login))
            .expect_err("another way");
        epic.bind(&ordinary("absent", AccountRoute::ApiKey))
            .expect("made since");
        epic.bind(&ordinary("one", AccountRoute::ApiKey))
            .expect_err("another home");

        // A record that can't be kept is said.
        fs::write(state.path().join("file"), "").expect("file");
        EpicAccount::at(state.path().join("file/epic"))
            .bind(&ordinary("one", AccountRoute::Login))
            .expect_err("no directory");
    }
}
