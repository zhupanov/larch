//! Asking each selected login who it is and whether it works.
//!
//! An inspection starts the vendor's own status command through the process
//! runner, under the environment a real call gets, and asks no model. The
//! first identity seen for a login is kept, as evidence that names no one, in
//! a private file of the operator's state directory. A later inspection that
//! finds someone else is a mismatch until the operator removes the entry.

use crate::{
    TemporaryRoot,
    accounts::{AccountError, require_vendor},
    atomic_write_utf8_in,
};
use larch_core::{
    ChildEnvironment, ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessRequest,
    VendorProgram, account_vendor,
    accounts::{AccountDecision, AccountHealth, AccountIdentity, AccountVendor, judge},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const EVIDENCE_FILE: &str = "larch/accounts.json";
const EVIDENCE_SCHEMA: u32 = 1;
const OUTPUT_LIMIT: usize = 1024 * 1024;

/// Evidence of confirmed identities, by label and vendor key.
type Identities = BTreeMap<String, BTreeMap<String, String>>;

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

/// Inspect the selected account's login of each of `programs` it has.
///
/// The identity of one seen for the first time is kept. `decision` must be this
/// process's own, since the runner launches by that. Without configured
/// accounts there is nothing to inspect.
///
/// # Errors
///
/// Returns when the evidence file can't be read or written: an identity that
/// can't be checked is not assumed.
pub async fn inspect_accounts<R: ExternalProcessRunner>(
    runner: &R,
    decision: &AccountDecision,
    programs: &[VendorProgram],
    evidence: &Path,
    now: u64,
    cancellation: &dyn ProcessCancellation,
) -> Result<Vec<AccountReport>, String> {
    let vendors: Vec<_> = programs
        .iter()
        .map(|program| account_vendor(*program))
        .collect();
    let ask = async |vendor: &dyn AccountVendor| {
        let program = programs
            .iter()
            .find(|program| account_vendor(**program).key() == vendor.key())?;
        ask(runner, *program, cancellation).await
    };
    inspect_vendors(&vendors, decision, evidence, now, ask).await
}

/// [`inspect_accounts`] for any vendor. `ask` runs one vendor's inspection and
/// returns what it printed, or `None` when it could not be run to an end.
///
/// # Errors
///
/// As [`inspect_accounts`].
pub async fn inspect_vendors(
    vendors: &[&'static dyn AccountVendor],
    decision: &AccountDecision,
    evidence: &Path,
    now: u64,
    ask: impl AsyncFn(&dyn AccountVendor) -> Option<String>,
) -> Result<Vec<AccountReport>, String> {
    let Some(label) = &decision.label else {
        return Ok(Vec::new());
    };
    let mut identities = read_evidence(evidence)?;
    let mut reports = Vec::new();
    let mut changed = false;
    for vendor in vendors {
        let key = vendor.key();
        if decision.managed_home(key).is_none() {
            continue;
        }
        let printed = ask(*vendor).await;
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
            let earlier = identities
                .entry(label.clone())
                .or_default()
                .insert(key.to_owned(), seen);
            changed |= earlier.is_none();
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
        write_evidence(evidence, identities)?;
    }
    Ok(reports)
}

/// What an operation learns of its vendors before it starts work.
#[derive(Clone, Debug, Default)]
pub struct AccountAdmission {
    /// Why each vendor that can't be used can't, by registry key. A reason
    /// names the way to repair it and nothing private.
    pub refused: BTreeMap<&'static str, String>,
    /// Lines on logins that still work and soon won't.
    pub warnings: Vec<String>,
    /// The evidence of each usable login's identity. Private.
    pub identities: BTreeMap<&'static str, String>,
}

/// Check `programs` before an operation starts work.
///
/// An account must be selected and have each vendor, and each login must work
/// and still be the one `evidence` keeps, at [`evidence_path`]. Without configured accounts all are admitted.
pub async fn admit_accounts<R: ExternalProcessRunner>(
    runner: &R,
    decision: &Result<AccountDecision, AccountError>,
    programs: &[VendorProgram],
    evidence: Option<&Path>,
    cancellation: &dyn ProcessCancellation,
) -> AccountAdmission {
    let mut admission = AccountAdmission::default();
    let mut present = Vec::new();
    for program in programs {
        match require_vendor(decision, *program) {
            Ok(()) => present.push(*program),
            Err(why) => {
                admission
                    .refused
                    .insert(account_vendor(*program).key(), why);
            }
        }
    }
    let Some(decision) = decision
        .as_ref()
        .ok()
        .filter(|decision| decision.is_managed())
    else {
        return admission;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let inspected = match evidence {
        Some(evidence) => {
            inspect_accounts(runner, decision, &present, evidence, now, cancellation).await
        }
        None => Err("HOME is not set".to_owned()),
    };
    match inspected {
        Ok(reports) => {
            for report in reports {
                if !report.is_usable() {
                    admission.refused.insert(report.key, report.line());
                    continue;
                }
                if matches!(report.health, AccountHealth::Expiring { .. }) {
                    admission.warnings.push(report.line());
                }
                if let Some(identity) = report.identity {
                    admission.identities.insert(report.key, identity.evidence());
                }
            }
        }
        Err(why) => {
            for program in present {
                admission
                    .refused
                    .insert(account_vendor(program).key(), why.clone());
            }
        }
    }
    admission
}

/// Ask one login, or `None` when its command could not be run to an end.
async fn ask<R: ExternalProcessRunner>(
    runner: &R,
    program: VendorProgram,
    cancellation: &dyn ProcessCancellation,
) -> Option<String> {
    let vendor = account_vendor(program);
    let inspection = vendor.inspection();
    let arguments = vendor
        .launcher_subcommand()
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
    .with_stdin_open_for(inspection.stdin_open);
    let output = runner.run(request, cancellation).await.ok()?;
    Some(String::from_utf8_lossy(output.stdout()).into_owned())
}

fn read_evidence(path: &Path) -> Result<Identities, String> {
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

fn write_evidence(path: &Path, accounts: Identities) -> Result<(), String> {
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
