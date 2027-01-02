//! Choosing the entry a run uses and each vendor's account in it.

use super::{
    AccountEntry, AccountKind, AccountRole, AccountRoute, AccountVendor, AccountsDocument,
    LARCH_ACCOUNT_ENV, NO_ACCOUNTS_DOCUMENT,
};
use crate::hex_lower;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
};

/// A directory's identity on its file system: device and inode.
pub type DirectoryIdentity = (u64, u64);

/// What the invoking process gives the selection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AccountRequest {
    /// Whether the host vendor runs this command.
    pub hosted: bool,
    /// The host's configuration variable exactly as set, when nonempty.
    pub host_setting: Option<OsString>,
    /// `LARCH_ACCOUNT`, when nonempty.
    pub selector: Option<String>,
    /// Each external vendor's home variable, when nonempty, by vendor key.
    pub ambient_homes: BTreeMap<&'static str, PathBuf>,
    /// Vendors with a usable key variable, by vendor key.
    pub ambient_keys: Vec<&'static str>,
    pub user_home: PathBuf,
}

/// Where a vendor's calls sign in from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VendorHome {
    /// The entry's home, which must hold a login.
    Managed(PathBuf),
    /// No accounts are configured: the vendor's ordinary home.
    Ordinary(PathBuf),
    /// The entry leaves this vendor out.
    Omitted,
}

/// One vendor's part of the decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VendorAccount {
    pub home: VendorHome,
    pub route: AccountRoute,
    /// Why, in words that carry no path or label.
    pub reason: &'static str,
}

/// The one account decision of a run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AccountDecision {
    /// The selected entry's label; `None` without configured accounts.
    pub label: Option<String>,
    /// The selected entry's kind; `None` without configured accounts.
    pub kind: Option<AccountKind>,
    /// The host's configuration variable for every host child: as the
    /// invoking session spells it, since a login can depend on the spelling.
    pub host_setting: Option<OsString>,
    pub vendors: BTreeMap<&'static str, VendorAccount>,
    /// [`AccountsDocument::identity`] of the file it was made from.
    pub document: String,
    /// The vendors of each entry of that file, by label.
    pub configured: BTreeMap<String, Vec<&'static str>>,
    /// The kind of each classified entry of that file, by label.
    pub kinds: BTreeMap<String, AccountKind>,
}

impl AccountDecision {
    #[must_use]
    pub const fn is_managed(&self) -> bool {
        self.label.is_some()
    }

    /// A digest of what was selected: the entry's label, its kind and each
    /// vendor's home. A change of anything else in the operator's file leaves
    /// it as it is.
    #[must_use]
    pub fn mark(&self) -> String {
        let Some(label) = &self.label else {
            return NO_ACCOUNTS_DOCUMENT.to_owned();
        };
        let kind = self.kind.map_or("", AccountKind::as_str);
        let mut digest = Sha256::new();
        for part in [label, kind] {
            digest.update(part);
            digest.update([0]);
        }
        for key in self.vendors.keys() {
            if let Some(home) = self.managed_home(key) {
                digest.update(key);
                digest.update([0]);
                digest.update(home.as_os_str().as_encoded_bytes());
                digest.update([0]);
            }
        }
        hex_lower(&digest.finalize())
    }

    #[must_use]
    pub fn vendor(&self, key: &str) -> Option<&VendorAccount> {
        self.vendors.get(key)
    }

    /// The home a managed launch of `key` runs under.
    #[must_use]
    pub fn managed_home(&self, key: &str) -> Option<&Path> {
        match &self.vendor(key)?.home {
            VendorHome::Managed(home) => Some(home),
            VendorHome::Ordinary(_) | VendorHome::Omitted => None,
        }
    }
}

/// Why no account can be selected. Its text names no path and no label, so
/// that a log or a brief may hold it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SelectionError {
    /// `LARCH_ACCOUNT` is set, and no accounts are configured.
    NothingConfigured,
    /// `LARCH_ACCOUNT` names no entry.
    UnknownLabel,
    /// No entry has the invoking configuration directory.
    UnmatchedHost,
    /// A root command outside the host, with no selector.
    SelectorRequired,
    /// The selector names another entry than the invoking session's.
    SelectorConflict,
    /// The entry is neither called private or corporate nor says which it is.
    Unclassified,
    /// The entry's directory is missing or can't be read.
    MissingHome { vendor: &'static str },
    /// Two entries' directories are the same one.
    SharedHome { vendor: &'static str },
    /// An exported home disagrees with the entry's.
    HomeConflict {
        vendor: &'static str,
        variable: &'static str,
    },
}

impl fmt::Display for SelectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const FILE: &str = "~/.config/larch/larch.toml";
        match self {
            Self::NothingConfigured => write!(
                formatter,
                "{LARCH_ACCOUNT_ENV} is set, but {FILE} configures no accounts; unset it or add the account"
            ),
            Self::UnknownLabel => write!(
                formatter,
                "{FILE} has no account of the name in {LARCH_ACCOUNT_ENV}"
            ),
            Self::UnmatchedHost => write!(
                formatter,
                "no account in {FILE} has this session's Claude configuration directory; add it, or start Claude under a configured one"
            ),
            Self::SelectorRequired => write!(
                formatter,
                "accounts are configured, and this command does not run under Claude; set {LARCH_ACCOUNT_ENV} to an account's name"
            ),
            Self::SelectorConflict => write!(
                formatter,
                "{LARCH_ACCOUNT_ENV} names another account than this session's Claude configuration directory; unset one of them"
            ),
            Self::Unclassified => write!(
                formatter,
                "this account isn't marked as private or corporate, so larch signs in to nothing under it; add `type = \"private\"` or `type = \"corporate\"` to it in {FILE}"
            ),
            Self::MissingHome { vendor } => write!(
                formatter,
                "this account's {vendor} directory is missing or can't be read; larch uses no other in its place"
            ),
            Self::SharedHome { vendor } => write!(
                formatter,
                "two accounts have the same {vendor} directory under two spellings"
            ),
            Self::HomeConflict { vendor, variable } => write!(
                formatter,
                "{variable} selects another {vendor} login than this account's; unset it"
            ),
        }
    }
}

impl Error for SelectionError {}

/// Select the entry and each vendor's account.
///
/// `identify` reads a directory's file-system identity, `None` when it is not
/// a readable directory. `stored` reads how an ordinary home's credential
/// signs in.
///
/// # Errors
///
/// Returns why nothing can be selected. A failure never picks another entry.
pub fn select(
    document: &AccountsDocument,
    request: &AccountRequest,
    vendors: &[&'static dyn AccountVendor],
    identify: &dyn Fn(&Path) -> Option<DirectoryIdentity>,
    stored: &dyn Fn(&dyn AccountVendor, &Path) -> AccountRoute,
) -> Result<AccountDecision, SelectionError> {
    if document.entries.is_empty() {
        if request.selector.is_some() {
            return Err(SelectionError::NothingConfigured);
        }
        return Ok(AccountDecision {
            document: document.identity.clone(),
            ..unconfigured(request, vendors, stored)
        });
    }
    refuse_shared_homes(document, vendors, identify)?;
    let entry = select_entry(document, request, vendors, identify)?;
    let kind = entry.kind.ok_or(SelectionError::Unclassified)?;
    let mut accounts = BTreeMap::new();
    for vendor in vendors {
        let key = vendor.key();
        let Some(home) = entry.homes.get(key) else {
            accounts.insert(
                key,
                VendorAccount {
                    home: VendorHome::Omitted,
                    route: AccountRoute::Unknown,
                    reason: "the selected account leaves this vendor out",
                },
            );
            continue;
        };
        if let (Some(ambient), Some(variable)) =
            (request.ambient_homes.get(key), vendor.home_variable())
            && vendor.role() == AccountRole::External
            && ambient != home
            && (identify(ambient).is_none() || identify(ambient) != identify(home))
        {
            return Err(SelectionError::HomeConflict {
                vendor: vendor.display_name(),
                variable,
            });
        }
        accounts.insert(
            key,
            VendorAccount {
                home: VendorHome::Managed(home.clone()),
                route: AccountRoute::Login,
                reason: "the selected account's own login",
            },
        );
    }
    Ok(AccountDecision {
        label: Some(entry.label.clone()),
        kind: Some(kind),
        host_setting: host_setting(entry, request, vendors),
        vendors: accounts,
        document: document.identity.clone(),
        configured: document
            .entries
            .iter()
            .map(|entry| (entry.label.clone(), entry.homes.keys().copied().collect()))
            .collect(),
        kinds: document
            .entries
            .iter()
            .filter_map(|entry| Some((entry.label.clone(), entry.kind?)))
            .collect(),
    })
}

/// The host variable for the entry's children. The host reads its default
/// directory differently when the variable names it, so an entry of the
/// default directory leaves the variable unset outside a session.
fn host_setting(
    entry: &AccountEntry,
    request: &AccountRequest,
    vendors: &[&'static dyn AccountVendor],
) -> Option<OsString> {
    if request.hosted || request.host_setting.is_some() {
        return request.host_setting.clone();
    }
    let host = host(vendors)?;
    let home = entry.homes.get(host.key())?;
    (*home != host.default_home(&request.user_home)).then(|| home.clone().into_os_string())
}

fn host(vendors: &[&'static dyn AccountVendor]) -> Option<&'static dyn AccountVendor> {
    vendors
        .iter()
        .copied()
        .find(|vendor| vendor.role() == AccountRole::Host)
}

fn refuse_shared_homes(
    document: &AccountsDocument,
    vendors: &[&'static dyn AccountVendor],
    identify: &dyn Fn(&Path) -> Option<DirectoryIdentity>,
) -> Result<(), SelectionError> {
    for vendor in vendors {
        let mut seen = BTreeSet::new();
        for entry in &document.entries {
            let Some(directory) = entry
                .homes
                .get(vendor.key())
                .and_then(|home| identify(home))
            else {
                continue;
            };
            if !seen.insert(directory) {
                return Err(SelectionError::SharedHome {
                    vendor: vendor.display_name(),
                });
            }
        }
    }
    Ok(())
}

fn select_entry<'a>(
    document: &'a AccountsDocument,
    request: &AccountRequest,
    vendors: &[&'static dyn AccountVendor],
    identify: &dyn Fn(&Path) -> Option<DirectoryIdentity>,
) -> Result<&'a AccountEntry, SelectionError> {
    let named = match &request.selector {
        Some(label) => Some(
            document
                .entries
                .iter()
                .find(|entry| entry.label == *label)
                .ok_or(SelectionError::UnknownLabel)?,
        ),
        None => None,
    };
    let Some(host) = host(vendors) else {
        return named.ok_or(SelectionError::SelectorRequired);
    };
    let home_of = |entry: &AccountEntry| -> Result<DirectoryIdentity, SelectionError> {
        entry
            .homes
            .get(host.key())
            .and_then(|home| identify(home))
            .ok_or_else(|| SelectionError::MissingHome {
                vendor: host.display_name(),
            })
    };
    if !request.hosted && request.host_setting.is_none() {
        let entry = named.ok_or(SelectionError::SelectorRequired)?;
        home_of(entry)?;
        return Ok(entry);
    }
    // Outside a session a leftover host variable selects nothing by itself.
    if !request.hosted && named.is_none() {
        return Err(SelectionError::SelectorRequired);
    }
    let invoking = request
        .host_setting
        .as_ref()
        .map_or_else(|| host.default_home(&request.user_home), PathBuf::from);
    let selected = identify(&invoking).ok_or(SelectionError::UnmatchedHost)?;
    if let Some(entry) = named {
        return if home_of(entry)? == selected {
            Ok(entry)
        } else {
            Err(SelectionError::SelectorConflict)
        };
    }
    document
        .entries
        .iter()
        .find(|entry| home_of(entry).ok() == Some(selected))
        .ok_or(SelectionError::UnmatchedHost)
}

fn unconfigured(
    request: &AccountRequest,
    vendors: &[&'static dyn AccountVendor],
    stored: &dyn Fn(&dyn AccountVendor, &Path) -> AccountRoute,
) -> AccountDecision {
    let vendors = vendors
        .iter()
        .map(|vendor| {
            let key = vendor.key();
            let ambient = match vendor.role() {
                AccountRole::Host => request.host_setting.as_ref().map(PathBuf::from),
                AccountRole::External => request.ambient_homes.get(key).cloned(),
            };
            let home = ambient.unwrap_or_else(|| vendor.default_home(&request.user_home));
            let (route, reason) = if request.ambient_keys.contains(&key) {
                (
                    AccountRoute::ApiKey,
                    "an exported API key, which larch prefers to a stored login; unset it to use the login",
                )
            } else {
                match stored(*vendor, &home) {
                    AccountRoute::ApiKey => (AccountRoute::ApiKey, "a stored API key"),
                    AccountRoute::Login => (AccountRoute::Login, "the stored login"),
                    AccountRoute::Unknown => (
                        AccountRoute::Unknown,
                        "the vendor's ordinary sign-in, whose kind larch can't tell",
                    ),
                }
            };
            (
                key,
                VendorAccount {
                    home: VendorHome::Ordinary(home),
                    route,
                    reason,
                },
            )
        })
        .collect();
    AccountDecision {
        host_setting: request.host_setting.clone(),
        vendors,
        ..AccountDecision::default()
    }
}
