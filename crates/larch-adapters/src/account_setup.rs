//! The account procedure of [`larch_core::accounts::setup`] on this machine.
//!
//! It looks at the logins that are there, keeps the operation in a
//! private file between commands, signs in, and changes the files.
//!
//! The skill and the terminal both call it and show what it returns. What it
//! returns names an identity only in the question that asks about it.

use crate::{
    PathIntent, TemporaryRoot,
    account_files::{
        ACCOUNTS_LAUNCHER, LAUNCHER_DIRECTORY, Launchers, account_launcher, accounts_launcher,
        edit_document, enable_larch, identity, launcher_name, private_directories, write_private,
    },
    account_health::{
        AccountReport, Identities, change_evidence, evidence_path, lock_evidence, read_evidence,
        write_evidence,
    },
    account_leftovers::LoginRecord,
    account_login::{
        LOGIN_TIMEOUT, LoginRequest, OperatorPort, VendorExecutable, inspect, sign_in,
    },
    accounts::{
        PrivateRecord, check_before_login, check_home, check_private, check_settings,
        directory_identity, find_on_path, read_source_file,
    },
    filesystem::{PrivateFileLock, lock_private_file, try_lock_private_file},
    process::TokioProcessRunner,
    runtime::Cancellation,
};
use larch_core::{
    ProcessCancellation, VENDOR_DESCRIPTORS,
    accounts::{
        AccountEntry, AccountHealth, AccountIdentity, AccountReading, AccountRole, AccountVendor,
        AccountsFault, UNCONFIRMED,
        edit::{EditFault, spelled, with_entry, without_entry},
        home_of, judge, parse_accounts,
        setup::{
            Answers, DIRECTORY, FileIdentity, Found, Ground, Interface, Login, LoginState, Next,
            OFFER_LIMIT, OFFERED_LABELS, Purpose, SETUP_SCHEMA, Setup, SetupFault, Stage, Taken,
            Written,
        },
    },
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::time::sleep;

const OPERATION: &str = "account-setup.json";
/// Held by the one login under way.
const LOGIN_LOCK: &str = "account-login.lock";
/// How soon a login under way sees that its operation was ended.
const WATCH: Duration = Duration::from_millis(250);
/// How long a cancellation waits for the login it ends.
const ENDING: Duration = Duration::from_secs(30);
/// How often a question is asked anew whose sign-in goes on changing.
const FACES: usize = 5;
const ELSEWHERE: &str = "go on in a terminal: run larch-accounts";

/// What an operator starts or goes on with.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Begin {
    /// The operation under way; else a first setup or the repairs needed.
    Continue,
    /// Choose accounts, with more directories to look for sign-ins in, each
    /// by its vendor's key.
    Setup(Vec<(String, PathBuf)>),
    Repair {
        label: String,
        vendor: String,
    },
    Replace {
        label: String,
        vendor: String,
    },
    Remove {
        label: String,
    },
    Cancel,
}

/// One configured login, without its identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AccountState {
    pub label: String,
    pub vendor: &'static str,
    pub name: &'static str,
    pub state: &'static str,
    pub usable: bool,
    /// Whether signing in again would repair it.
    pub repair: bool,
    pub detail: String,
}

/// What a command returns to the skill or the terminal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SetupReport {
    pub schema: u32,
    /// The operation and its revision, which an answer must name.
    pub operation: Option<String>,
    pub revision: Option<String>,
    pub next: Next,
    pub notes: Vec<String>,
    pub accounts: Vec<AccountState>,
    /// After a sign-in: whether it was made and only its confirmation is
    /// open. Another one is started only when the operator says so.
    pub signed_in: Option<bool>,
}

/// The accounts of one operator on this machine.
#[derive(Clone, Copy)]
pub struct SetupEngine<'a> {
    pub vendors: &'a [&'static dyn AccountVendor],
    pub user_home: &'a Path,
    pub variable: &'a (dyn Fn(&str) -> Option<OsString> + Sync),
    pub interface: Interface,
    /// Why the login of a label must stay as it is, when work needs it.
    pub in_use: &'a (dyn Fn(&str) -> Result<Option<String>, String> + Sync),
}

/// The operator's file as one command reads it.
struct Document {
    entries: Vec<AccountEntry>,
    identity: String,
    /// The file it was read from, where there is one.
    file: Option<FileIdentity>,
}

impl Document {
    fn home(&self, label: &str, vendor: &str) -> Option<&PathBuf> {
        let entry = self.entries.iter().find(|entry| entry.label == label)?;
        entry.homes.get(vendor)
    }

    /// The directories of the account `label`, by vendor.
    fn entry(&self, label: &str) -> Option<BTreeMap<String, PathBuf>> {
        let entry = self.entries.iter().find(|entry| entry.label == label)?;
        let homes = entry.homes.iter();
        Some(
            homes
                .map(|(key, home)| ((*key).to_owned(), home.clone()))
                .collect(),
        )
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// What a look at one login found.
enum Look {
    Reading(AccountReading),
    /// The files alone say that no login is there.
    SignedOut,
    /// No managed launch would use it, and a sign-in doesn't change that.
    Refused(String),
    /// The vendor's command isn't installed.
    Missing,
    Unread,
}

impl Look {
    /// The evidence of who is signed in to a working login, `None` when no
    /// one is.
    fn evidence(&self) -> Result<Option<String>, String> {
        match self {
            Self::Reading(reading) => match judge(reading, None, now()) {
                health if health.is_usable() => {
                    Ok(reading.identity.as_ref().map(AccountIdentity::evidence))
                }
                AccountHealth::Indeterminate => Err("its command did not say who it is".to_owned()),
                _ => Ok(None),
            },
            Self::SignedOut => Ok(None),
            Self::Refused(why) => Err(why.clone()),
            Self::Missing => Err("its command isn't installed".to_owned()),
            Self::Unread => Err("its command did not answer".to_owned()),
        }
    }

    /// [`Self::evidence`], where not knowing is as good as no login.
    fn known(&self) -> Option<String> {
        self.evidence().ok().flatten()
    }
}

/// Ends a login also when its operation was cancelled or replaced meanwhile.
struct Watched<'a> {
    engine: &'a SetupEngine<'a>,
    id: &'a str,
    outer: &'a dyn ProcessCancellation,
}

impl Watched<'_> {
    fn is_over(&self) -> bool {
        !self.engine.load().is_ok_and(|setup| {
            setup.is_some_and(|setup| setup.id == self.id && !setup.stage.is_terminal())
        })
    }
}

impl ProcessCancellation for Watched<'_> {
    fn is_cancelled(&self) -> bool {
        self.outer.is_cancelled() || self.is_over()
    }

    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {
            let over = async {
                while !self.is_over() {
                    sleep(WATCH).await;
                }
            };
            tokio::select! {
                () = self.outer.cancelled() => {}
                () = over => {}
            }
        })
    }
}

/// The identity confirmed for a login. The mark of one that isn't confirmed
/// yet is none.
fn kept<'a>(identities: &'a Identities, label: &str, vendor: &str) -> Option<&'a str> {
    recorded(identities, label, vendor).filter(|evidence| *evidence != UNCONFIRMED)
}

fn recorded<'a>(identities: &'a Identities, label: &str, vendor: &str) -> Option<&'a str> {
    identities.get(label)?.get(vendor).map(String::as_str)
}

fn another(identities: &Identities, label: &str, vendor: &str, seen: &str) -> Option<String> {
    identities
        .iter()
        .find(|(other, vendors)| {
            *other != label && vendors.get(vendor).is_some_and(|evidence| evidence == seen)
        })
        .map(|(other, _)| other.clone())
}

impl SetupEngine<'_> {
    fn state(&self) -> Result<PathBuf, String> {
        let evidence = self.evidence()?;
        Ok(evidence.parent().unwrap_or(&evidence).to_path_buf())
    }

    fn evidence(&self) -> Result<PathBuf, String> {
        evidence_path(self.variable).ok_or_else(|| "HOME is not set".to_owned())
    }

    /// The identities confirmed for the accounts of `document`. What is left
    /// of an entry the operator renamed or removed counts for none.
    fn identities(&self, document: &Document) -> Result<Identities, String> {
        let mut identities = read_evidence(&self.evidence()?)?;
        identities.retain(|label, vendors| {
            vendors.retain(|key, _| document.home(label, key).is_some());
            !vendors.is_empty()
        });
        Ok(identities)
    }

    /// Lock one of larch's own files, waiting for it or not.
    fn lock(&self, name: &str, wait: bool) -> Result<PrivateFileLock, String> {
        let state = self.state()?;
        private_directories(&state).map_err(|error| format!("larch's state: {error}"))?;
        let root = TemporaryRoot::resolve(Some(&state)).map_err(|error| error.to_string())?;
        let path = root
            .confine(root.path().join(name), PathIntent::Cache)
            .map_err(|error| error.to_string())?;
        let lock = if wait {
            lock_private_file
        } else {
            try_lock_private_file
        };
        lock(&root, path.path()).map_err(|error| {
            if !wait && error.is_lock_failure() {
                "another sign-in is under way; finish or cancel that one first".to_owned()
            } else {
                error.to_string()
            }
        })
    }

    fn lock_state(&self) -> Result<PrivateFileLock, String> {
        self.lock("account-setup.lock", true)
    }

    fn document(&self) -> Result<Document, String> {
        let read = read_source_file(self.user_home).map_err(|error| error.to_string())?;
        let (source, file) = read.unzip();
        let entries = match &source {
            None => Vec::new(),
            Some(source) => {
                parse_accounts(source, self.user_home, self.vendors)
                    .map_err(|faults| {
                        let faults: Vec<_> =
                            faults.iter().map(AccountsFault::for_operator).collect();
                        format!("larch.toml: {}", faults.join("; "))
                    })?
                    .entries
            }
        };
        Ok(Document {
            entries,
            identity: identity(source.as_deref()),
            file,
        })
    }

    fn load(&self) -> Result<Option<Setup>, String> {
        let damaged =
            || "larch's record of the setup under way is damaged; cancel it to start again";
        match fs::read_to_string(self.state()?.join(OPERATION)) {
            Ok(text) => serde_json::from_str(&text)
                .ok()
                .filter(|setup: &Setup| setup.schema == SETUP_SCHEMA)
                .map(Some)
                .ok_or_else(|| damaged().to_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(damaged().to_owned()),
        }
    }

    fn save(&self, setup: &Setup) -> Result<(), String> {
        let text = serde_json::to_string(setup).map_err(|error| error.to_string())?;
        write_private(&self.state()?.join(OPERATION), &text, 0o600)
    }

    fn vendor(&self, key: &str) -> Result<&'static dyn AccountVendor, String> {
        self.vendors
            .iter()
            .copied()
            .find(|vendor| vendor.key() == key)
            .ok_or_else(|| "larch knows no such vendor".to_owned())
    }

    fn request<'a>(
        &'a self,
        vendor: &'static dyn AccountVendor,
        executable: &'a VendorExecutable,
        home: &'a Path,
    ) -> LoginRequest<'a> {
        LoginRequest {
            vendors: self.vendors,
            vendor,
            executable,
            home,
            user_home: self.user_home,
            variable: self.variable,
            timeout: LOGIN_TIMEOUT,
        }
    }

    /// What to tell the operator of a vendor whose command isn't there.
    fn missing(&self, vendor: &dyn AccountVendor) -> Option<String> {
        let path = (self.variable)("PATH").unwrap_or_default();
        let name = vendor.display_name();
        find_on_path(vendor, &path).is_none().then(|| {
            format!("the {name} command isn't installed; install {name} before you sign in to it")
        })
    }

    /// Whether `home` may be a managed one of `vendor`, by its files.
    fn fits(&self, vendor: &dyn AccountVendor, home: &Path) -> Result<(), String> {
        if vendor.role() == AccountRole::External {
            check_home(vendor, home)?;
        }
        if vendor.needs_private_home() {
            check_private(vendor, home, self.user_home)?;
        }
        Ok(())
    }

    /// Prove, as each managed launch does, that `executable` keeps a login in
    /// the directory it is given.
    async fn prove(
        &self,
        vendor: &'static dyn AccountVendor,
        executable: &VendorExecutable,
    ) -> Result<(), String> {
        let program = VENDOR_DESCRIPTORS
            .get(vendor.key())
            .map(larch_core::VendorDescriptor::program);
        let (Some(capability), Some(program)) = (vendor.capability(), program) else {
            return Ok(());
        };
        TokioProcessRunner::default()
            .prove_store(
                program,
                vendor.key(),
                &capability,
                executable.path(),
                &Cancellation::new(),
            )
            .await
            .map_err(|why| {
                let name = vendor.display_name();
                format!("the installed {name} can't be shown to keep a login apart: {why}; update {name}, then try again")
            })
    }

    fn executable(&self, vendor: &dyn AccountVendor) -> Option<VendorExecutable> {
        VendorExecutable::find(vendor, &(self.variable)("PATH").unwrap_or_default())
    }

    /// Who is signed in to `vendor` in `home`, by the checks of a managed
    /// launch.
    async fn look(&self, vendor: &'static dyn AccountVendor, home: &Path) -> Look {
        if directory_identity(home).is_none() {
            return Look::SignedOut;
        }
        if let Err(why) = check_before_login(vendor, home, self.user_home) {
            return Look::Refused(why);
        }
        let Some(executable) = self.executable(vendor) else {
            return Look::Missing;
        };
        if let Err(why) = check_settings(vendor, home, &[], home) {
            return Look::Refused(why);
        }
        if let Err(why) = self.prove(vendor, &executable).await {
            return Look::Refused(why);
        }
        if self.fits(vendor, home).is_err() {
            return Look::SignedOut;
        }
        inspect(self.request(vendor, &executable, home))
            .await
            .map_or(Look::Unread, Look::Reading)
    }

    /// The sign-ins that are there, before anything is asked.
    async fn detect(
        &self,
        document: &Document,
        labels: &[String],
        named: &[(String, PathBuf)],
    ) -> Result<Vec<Found>, String> {
        let mut found: Vec<Found> = Vec::new();
        for vendor in self.vendors {
            let key = vendor.key();
            let mut homes: Vec<(PathBuf, Option<String>)> = document
                .entries
                .iter()
                .filter_map(|entry| {
                    Some((entry.homes.get(key)?.clone(), Some(entry.label.clone())))
                })
                .collect();
            let given = named.iter().filter(|(vendor, _)| vendor == key);
            homes.extend(given.map(|(_, home)| (home.clone(), None)));
            if !vendor.needs_private_home() {
                let selected = vendor.home_variable().and_then(self.variable);
                homes.extend(selected.map(|home| (PathBuf::from(home), None)));
                homes.push((vendor.default_home(self.user_home), None));
            }
            homes.extend(
                labels
                    .iter()
                    .map(|label| (self.usual_home(label, key), None)),
            );
            let mut looked = Vec::new();
            for (home, label) in homes {
                let Some(directory) = directory_identity(&home).filter(|_| home.is_absolute())
                else {
                    continue;
                };
                if looked.contains(&directory) {
                    continue;
                }
                looked.push(directory);
                let Some(evidence) = self.look(*vendor, &home).await.known() else {
                    continue;
                };
                found.push(Found {
                    vendor: key.to_owned(),
                    home,
                    evidence,
                    settled: label.is_some(),
                    label,
                });
            }
        }
        // Read after every look, since a login may have been marked meanwhile.
        // Someone else in an account's directory is no login of it, nor is
        // one that was never confirmed.
        let identities = self.identities(document)?;
        found.retain(|found| {
            let label = found.label.as_ref();
            let before = label.and_then(|label| recorded(&identities, label, &found.vendor));
            before.is_none_or(|before| before == found.evidence)
        });
        Ok(found)
    }

    fn usual_home(&self, label: &str, key: &str) -> PathBuf {
        self.user_home.join(format!(".{key}-{label}"))
    }

    /// The first directory for a new login that no account names and that
    /// holds nothing.
    fn new_home(&self, document: &Document, label: &str, key: &str) -> PathBuf {
        let usual = self.usual_home(label, key);
        let taken = |home: &PathBuf| {
            !is_free(home)
                || document
                    .entries
                    .iter()
                    .any(|entry| entry.homes.get(key) == Some(home))
        };
        std::iter::once(usual.clone())
            .chain((2..100).map(|number| PathBuf::from(format!("{}-{number}", usual.display()))))
            .find(|home| !taken(home))
            .unwrap_or_else(|| PathBuf::from(format!("{}-{}", usual.display(), new_id())))
    }

    fn with_ground<T>(
        &self,
        document: &Document,
        identities: &Identities,
        named: Option<&(PathBuf, String)>,
        run: impl FnOnce(&Ground<'_>) -> T,
    ) -> T {
        run(&Ground {
            vendors: self.vendors,
            // A configured directory whose login ended is signed in to again.
            new_home: &|label, key| {
                document
                    .home(label, key)
                    .cloned()
                    .unwrap_or_else(|| self.new_home(document, label, key))
            },
            configured: &|label, key| document.home(label, key).is_some(),
            authorized: &|label, key| {
                document.home(label, key)?;
                kept(identities, label, key).map(str::to_owned)
            },
            inspect: &|_, _| named.cloned(),
        })
    }

    async fn report(
        &self,
        setup: &Setup,
        document: &Document,
        mut notes: Vec<String>,
    ) -> Result<SetupReport, String> {
        let moved = setup.interface == Interface::Terminal && self.interface == Interface::Session;
        let mut setup = setup.clone();
        let mut shown = None;
        let mut unread = None;
        for _ in 0..FACES {
            let Some((vendor, home, _)) = setup.asked().filter(|_| !moved) else {
                unread = None;
                break;
            };
            let look = self.look(self.vendor(vendor)?, home).await;
            let changed = match self.faced(&setup, document, &look) {
                Ok(changed) => changed,
                Err(why) => {
                    unread = Some(why);
                    break;
                }
            };
            let Some(changed) = changed else {
                if let Look::Reading(reading) = look {
                    shown = reading.identity.map(|who| who.confirmation());
                }
                unread = None;
                break;
            };
            setup = changed;
            self.save(&setup)?;
            notes.push(CHANGED.to_owned());
            unread = Some(CHANGED.to_owned());
        }
        if matches!(setup.stage, Stage::Choose { .. }) {
            notes.extend(
                self.vendors
                    .iter()
                    .filter_map(|vendor| self.missing(*vendor)),
            );
        }
        let next = if moved && !setup.stage.is_terminal() {
            notes.push(ELSEWHERE.to_owned());
            Next::Nothing
        } else if let Some(why) = unread {
            notes.push(cannot_tell(&why));
            Next::Nothing
        } else {
            let none = Identities::new();
            self.with_ground(document, &none, None, |ground| {
                setup.next(ground, &|_, _| shown.clone())
            })
        };
        Ok(SetupReport {
            schema: SETUP_SCHEMA,
            operation: Some(setup.id.clone()),
            revision: Some(setup.revision(&document.identity)),
            next,
            notes,
            accounts: Vec::new(),
            signed_in: None,
        })
    }

    /// The operation when the sign-in its open question is about is no longer
    /// the one it was planned with, `None` when it is, or why `look` can't
    /// tell.
    fn faced(
        &self,
        setup: &Setup,
        document: &Document,
        look: &Look,
    ) -> Result<Option<Setup>, String> {
        let Some((_, _, evidence)) = setup.asked() else {
            return Ok(None);
        };
        let seen = look.evidence()?;
        if seen.as_deref() == Some(evidence) {
            return Ok(None);
        }
        let identities = self.identities(document)?;
        let changed = self.with_ground(document, &identities, None, |ground| {
            setup.refaced(seen.as_deref(), ground)
        });
        Ok(Some(changed))
    }

    /// Every configured login's state. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns why the accounts can't be read.
    pub async fn check(&self) -> Result<SetupReport, String> {
        let document = self.document()?;
        Ok(Self::nothing(self.states(&document).await?))
    }

    async fn states(&self, document: &Document) -> Result<Vec<AccountState>, String> {
        let mut looks = Vec::new();
        for entry in &document.entries {
            for vendor in self.vendors {
                let key = vendor.key();
                let Some(home) = entry.homes.get(key) else {
                    continue;
                };
                let mut look = self.look(*vendor, home).await;
                // A sign-in repairs nothing for a command that can't keep it.
                if matches!(look, Look::SignedOut)
                    && let Some(executable) = self.executable(*vendor)
                    && let Err(why) = self.prove(*vendor, &executable).await
                {
                    look = Look::Refused(why);
                }
                looks.push((&entry.label, *vendor, look));
            }
        }
        if looks.is_empty() {
            return Ok(Vec::new());
        }
        // A repair marks a login before it changes it. So what is recorded
        // after a look tells whether the one that was seen may be used.
        let identities = {
            let _lock = lock_evidence(&self.evidence()?)?;
            self.identities(document)?
        };
        let states = looks
            .into_iter()
            .map(|(label, vendor, look)| {
                let key = vendor.key();
                let confirmed = recorded(&identities, label, key);
                let missing = self.missing(vendor);
                let health = match &look {
                    _ if missing.is_some() => AccountHealth::Unavailable,
                    Look::Refused(_) => AccountHealth::Unsupported,
                    Look::Reading(reading) => judge(reading, confirmed, now()),
                    Look::SignedOut => AccountHealth::SignedOut,
                    Look::Missing | Look::Unread => AccountHealth::Unavailable,
                };
                let why = match &look {
                    Look::Refused(why) => Some(why.clone()),
                    _ => None,
                };
                let duplicate = look
                    .known()
                    .is_some_and(|seen| another(&identities, label, key, &seen).is_some());
                let report = AccountReport {
                    key,
                    name: vendor.display_name(),
                    health,
                    identity: None,
                    duplicate,
                };
                AccountState {
                    label: label.clone(),
                    vendor: key,
                    name: vendor.display_name(),
                    state: if duplicate {
                        "duplicate-identity"
                    } else {
                        health.as_str()
                    },
                    usable: report.is_usable(),
                    repair: health.is_repaired_by_sign_in(),
                    detail: missing.or(why).unwrap_or_else(|| report.line()),
                }
            })
            .collect();
        Ok(states)
    }

    /// Start or go on with an operation, and change the files of one whose
    /// logins are all confirmed.
    ///
    /// # Errors
    ///
    /// Returns why it can't be done; what was there stays.
    pub async fn plan(&self, begin: Begin) -> Result<SetupReport, String> {
        let left = self.clear_leftovers();
        let ends = begin == Begin::Cancel;
        let mut report = self.planned(begin).await?;
        if ends {
            self.end_login().await?;
        } else {
            report.notes.extend(left.err());
        }
        Ok(report)
    }

    /// Stop and delete what a login that was killed left, unless one runs.
    fn clear_leftovers(&self) -> Result<(), String> {
        let Ok(_login) = self.lock(LOGIN_LOCK, false) else {
            return Ok(());
        };
        LoginRecord::of(&self.state()?).clear()
    }

    /// Wait until the login of an operation that was just cancelled has ended,
    /// with its command and its browser.
    async fn end_login(&self) -> Result<(), String> {
        let until = Instant::now() + ENDING;
        loop {
            match self.lock(LOGIN_LOCK, false) {
                Ok(_login) => return LoginRecord::of(&self.state()?).clear(),
                Err(_) if Instant::now() < until => sleep(WATCH).await,
                Err(_) => {
                    return Err(
                        "the operation is cancelled, but its sign-in is still running; close its browser window and cancel again"
                            .to_owned(),
                    );
                }
            }
        }
    }

    async fn planned(&self, begin: Begin) -> Result<SetupReport, String> {
        let _lock = self.lock_state()?;
        let loaded = self.load();
        if begin == Begin::Cancel {
            return self.cancel(loaded);
        }
        let document = self.document()?;
        if let Some(mut setup) = loaded?.filter(|setup| !setup.stage.is_terminal()) {
            if begin == Begin::Continue || self.is_same(&setup, &begin) {
                if self.interface == Interface::Terminal {
                    let identities = self.identities(&document)?;
                    setup = self.with_ground(&document, &identities, None, |ground| {
                        setup.in_terminal(ground)
                    });
                    self.save(&setup)?;
                }
                if setup.stage == Stage::Apply && setup.interface == self.interface {
                    return self.apply(setup, document).await;
                }
                return self.report(&setup, &document, Vec::new()).await;
            }
            if setup
                .logins
                .iter()
                .any(|login| login.enters && login.state != LoginState::Pending)
            {
                return Err(
                    "another account operation is under way; go on with it or cancel it first"
                        .to_owned(),
                );
            }
        }
        let (setup, accounts) = self.begin(begin, &document).await?;
        let mut report = match setup {
            Some(setup) => {
                self.save(&setup)?;
                let more = accounts.iter().filter(|state| state.repair).count() > OFFER_LIMIT;
                let more = more.then(|| {
                    format!("the first {OFFER_LIMIT} sign-ins to repair are offered; run the command again for the others")
                });
                self.report(&setup, &document, more.into_iter().collect())
                    .await?
            }
            None => Self::nothing(Vec::new()),
        };
        report.accounts = accounts;
        Ok(report)
    }

    /// End the operation that was `loaded`. It needs nothing of the operator's
    /// file, which may be broken while a sign-in runs.
    fn cancel(&self, loaded: Result<Option<Setup>, String>) -> Result<SetupReport, String> {
        let nothing = Self::nothing(Vec::new());
        let Ok(loaded) = loaded else {
            fs::remove_file(self.state()?.join(OPERATION)).map_err(|error| error.to_string())?;
            return Ok(nothing);
        };
        let Some(setup) = loaded.filter(|setup| !setup.stage.is_terminal()) else {
            return Ok(nothing);
        };
        let setup = setup.cancelled();
        self.save(&setup)?;
        Ok(SetupReport {
            operation: Some(setup.id),
            ..nothing
        })
    }

    /// A new operation, `None` where every login works, and the logins'
    /// states where they were asked.
    async fn begin(
        &self,
        begin: Begin,
        document: &Document,
    ) -> Result<(Option<Setup>, Vec<AccountState>), String> {
        let accounts = if begin == Begin::Continue && !document.entries.is_empty() {
            self.states(document).await?
        } else {
            Vec::new()
        };
        let identities = self.identities(document)?;
        let setup = match begin {
            Begin::Continue if !document.entries.is_empty() => {
                let logins: Vec<Login> = accounts
                    .iter()
                    .filter(|state| state.repair)
                    .take(OFFER_LIMIT)
                    .filter_map(|state| {
                        Self::repair(document, &identities, &state.label, state.vendor)
                    })
                    .collect();
                if logins.is_empty() {
                    return Ok((None, accounts));
                }
                self.of_logins(document, Purpose::Repair, logins, true)
            }
            Begin::Repair { label, vendor } => {
                let login = Self::repair(document, &identities, &label, &vendor)
                    .ok_or("no account has that label and vendor")?;
                self.of_logins(document, Purpose::Repair, vec![login], false)
            }
            Begin::Replace { label, vendor } => {
                self.refuse_in_use(&label)?;
                let mut login = Self::repair(document, &identities, &label, &vendor)
                    .ok_or("no account has that label and vendor")?;
                login.authorized = None;
                login.home = self.new_home(document, &label, &vendor);
                login.named = false;
                login.own = false;
                login.taken = None;
                let mut setup = self.of_logins(document, Purpose::Replace, vec![login], false);
                setup.entry = document.entry(&label).unwrap_or_default();
                setup
            }
            Begin::Remove { label } => {
                self.refuse_in_use(&label)?;
                let entry = document
                    .entries
                    .iter()
                    .find(|entry| entry.label == label)
                    .ok_or("no account has that label")?;
                let logins = entry
                    .homes
                    .iter()
                    .map(|(key, home)| Login {
                        label: label.clone(),
                        vendor: (*key).to_owned(),
                        home: home.clone(),
                        enters: false,
                        named: true,
                        own: true,
                        taken: None,
                        authorized: None,
                        state: LoginState::Confirmed {
                            evidence: String::new(),
                        },
                    })
                    .collect();
                let mut setup = self.of_logins(document, Purpose::Remove, logins, false);
                setup.entry = document.entry(&label).unwrap_or_default();
                setup
            }
            Begin::Continue | Begin::Cancel => self.first(document, &[]).await?,
            Begin::Setup(named) => self.first(document, &named).await?,
        };
        Ok((Some(setup), accounts))
    }

    const fn nothing(accounts: Vec<AccountState>) -> SetupReport {
        SetupReport {
            schema: SETUP_SCHEMA,
            operation: None,
            revision: None,
            next: Next::Nothing,
            notes: Vec::new(),
            accounts,
            signed_in: None,
        }
    }

    fn refuse_in_use(&self, label: &str) -> Result<(), String> {
        (self.in_use)(label)?.map_or(Ok(()), Err)
    }

    fn is_same(&self, setup: &Setup, begin: &Begin) -> bool {
        let of = |purpose, label: &String, vendor: Option<&String>| {
            setup.purpose == purpose
                && setup.logins.iter().all(|login| {
                    login.label == *label && vendor.is_none_or(|vendor| login.vendor == *vendor)
                })
        };
        match begin {
            // Going on would pass over a directory that is given only now.
            Begin::Setup(named) => {
                setup.purpose == Purpose::Setup
                    && (named.is_empty()
                        || self.given(named).is_ok_and(|named| named == setup.given))
            }
            Begin::Repair { label, vendor } => of(Purpose::Repair, label, Some(vendor)),
            Begin::Replace { label, vendor } => of(Purpose::Replace, label, Some(vendor)),
            Begin::Remove { label } => of(Purpose::Remove, label, None),
            Begin::Continue | Begin::Cancel => true,
        }
    }

    fn repair(
        document: &Document,
        identities: &Identities,
        label: &str,
        vendor: &str,
    ) -> Option<Login> {
        Some(Login {
            label: label.to_owned(),
            vendor: vendor.to_owned(),
            home: document.home(label, vendor)?.clone(),
            enters: true,
            named: true,
            own: true,
            taken: None,
            authorized: kept(identities, label, vendor).map(str::to_owned),
            state: LoginState::Pending,
        })
    }

    fn of_logins(
        &self,
        document: &Document,
        purpose: Purpose,
        logins: Vec<Login>,
        offered: bool,
    ) -> Setup {
        let (id, document) = (new_id(), document.identity.clone());
        Setup::of_logins(id, self.interface, document, purpose, logins, offered)
    }

    async fn first(
        &self,
        document: &Document,
        named: &[(String, PathBuf)],
    ) -> Result<Setup, String> {
        let given = self.given(named)?;
        let mut labels: Vec<String> = document
            .entries
            .iter()
            .map(|entry| entry.label.clone())
            .collect();
        for (offered, _) in OFFERED_LABELS {
            if labels.iter().all(|label| label != offered) {
                labels.push(offered.to_owned());
            }
        }
        let found = self.detect(document, &labels, &given).await?;
        for (key, home) in &given {
            let home = directory_identity(home);
            let is_there = home.is_some()
                && found
                    .iter()
                    .any(|found| found.vendor == *key && directory_identity(&found.home) == home);
            if !is_there {
                return Err(no_sign_in(self.vendor(key)?));
            }
        }
        let document = document.identity.clone();
        let mut setup = Setup::new(new_id(), self.interface, document, labels, found);
        setup.given = given;
        Ok(setup)
    }

    /// The directories the operator gave a setup, as they are kept.
    fn given(&self, named: &[(String, PathBuf)]) -> Result<Vec<(String, PathBuf)>, String> {
        named
            .iter()
            .map(|(key, home)| {
                let key = self.vendor(key)?.key().to_owned();
                Ok((key, self.given_home(&home.to_string_lossy())?))
            })
            .collect()
    }

    /// The directory an operator names, by the rules of the operator's file.
    fn given_home(&self, text: &str) -> Result<PathBuf, String> {
        home_of(text, self.user_home).ok_or_else(|| {
            "give the directory's absolute path, or one that starts with ~/, with no .. in it"
                .to_owned()
        })
    }

    /// The operation an answer or a login names, when it still stands so.
    fn named(&self, document: &Document, id: &str, revision: &str) -> Result<Setup, String> {
        self.load()?
            .filter(|setup| {
                setup.id == id
                    && setup.revision(&document.identity) == revision
                    && !(setup.interface == Interface::Terminal
                        && self.interface == Interface::Session)
            })
            .ok_or_else(|| SetupFault::Stale.to_string())
    }

    /// The sign-in of the directory the operator names in place of a found
    /// one, if the answers do.
    async fn directory_given(
        &self,
        setup: &Setup,
        answers: &Answers,
    ) -> Result<Option<(PathBuf, String)>, String> {
        let (vendor, id) = match setup.stage {
            Stage::Place { found, .. } => (self.vendor(&setup.found[found].vendor)?, "place"),
            Stage::Look { vendor } => match self.vendors.get(vendor) {
                Some(vendor) => (*vendor, "directory"),
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        let Some([given]) = answers.get(id).map(Vec::as_slice) else {
            return Ok(None);
        };
        let Some(directory) = given.strip_prefix(DIRECTORY) else {
            return Ok(None);
        };
        let home = self.given_home(directory)?;
        match self.look(vendor, &home).await.evidence() {
            Ok(Some(evidence)) => Ok(Some((home, evidence))),
            Ok(None) => Err(no_sign_in(vendor)),
            Err(why) => Err(cannot_tell(&why)),
        }
    }

    /// Take the operator's answers to what the operation asked at `revision`.
    ///
    /// # Errors
    ///
    /// Returns why they were not taken; the operation stands as before.
    pub async fn confirm(
        &self,
        id: &str,
        revision: &str,
        answers: &Answers,
    ) -> Result<SetupReport, String> {
        let lock = self.lock_state()?;
        let document = self.document()?;
        let setup = self.named(&document, id, revision)?;
        if setup.settles(answers)
            && let Some((vendor, home, _)) = setup.asked()
        {
            // The answer is about who was shown, so that one must be there.
            let reading = self.look(self.vendor(vendor)?, home).await;
            let changed = self
                .faced(&setup, &document, &reading)
                .map_err(|why| cannot_tell(&why))?;
            if let Some(changed) = changed {
                self.save(&changed)?;
                return self
                    .report(&changed, &document, vec![CHANGED.to_owned()])
                    .await;
            }
        }
        let named = self.directory_given(&setup, answers).await?;
        let identities = self.identities(&document)?;
        let setup = self
            .with_ground(&document, &identities, named.as_ref(), |ground| {
                setup.answer(answers, ground)
            })
            .map_err(|fault| fault.to_string())?;
        self.save(&setup)?;
        let report = self.report(&setup, &document, Vec::new()).await;
        if setup.stage == Stage::Cancelled {
            drop(lock);
            self.end_login().await?;
        }
        report
    }

    /// Record that `login` is about to change a directory the operator's file
    /// already names. From then on it may hold anyone, until the operator
    /// confirms who it is. An identity confirmed before says so by itself.
    fn mark(&self, document: &Document, login: &Login) -> Result<(), String> {
        let Login {
            label,
            vendor,
            home,
            ..
        } = login;
        if document.home(label, vendor) != Some(home) {
            return Ok(());
        }
        let evidence = self.evidence()?;
        change_evidence(&evidence, |identities| {
            let vendors = identities.entry(label.clone()).or_default();
            vendors
                .entry(vendor.clone())
                .or_insert_with(|| UNCONFIRMED.to_owned());
        })?;
        PrivateRecord::confirmed_login(&evidence, vendor, home)
            .map_err(|error| error.to_string())?
            .write("")
            .map_err(|error| error.to_string())
    }

    /// Make the directory of a login ready. One that is neither the login's
    /// already nor taken for it must hold nothing, and so must one that a
    /// failed sign-in left empty. No other one takes a taken one's place.
    fn ready(login: &Login) -> Result<(), String> {
        let home = &login.home;
        let there = directory_identity(home);
        let is_ready = match login.taken.zip(there) {
            Some((taken, there)) => {
                taken.directory == there && (!taken.left_empty || is_free(home))
            }
            None => is_free(home),
        };
        if !login.own && !is_ready {
            return Err(
                "the directory for the new sign-in holds something now, or is another one; cancel this operation and start again"
                    .to_owned(),
            );
        }
        if there.is_none() {
            private_directories(home)
                .map_err(|error| format!("the account's directory: {}", error.kind()))?;
        }
        Ok(())
    }

    /// Take the directory of `login` for the operation, right before its
    /// sign-in is written there: what holds something by then is another's.
    fn take(
        &self,
        document: &Document,
        id: &str,
        revision: &str,
        login: usize,
    ) -> Result<Setup, String> {
        let _lock = self.lock_state()?;
        let mut setup = self.named(document, id, revision)?;
        let entry = &mut setup.logins[login];
        Self::ready(entry)?;
        if !entry.own {
            entry.taken = directory_identity(&entry.home).map(|directory| Taken {
                directory,
                left_empty: false,
            });
            self.save(&setup)?;
        }
        Ok(setup)
    }

    /// The operation `id` after its sign-in at `login` failed, with a note of
    /// a directory that was left empty. `None` when it was ended meanwhile.
    fn after_failure(&self, id: &str, login: usize) -> Result<Option<Setup>, String> {
        let Some(mut setup) = self.load()?.filter(|setup| setup.id == id) else {
            return Ok(None);
        };
        if setup.stage == (Stage::Enter { login })
            && let entry = &mut setup.logins[login]
            && let Some(taken) = &mut entry.taken
            && !taken.left_empty
            && directory_identity(&entry.home) == Some(taken.directory)
            && is_free(&entry.home)
        {
            taken.left_empty = true;
            self.save(&setup)?;
        }
        Ok(Some(setup))
    }

    /// Run the login the operation waits for, and take who signed in.
    ///
    /// # Errors
    ///
    /// Returns why there was no login to run, or another took its place.
    pub async fn login(
        &self,
        id: &str,
        revision: &str,
        operator: &dyn OperatorPort,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<SetupReport, String> {
        let mut report = self.log_in(id, revision, operator, cancellation).await?;
        report.signed_in = Some(matches!(report.next, Next::Ask { .. }));
        Ok(report)
    }

    async fn log_in(
        &self,
        id: &str,
        revision: &str,
        operator: &dyn OperatorPort,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<SetupReport, String> {
        let _login = self.lock(LOGIN_LOCK, false)?;
        let (setup, document) = {
            let _lock = self.lock_state()?;
            let document = self.document()?;
            (self.named(&document, id, revision)?, document)
        };
        let Stage::Enter { login } = setup.stage else {
            return Err(SetupFault::Stale.to_string());
        };
        let vendor = self.vendor(&setup.logins[login].vendor)?;
        if let Some(why) = self.missing(vendor) {
            return self.report(&setup, &document, vec![why]).await;
        }
        Self::ready(&setup.logins[login])?;
        let mut revision = revision.to_owned();
        let watched = Watched {
            engine: self,
            id,
            outer: cancellation,
        };
        let entered = async {
            let executable = self.prepared(vendor, &setup.logins[login].home).await?;
            let taken = self.take(&document, id, &revision, login)?;
            revision = taken.revision(&document.identity);
            let entry = &taken.logins[login];
            self.enter(vendor, &executable, entry, &document, operator, &watched)
                .await
        }
        .await;
        let _lock = self.lock_state()?;
        let document = self.document();
        let seen = match entered {
            Ok(seen) => seen,
            Err(why) => {
                let setup = self.after_failure(id, login)?;
                let Ok(document) = document else {
                    return Err(why);
                };
                let setup = setup.ok_or_else(|| SetupFault::Stale.to_string())?;
                return self.report(&setup, &document, vec![why]).await;
            }
        };
        let document = document?;
        let setup = self.named(&document, id, &revision)?;
        let entry = &setup.logins[login];
        let identities = self.identities(&document)?;
        let entered = another(&identities, &entry.label, &entry.vendor, &seen).map_or_else(
            || setup.entered(&seen),
            |label| Err(SetupFault::Duplicate { label }),
        );
        match entered {
            Ok(setup) => {
                self.save(&setup)?;
                self.report(&setup, &document, Vec::new()).await
            }
            Err(fault) => {
                self.report(&setup, &document, vec![fault.to_string()])
                    .await
            }
        }
    }

    /// The vendor's command, once all that a launch checks before a login is
    /// there holds for `home`.
    async fn prepared(
        &self,
        vendor: &'static dyn AccountVendor,
        home: &Path,
    ) -> Result<VendorExecutable, String> {
        check_before_login(vendor, home, self.user_home)?;
        check_settings(vendor, home, &[], home)?;
        let name = vendor.display_name();
        let executable = self
            .executable(vendor)
            .ok_or_else(|| format!("the {name} command can't be read"))?;
        self.prove(vendor, &executable).await?;
        Ok(executable)
    }

    async fn enter(
        &self,
        vendor: &'static dyn AccountVendor,
        executable: &VendorExecutable,
        login: &Login,
        document: &Document,
        operator: &dyn OperatorPort,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, String> {
        let name = vendor.display_name();
        let home = login.home.as_path();
        // Again: the proof took a while.
        check_before_login(vendor, home, self.user_home)?;
        let request = self.request(vendor, executable, home);
        let record = LoginRecord::of(&self.state()?);
        self.mark(document, login)?;
        sign_in(request, operator, &record, cancellation)
            .await
            .map_err(|failure| failure.to_string())?;
        self.fits(vendor, home)?;
        match self.look(vendor, home).await.evidence() {
            Ok(Some(evidence)) => Ok(evidence),
            Ok(None) => Err(format!("{name} did not say who signed in; try again")),
            Err(why) => Err(format!("{name} can't be asked who signed in: {why}")),
        }
    }

    /// Change the files of an operation whose logins are all confirmed. Each
    /// step may be made again after an interruption.
    async fn apply(&self, setup: Setup, document: Document) -> Result<SetupReport, String> {
        let state = self.state()?;
        let launchers = Launchers {
            state: &state,
            user_home: self.user_home,
        };
        let mut notes = Vec::new();
        self.refuse_changed(&setup, &document)?;
        for label in &setup.labels {
            if matches!(setup.purpose, Purpose::Remove | Purpose::Replace) {
                self.refuse_in_use(label)?;
            }
        }
        let host = self
            .vendors
            .iter()
            .copied()
            .find(|vendor| vendor.role() == AccountRole::Host);
        if setup.purpose == Purpose::Remove {
            for label in &setup.labels {
                notes.extend(self.remove(&setup, label, host, &launchers, &document)?);
            }
            return self.done(&setup, notes).await;
        }
        let mut seen = Vec::new();
        for login in &setup.logins {
            let vendor = self.vendor(&login.vendor)?;
            match self.look(vendor, &login.home).await.evidence() {
                Ok(evidence) => seen.push(evidence),
                // Nothing says that it changed, so what was confirmed stays.
                Err(why) => {
                    let mut report = self
                        .report(&setup, &document, vec![cannot_tell(&why)])
                        .await?;
                    report.next = Next::Nothing;
                    return Ok(report);
                }
            }
        }
        let rechecked = setup.rechecked(&seen);
        if rechecked.stage != Stage::Apply {
            self.save(&rechecked)?;
            notes.push("a sign-in changed after it was confirmed; sign in to it again".to_owned());
            return self.report(&rechecked, &document, notes).await;
        }
        let homes = self.changed_homes(&setup, &document)?;
        // Held to the end of the writing, so that no other command confirms
        // one of these identities for another account meanwhile.
        let evidence = self.evidence()?;
        let lock = lock_evidence(&evidence)?;
        if setup.purpose == Purpose::Replace {
            // Work may have begun while the vendors were asked. It is recorded
            // under this lock too.
            for label in &setup.labels {
                self.refuse_in_use(label)?;
            }
        }
        let mut identities = self.identities(&document)?;
        Self::enroll(&setup, seen, &mut identities)?;
        for login in &setup.logins {
            if host.is_some_and(|host| host.key() == login.vendor) {
                notes.extend(enable_larch(&login.home)?);
            }
        }
        self.edit(&setup, &document, |source| {
            homes
                .iter()
                .try_fold(source.to_owned(), |text, (label, homes)| {
                    with_entry(&text, label, homes, self.vendors)
                })
        })?;
        // The file first: evidence of a label it does not have is dropped.
        write_evidence(&evidence, identities)?;
        drop(lock);
        if let Some(host) = host {
            for entry in &self.document()?.entries {
                if let Some(home) = entry.homes.get(host.key()) {
                    let text =
                        account_launcher(self.vendors, host, &entry.label, home, self.user_home);
                    notes.extend(launchers.write(&launcher_name(host, &entry.label), &text)?);
                }
            }
        }
        notes.extend(self.install_launcher()?);
        self.done(&setup, notes).await
    }

    /// Put who is `seen` signed in to the logins of `setup` among the confirmed
    /// `identities`. No account gets another user but by a replacement, and no
    /// user a second account.
    fn enroll(
        setup: &Setup,
        seen: Vec<Option<String>>,
        identities: &mut Identities,
    ) -> Result<(), String> {
        for (login, seen) in setup.logins.iter().zip(seen) {
            if let Some(seen) = seen {
                let kept = kept(identities, &login.label, &login.vendor)
                    .filter(|_| setup.purpose != Purpose::Replace);
                let mut before = kept.into_iter().chain(login.authorized.as_deref());
                if before.any(|before| before != seen) {
                    return Err(format!(
                        "{} {}: {}; cancel this operation",
                        login.label,
                        login.vendor,
                        SetupFault::AnotherIdentity
                    ));
                }
                let vendors = identities.entry(login.label.clone()).or_default();
                vendors.insert(login.vendor.clone(), seen);
            }
        }
        for login in &setup.logins {
            let other = kept(identities, &login.label, &login.vendor)
                .and_then(|seen| another(identities, &login.label, &login.vendor, seen));
            if let Some(label) = other {
                let fault = SetupFault::Duplicate { label };
                return Err(format!(
                    "{} {}: {fault}; cancel this operation, and give one of the two another sign-in",
                    login.label, login.vendor
                ));
            }
        }
        Ok(())
    }

    /// Change the operator's file, and record that it was this operation. A
    /// change that was refused is recorded as none.
    fn edit(
        &self,
        setup: &Setup,
        document: &Document,
        edit: impl FnOnce(&str) -> Result<String, EditFault>,
    ) -> Result<(), String> {
        let mut setup = setup.clone();
        let edited = edit_document(
            self.user_home,
            &document.identity,
            self.vendors,
            edit,
            |new, file| {
                let document = new.to_owned();
                setup.written = Written::Begun { document, file };
                self.save(&setup)
            },
        );
        if edited.is_ok() {
            setup.written = Written::Done;
            self.save(&setup)?;
        } else if let Ok(now) = read_source_file(self.user_home) {
            let (source, file) = now.unzip();
            // An error after the file took its place leaves the change made.
            if !setup.written.is_made(&identity(source.as_deref()), file) {
                setup.written = Written::No;
                self.save(&setup)?;
            }
        }
        edited
    }

    /// Take one account out, and the launcher larch wrote for it.
    fn remove(
        &self,
        setup: &Setup,
        label: &str,
        host: Option<&dyn AccountVendor>,
        launchers: &Launchers<'_>,
        document: &Document,
    ) -> Result<Option<String>, String> {
        let evidence = self.evidence()?;
        let lock = lock_evidence(&evidence)?;
        // Again under the lock, where work under an account is recorded too.
        self.refuse_in_use(label)?;
        self.edit(setup, document, |source| without_entry(source, label))?;
        let mut identities = read_evidence(&evidence)?;
        identities.remove(label);
        write_evidence(&evidence, identities)?;
        drop(lock);
        host.map_or(Ok(None), |host| {
            launchers.remove(&launcher_name(host, label))
        })
    }

    /// End a replacement or a removal whose account is not the one the
    /// operator was asked about any more. Other accounts may have changed.
    fn refuse_changed(&self, setup: &Setup, document: &Document) -> Result<(), String> {
        let mut replaced = setup.entry.clone();
        for login in setup.logins.iter().filter(|login| login.enters) {
            replaced.insert(login.vendor.clone(), login.home.clone());
        }
        for label in &setup.labels {
            let now = document.entry(label);
            // What this operation has done already is as it should be. The
            // same change by someone else is not.
            let made = setup.written.is_made(&document.identity, document.file);
            let expected = match setup.purpose {
                Purpose::Remove => now.map_or(made, |now| now == setup.entry),
                Purpose::Replace => {
                    now.is_some_and(|now| now == setup.entry || made && now == replaced)
                }
                Purpose::Setup | Purpose::Repair => true,
            };
            if !expected {
                self.save(&setup.cancelled())?;
                return Err(format!(
                    "the {label} account was changed after you were asked about it, so nothing was done; start again"
                ));
            }
        }
        Ok(())
    }

    /// The directories the operator's file does not have yet, by label.
    fn changed_homes<'a>(
        &self,
        setup: &'a Setup,
        document: &Document,
    ) -> Result<BTreeMap<&'a str, BTreeMap<&'static str, String>>, String> {
        let mut homes: BTreeMap<&'a str, BTreeMap<&'static str, String>> = BTreeMap::new();
        for login in &setup.logins {
            let key = self.vendor(&login.vendor)?.key();
            let current = document.home(&login.label, key);
            if current == Some(&login.home) {
                continue;
            }
            if setup.purpose == Purpose::Repair
                || current.is_some() && setup.purpose != Purpose::Replace
            {
                return Err(format!(
                    "the {} account no longer has the {key} directory you signed in to; cancel this operation and start again",
                    login.label
                ));
            }
            homes
                .entry(&login.label)
                .or_default()
                .insert(key, spelled(&login.home, self.user_home));
        }
        Ok(homes)
    }

    /// Write the terminal's launcher. Returns what the operator should know.
    ///
    /// # Errors
    ///
    /// Returns why it can't be written.
    pub fn install_launcher(&self) -> Result<Vec<String>, String> {
        let state = self.state()?;
        let launchers = Launchers {
            state: &state,
            user_home: self.user_home,
        };
        let text = accounts_launcher(self.vendors);
        let mut notes: Vec<String> = launchers
            .write(ACCOUNTS_LAUNCHER, &text)?
            .into_iter()
            .collect();
        let directory = self.user_home.join(LAUNCHER_DIRECTORY);
        let path = (self.variable)("PATH").unwrap_or_default();
        if !std::env::split_paths(&path).any(|entry| entry == directory) {
            notes.push(format!(
                "~/{LAUNCHER_DIRECTORY} is not on your PATH; run the commands there by their whole path, as {}",
                directory.join(ACCOUNTS_LAUNCHER).display()
            ));
        }
        Ok(notes)
    }

    /// Write each account's launcher as this larch writes it, where an earlier
    /// larch wrote the one that is there. Returns what the operator should
    /// know.
    ///
    /// # Errors
    ///
    /// Returns why the accounts or a launcher can't be read or written.
    pub fn renew_launchers(&self) -> Result<Vec<String>, String> {
        let mut notes = Vec::new();
        let document = self.document()?;
        let mut hosts = self.vendors.iter().copied();
        let host = hosts.find(|vendor| vendor.role() == AccountRole::Host);
        let Some(host) = host.filter(|_| !document.entries.is_empty()) else {
            return Ok(notes);
        };
        let state = self.state()?;
        let _lock = lock_evidence(&self.evidence()?)?;
        let launchers = Launchers {
            state: &state,
            user_home: self.user_home,
        };
        for entry in &document.entries {
            let Some(home) = entry.homes.get(host.key()) else {
                continue;
            };
            let name = launcher_name(host, &entry.label);
            let text = account_launcher(self.vendors, host, &entry.label, home, self.user_home);
            if launchers.renew(&name, &text)? {
                notes.push(format!(
                    "~/{LAUNCHER_DIRECTORY}/{name} was updated: a session it starts names its account"
                ));
            }
        }
        Ok(notes)
    }

    async fn done(&self, setup: &Setup, notes: Vec<String>) -> Result<SetupReport, String> {
        let mut setup = setup.clone();
        setup.stage = Stage::Done;
        self.save(&setup)?;
        self.report(&setup, &self.document()?, notes).await
    }
}

const CHANGED: &str = "a sign-in changed after it was read, so no earlier answer counts for it";

fn cannot_tell(why: &str) -> String {
    format!(
        "larch can't tell now who is signed in: {why}. Nothing was changed; run the command again"
    )
}

fn no_sign_in(vendor: &dyn AccountVendor) -> String {
    format!("that directory has no {} sign-in", vendor.display_name())
}

/// Whether nothing is at `home`, or a directory with nothing in it.
fn is_free(home: &Path) -> bool {
    match fs::symlink_metadata(home) {
        Err(error) => error.kind() == io::ErrorKind::NotFound,
        Ok(metadata) => {
            metadata.is_dir()
                && fs::read_dir(home).is_ok_and(|mut entries| entries.next().is_none())
        }
    }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::ACCOUNTS_FILE;

    /// Someone else takes the entry out while larch does, to the same text.
    #[test]
    fn only_the_file_larch_put_there_counts_as_its_own_change() {
        const BOTH: &str = "[accounts.one]\nclaude = \"/a/b\"\n[accounts.two]\nclaude = \"/c/d\"\n";
        let root = tempfile::tempdir().expect("root");
        let home = fs::canonicalize(root.path()).expect("home");
        let vendors = larch_core::account_vendors();
        let engine = SetupEngine {
            vendors: &vendors,
            user_home: &home,
            variable: &|name| (name == "HOME").then(|| home.clone().into_os_string()),
            interface: Interface::Terminal,
            in_use: &|_| Ok(None),
        };
        let file = home.join(ACCOUNTS_FILE);
        let state = engine.state().expect("state");
        for directory in [file.parent().expect("parent"), &state] {
            private_directories(directory).expect("directory");
        }
        // Put a new file there, as an editor does.
        let put = |text: &str| {
            fs::write(home.join("new"), text).expect("new");
            fs::rename(home.join("new"), &file).expect("put");
        };
        put(BOTH);
        let document = engine.document().expect("document");
        let mut setup = engine.of_logins(&document, Purpose::Remove, Vec::new(), false);
        setup.labels = vec!["two".to_owned()];
        setup.entry = document.entry("two").expect("entry");
        let without = |source: &str| without_entry(source, "two");
        let kept = || engine.load().expect("read").expect("an operation");

        let meanwhile = |source: &str| {
            let text = without(source)?;
            put(&text);
            Ok(text)
        };
        let refused = engine
            .edit(&setup, &document, meanwhile)
            .expect_err("changed meanwhile");
        assert!(refused.contains("was changed meanwhile"), "{refused}");
        assert_eq!(kept().written, Written::No);
        let now = engine.document().expect("document");
        assert!(now.entry("two").is_none());
        engine
            .refuse_changed(&kept(), &now)
            .expect_err("another's change");

        // Interrupted once the new text was on the disk: larch's own file
        // counts, and another one that says the same doesn't.
        setup.written = Written::Begun {
            document: now.identity.clone(),
            file: now.file.expect("a file"),
        };
        engine.refuse_changed(&setup, &now).expect("its own");
        fs::copy(&file, home.join("copy")).expect("copy");
        fs::rename(home.join("copy"), &file).expect("put");
        let now = engine.document().expect("document");
        engine
            .refuse_changed(&setup, &now)
            .expect_err("another file");
    }
}
