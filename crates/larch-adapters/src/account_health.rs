//! Asking each selected login who it is and whether it works.
//!
//! An inspection starts the vendor's own status command through the process
//! runner, under the environment a real call gets, and asks no model. The
//! first identity seen for a login is kept, as evidence that names no one, in
//! a private file of the operator's state directory. A later inspection that
//! finds someone else is a mismatch until the operator removes the entry.

use crate::{
    PathIntent, TemporaryRoot,
    accounts::{
        AccountError, PrivateRecord, decided_home, find_on_path, require_account, vendor_scope,
    },
    atomic_write_utf8_in,
    vendor_auth::ProbeUpdateLock,
};
use larch_core::{
    ChildEnvironment, ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessRequest,
    VendorProgram, account_vendor,
    accounts::{
        AccountDecision, AccountHealth, AccountIdentity, AccountRole, AccountVendor,
        CLAUDE_HOST_ENV, judge,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs, io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const EVIDENCE_FILE: &str = "larch/accounts.json";
const EVIDENCE_SCHEMA: u32 = 1;
const OUTPUT_LIMIT: usize = 1024 * 1024;
/// How often one admission asks a login that changes while it is asked.
const ASKS: u32 = 3;

/// Evidence of confirmed identities, by label and vendor key.
pub(crate) type Identities = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EvidenceFile {
    schema: u32,
    accounts: Identities,
}

/// One login's state. Only [`Self::line`] may go to a log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountReport {
    /// The vendor's registry key, and the name an operator reads.
    pub key: &'static str,
    pub name: &'static str,
    pub health: AccountHealth,
    /// Private: for the operator's own confirmation alone.
    pub identity: Option<AccountIdentity>,
    /// Another label already has this identity.
    pub duplicate: bool,
}

impl AccountReport {
    /// Whether work may start on this login.
    #[must_use]
    pub const fn is_usable(&self) -> bool {
        self.health.is_usable() && !self.duplicate
    }

    /// The state in one line that names no path, label or identity.
    #[must_use]
    pub fn line(&self) -> String {
        let Self { key, name, .. } = self;
        if self.duplicate {
            return format!(
                "account {key} duplicate-identity: two accounts are signed in to {name} as the same user and workspace; sign one of them in as another"
            );
        }
        let why = match self.health {
            AccountHealth::Healthy { expiry_known: true } => String::new(),
            AccountHealth::Healthy {
                expiry_known: false,
            } => ": the login's expiry is unknown".to_owned(),
            AccountHealth::Expiring { at } => format!(
                ": the login ends at Unix time {at}, within seven days; sign in to {name} again before then"
            ),
            AccountHealth::SignedOut => {
                format!(": sign in to {name} in this account's own directory")
            }
            AccountHealth::IdentityMismatch => format!(
                ": {name} is signed in as someone else than before; sign in as the same user and workspace"
            ),
            AccountHealth::Unconfirmed => format!(
                ": {name} was signed in to anew and no one confirmed who that is; sign in to it by /larch-accounts and confirm it"
            ),
            AccountHealth::Unsupported => {
                format!(": {name} is not signed in by its own login; sign in, or update {name}")
            }
            AccountHealth::Unavailable => {
                format!(": {name} could not be started under this account")
            }
            AccountHealth::Indeterminate => {
                format!(": {name} did not say who is signed in; update {name}, then try again")
            }
        };
        format!("account {key} {}{why}", self.health.as_str())
    }
}

/// Whether `line`, which begins as [`AccountReport::line`] does, names a state that only a
/// person ends, who signs in. One that says to try again names none.
#[must_use]
pub fn needs_login(line: &str) -> bool {
    let state = line
        .strip_prefix("account ")
        .and_then(|rest| rest.split_once(' '))
        .map_or("", |(_, rest)| rest);
    let state = state.split([':', ' ']).next().unwrap_or("");
    let needing = [
        AccountHealth::SignedOut,
        AccountHealth::IdentityMismatch,
        AccountHealth::Unconfirmed,
        AccountHealth::Unsupported,
    ];
    state == "duplicate-identity" || needing.iter().any(|health| state == health.as_str())
}

/// The operator's private evidence file.
#[must_use]
pub fn evidence_path(variable: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |name: &str| {
        variable(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".local/state")))
        .map(|state| state.join(EVIDENCE_FILE))
}

/// What one vendor's inspection printed, or `None` when it could not be run to
/// an end.
pub type Answer<'a> = Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;

/// Runs one vendor's inspection.
pub type Ask<'a> = dyn Fn(&'static dyn AccountVendor) -> Answer<'a> + Send + Sync + 'a;

/// Inspect the selected account's login of each of `vendors` it has.
///
/// The identity of a login seen for the first time is kept. Without configured
/// accounts there is nothing to inspect.
///
/// # Errors
///
/// Returns when the evidence file can't be read or written: an identity that
/// can't be checked is not assumed.
pub async fn inspect_vendors(
    vendors: &[&'static dyn AccountVendor],
    decision: &AccountDecision,
    evidence: &Path,
    now: u64,
    ask: &Ask<'_>,
) -> Result<Vec<AccountReport>, String> {
    let Some(label) = &decision.label else {
        return Ok(Vec::new());
    };
    let mut answers = Vec::new();
    for vendor in vendors {
        if decision.managed_home(vendor.key()).is_some() {
            answers.push((*vendor, ask(*vendor).await));
        }
    }
    if answers.is_empty() {
        return Ok(Vec::new());
    }
    // Held from the reading to the writing, and never while a vendor answers.
    let _lock = lock_evidence(evidence)?;
    let mut recorded = read_evidence(evidence)?;
    let mut reports = Vec::new();
    let mut changed = false;
    // An entry the operator renamed or removed holds no login any more. What
    // is recorded of it stays: this decision may be of an earlier file.
    let mut identities = recorded.clone();
    identities.retain(|label, vendors| {
        let configured = decision.configured.get(label);
        vendors.retain(|key, _| {
            configured.is_some_and(|keys| keys.iter().any(|configured| configured == key))
        });
        !vendors.is_empty()
    });
    for (vendor, printed) in answers {
        let key = vendor.key();
        let (health, identity) = printed.map_or((AccountHealth::Unavailable, None), |printed| {
            let reading = vendor.read_inspection(&printed);
            let confirmed = identities
                .get(label)
                .and_then(|vendors| vendors.get(key))
                .map(String::as_str);
            (judge(&reading, confirmed, now), reading.identity)
        });
        let seen = identity
            .as_ref()
            .filter(|_| health.is_usable())
            .map(AccountIdentity::evidence);
        let duplicate = seen.as_ref().is_some_and(|seen| {
            identities
                .iter()
                .any(|(other, vendors)| other != label && vendors.get(key) == Some(seen))
        });
        if let Some(seen) = seen.filter(|_| !duplicate) {
            for identities in [&mut identities, &mut recorded] {
                let vendors = identities.entry(label.clone()).or_default();
                changed |= vendors.insert(key.to_owned(), seen.clone()).is_none();
            }
        }
        reports.push(AccountReport {
            key,
            name: vendor.display_name(),
            health,
            identity,
            duplicate,
        });
    }
    if changed {
        write_evidence(evidence, recorded)?;
    }
    Ok(reports)
}

/// What an operation learns of its vendors before it starts work.
#[derive(Clone, Debug, Default)]
pub struct AccountAdmission {
    /// Why each vendor that can't be used can't, by registry key. A reason
    /// names the way to repair it and nothing private.
    pub refused: BTreeMap<&'static str, String>,
    /// Those of them that nobody is signed in to as they should be: no outage.
    pub signed_out: BTreeSet<&'static str>,
    /// Lines on logins that still work and soon won't.
    pub warnings: Vec<String>,
    /// The evidence of each usable login's identity. Private.
    pub identities: BTreeMap<&'static str, String>,
}

impl AccountAdmission {
    /// Take what one login was found to be, and keep a usable one as confirmed
    /// in the state `scope` names.
    fn take(
        &mut self,
        report: AccountReport,
        decision: &AccountDecision,
        evidence: Option<&Path>,
        scope: &str,
    ) {
        if !report.is_usable() {
            if report.duplicate || report.health.is_repaired_by_sign_in() {
                self.signed_out.insert(report.key);
            }
            self.refused.insert(report.key, report.line());
            return;
        }
        if matches!(report.health, AccountHealth::Expiring { .. }) {
            self.warnings.push(report.line());
        }
        if let Some(identity) = report.identity {
            self.identities.insert(report.key, identity.evidence());
        }
        if let (Some(evidence), Some(home)) = (evidence, decision.managed_home(report.key))
            && let Ok(record) = PrivateRecord::confirmed_login(evidence, report.key, home)
        {
            // Without the record the next launch asks again.
            let _ = record.write(&confirmation(decision, scope));
        }
    }
}

/// Check `programs` before an operation starts work.
///
/// An account must be selected and have each vendor, and each login must work
/// and still be the one `evidence` keeps, at [`evidence_path`]. `decision` must
/// be this process's own, since the runner launches by that. Without
/// configured accounts all are admitted.
pub async fn admit_accounts<R: ExternalProcessRunner>(
    runner: &R,
    decision: &Result<AccountDecision, AccountError>,
    programs: &[VendorProgram],
    evidence: Option<&Path>,
    cancellation: &dyn ProcessCancellation,
) -> AccountAdmission {
    let vendors: Vec<_> = programs
        .iter()
        .map(|program| account_vendor(*program))
        .collect();
    let ask = |vendor: &'static dyn AccountVendor| -> Answer<'_> {
        let program = programs
            .iter()
            .copied()
            .find(|program| account_vendor(*program).key() == vendor.key());
        Box::pin(async move { ask(runner, program?, cancellation).await })
    };
    admit_vendors(&vendors, decision, evidence, &ask).await
}

/// [`admit_accounts`] for any registered vendors.
pub async fn admit_vendors(
    vendors: &[&'static dyn AccountVendor],
    decision: &Result<AccountDecision, AccountError>,
    evidence: Option<&Path>,
    ask: &Ask<'_>,
) -> AccountAdmission {
    let mut admission = AccountAdmission::default();
    let mut present = Vec::new();
    for vendor in vendors {
        match require_account(decision, *vendor) {
            Ok(()) => present.push(*vendor),
            Err(why) => {
                admission.refused.insert(vendor.key(), why);
            }
        }
    }
    let Some(selected) = decision
        .as_ref()
        .ok()
        .filter(|decision| decision.is_managed())
    else {
        return admission;
    };
    let path = env::var(ChildEnvironment::Path.name()).ok();
    let scope = |vendor: &dyn AccountVendor| vendor_scope(decision, vendor, path.as_deref());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    // An answer counts only for the login, executable and failure mark that
    // are there after it as before it: another one is asked again.
    for _ in 0..ASKS {
        let before: BTreeMap<_, _> = present
            .iter()
            .map(|vendor| (vendor.key(), scope(*vendor)))
            .collect();
        let inspected = match evidence {
            Some(evidence) => inspect_vendors(&present, selected, evidence, now, ask).await,
            None => Err("HOME is not set".to_owned()),
        };
        let reports = match inspected {
            Ok(reports) => reports,
            Err(why) => {
                for vendor in present {
                    admission.refused.insert(vendor.key(), why.clone());
                }
                return admission;
            }
        };
        present.retain(|vendor| before.get(vendor.key()) != Some(&scope(*vendor)));
        for report in reports {
            if present.iter().all(|vendor| vendor.key() != report.key)
                && let Some(scope) = before.get(report.key)
            {
                admission.take(report, selected, evidence, scope);
            }
        }
        if present.is_empty() {
            break;
        }
    }
    for vendor in present {
        admission.refused.insert(
            vendor.key(),
            format!(
                "account {} unavailable: its login or its CLI kept changing while it was asked; try again",
                vendor.key()
            ),
        );
    }
    admission
}

/// What a confirmed login is recorded as: the account, and the state that any
/// change of its login changes.
fn confirmation(decision: &AccountDecision, scope: &str) -> String {
    format!("{} {scope}", decision.label.as_deref().unwrap_or_default())
}

/// Whether the identity of `decision`'s login to `vendor` is recorded.
fn has_identity(evidence: &Path, decision: &AccountDecision, vendor: &str) -> bool {
    let label = decision.label.as_deref().unwrap_or_default();
    read_evidence(evidence).is_ok_and(|accounts| {
        let vendors = accounts.get(label);
        vendors.is_some_and(|vendors| vendors.contains_key(vendor))
    })
}

/// How often the host's login is asked when its answer can't be read.
const HOST_ASKS: u32 = 2;

/// Confirm who the host's own login is before another vendor is used beside
/// it: a session may have been signed in anew as someone of the other kind,
/// and no file shows that.
///
/// That no one is signed in, or that the host isn't installed, is an answer
/// only outside a session, which something signs in.
async fn confirm_host<R: ExternalProcessRunner>(
    runner: &R,
    decision: &Result<AccountDecision, AccountError>,
    evidence: Option<&Path>,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), String> {
    let program = VendorProgram::Claude;
    let host = account_vendor(program);
    let in_session = env::var_os(CLAUDE_HOST_ENV).is_some_and(|set| !set.is_empty());
    let path = env::var_os(ChildEnvironment::Path.name()).unwrap_or_default();
    if !in_session && find_on_path(host, &path).is_none() {
        return Ok(());
    }
    let mut refused = Ok(());
    for _ in 0..HOST_ASKS {
        let signed_in = Mutex::new(None);
        let asked = |_: &'static dyn AccountVendor| -> Answer<'_> {
            Box::pin(async {
                let printed = ask(runner, program, cancellation).await;
                let said = printed
                    .as_ref()
                    .and_then(|printed| host.read_inspection(printed).signed_in);
                *signed_in.lock().unwrap_or_else(PoisonError::into_inner) = said;
                printed
            })
        };
        let admission = admit_vendors(&[host], decision, evidence, &asked).await;
        let Some(why) = admission.refused.get(host.key()) else {
            return Ok(());
        };
        refused = Err(why.clone());
        let said = *signed_in.lock().unwrap_or_else(PoisonError::into_inner);
        match said {
            Some(false) if !in_session => return Ok(()),
            Some(_) => break,
            None => {}
        }
    }
    refused
}

/// Confirm the login of one managed launch, unless nothing changed since it
/// was last confirmed.
///
/// A vendor whose login no file shows is asked before each launch, and so is
/// one whose confirmed identity is lost.
///
/// # Errors
///
/// Returns why the login may not be used, with nothing private.
pub async fn confirm_login<R: ExternalProcessRunner>(
    runner: &R,
    decision: AccountDecision,
    program: VendorProgram,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), String> {
    let vendor = account_vendor(program);
    let evidence = evidence_path(&|name| env::var_os(name));
    let decision = Ok(decision);
    if vendor.role() == AccountRole::External
        && decision.as_ref().is_ok_and(AccountDecision::is_managed)
    {
        confirm_host(runner, &decision, evidence.as_deref(), cancellation).await?;
    }
    if let (Some(home), Some(evidence)) = (decided_home(&decision, vendor), &evidence)
        && vendor.credential_file(&home).is_some()
        && let Ok(decision) = &decision
        && has_identity(evidence, decision, vendor.key())
        && let Ok(record) = PrivateRecord::confirmed_login(evidence, vendor.key(), &home)
    {
        let path = env::var(ChildEnvironment::Path.name()).ok();
        let scope = vendor_scope(&Ok(decision.clone()), vendor, path.as_deref());
        if record.proves(&confirmation(decision, &scope)) {
            return Ok(());
        }
    }
    let admission = admit_accounts(
        runner,
        &decision,
        &[program],
        evidence.as_deref(),
        cancellation,
    )
    .await;
    admission
        .refused
        .get(vendor.key())
        .map_or(Ok(()), |why| Err(why.clone()))
}

/// Whether `request` is the question [`admit_accounts`] asks a login, which
/// needs no login confirmed before it.
#[must_use]
pub fn is_inspection(request: &ProcessRequest, program: VendorProgram) -> bool {
    inspection_request(program).is_some_and(|inspection| {
        inspection.arguments() == request.arguments() && inspection.stdin() == request.stdin()
    })
}

/// Ask one login, or `None` when its command could not be run to an end or its
/// answer can't be trusted.
async fn ask<R: ExternalProcessRunner>(
    runner: &R,
    program: VendorProgram,
    cancellation: &dyn ProcessCancellation,
) -> Option<String> {
    let output = runner
        .run(inspection_request(program)?, cancellation)
        .await
        .ok()?;
    if output.stdout_truncated() {
        return None;
    }
    let printed = String::from_utf8_lossy(output.stdout()).into_owned();
    // A command may fail to say that no one is signed in, and never says by a
    // failure that someone is.
    let signed_in = account_vendor(program).read_inspection(&printed).signed_in;
    (output.status().success() || signed_in != Some(true)).then_some(printed)
}

fn inspection_request(program: VendorProgram) -> Option<ProcessRequest> {
    let vendor = account_vendor(program);
    let inspection = vendor.inspection();
    let arguments = vendor
        .launcher()
        .map(|(_, argument)| argument)
        .into_iter()
        .chain(inspection.arguments);
    let request = ProcessRequest::new(
        ExternalProgram::Vendor(program),
        arguments,
        std::env::temp_dir(),
        inspection.timeout,
        Duration::from_secs(1),
        NonZeroUsize::new(OUTPUT_LIMIT)?,
    )
    .ok()?
    .with_environment(ChildEnvironment::NoOpenBrowser, "1")
    .with_stdin(inspection.stdin)
    .with_stdin_hold(inspection.stdin_hold);
    Some(request)
}

/// Take the lock over the evidence file, making its directory when needed.
pub(crate) fn lock_evidence(path: &Path) -> Result<ProbeUpdateLock, String> {
    lock_accounts(path.parent().unwrap_or(path))
}

/// Take the lock over the accounts whose evidence is in `directory`.
///
/// An account setup holds it from its last look at who works under an account to
/// its change of that account, so whoever begins such work records it under
/// this lock.
///
/// # Errors
///
/// Returns why it can't be taken.
pub fn lock_accounts(directory: &Path) -> Result<ProbeUpdateLock, String> {
    let failed =
        |why: &str| format!("larch's private record of account identities can't be locked: {why}");
    fs::create_dir_all(directory).map_err(|error| failed(&error.kind().to_string()))?;
    let root = TemporaryRoot::resolve(Some(directory)).map_err(|_| failed("unsafe directory"))?;
    let lock = root
        .confine(root.path().join("accounts.lock"), PathIntent::Cache)
        .map_err(|_| failed("unsafe file"))?;
    ProbeUpdateLock::acquire(&lock).map_err(|_| failed("no lock"))
}

/// The accounts recorded to be signed in to `vendor` as `identity`, by the
/// operator's private evidence at `path`. One of them may be configured no more.
///
/// # Errors
///
/// Returns when that can't be read.
pub fn identity_holders(path: &Path, vendor: &str, identity: &str) -> Result<Vec<String>, String> {
    let identities = read_evidence(path)?.into_iter();
    let holders = identities.filter(|(_, vendors)| {
        let held = vendors.get(vendor);
        held.is_some_and(|held| held == identity)
    });
    Ok(holders.map(|(label, _)| label).collect())
}

pub(crate) fn read_evidence(path: &Path) -> Result<Identities, String> {
    use std::os::unix::fs::MetadataExt as _;
    let refuse = || {
        "larch's private record of account identities is damaged or not private; remove accounts.json from larch's state directory to confirm the logins again".to_owned()
    };
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Identities::new()),
        Err(_) => return Err(refuse()),
    };
    if !metadata.is_file()
        || metadata.uid() != nix::unistd::Uid::effective().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(refuse());
    }
    let file: EvidenceFile = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(refuse)?;
    if file.schema == EVIDENCE_SCHEMA {
        Ok(file.accounts)
    } else {
        Err(refuse())
    }
}

/// Change the confirmed identities, under their lock.
pub(crate) fn change_evidence(
    path: &Path,
    change: impl FnOnce(&mut Identities),
) -> Result<(), String> {
    let _lock = lock_evidence(path)?;
    let mut identities = read_evidence(path)?;
    change(&mut identities);
    identities.retain(|_, vendors| !vendors.is_empty());
    write_evidence(path, identities)
}

pub(crate) fn write_evidence(path: &Path, accounts: Identities) -> Result<(), String> {
    let failed = |why: &dyn std::fmt::Display| {
        format!("larch's private record of account identities can't be written: {why}")
    };
    let directory = path.parent().ok_or_else(|| failed(&"no directory"))?;
    fs::create_dir_all(directory).map_err(|error| failed(&error.kind()))?;
    let root = TemporaryRoot::resolve(Some(directory)).map_err(|_| failed(&"unsafe directory"))?;
    let text = serde_json::to_string(&EvidenceFile {
        schema: EVIDENCE_SCHEMA,
        accounts,
    })
    .map_err(|error| failed(&error))?;
    let file = root.path().join(path.file_name().unwrap_or_default());
    atomic_write_utf8_in(&root, &file, &text, true, 0o600).map_err(|_| failed(&"write failed"))
}
