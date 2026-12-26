//! The `[accounts]` table of the operator's `larch.toml`.

use super::{AccountRole, AccountVendor};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fmt,
    path::{Component, Path, PathBuf},
};
use toml::{
    Spanned,
    de::{DeTable, DeValue},
};

/// Top-level tables larch reserves for its general settings. The account
/// reader accepts them and applies nothing of them.
pub const RESERVED_DOMAINS: &[&str] = &[
    "bugs",
    "epics",
    "guardrails",
    "models",
    "prices",
    "roles",
    "storage",
];

const ACCOUNTS: &str = "accounts";
const HOME: &str = "home";
const MAX_LABEL: usize = 64;

/// One pairing: a label, and the home of each vendor it has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountEntry {
    pub label: String,
    /// Each vendor's directory by its key, as an absolute path spelled as the
    /// operator spelled it.
    pub homes: BTreeMap<&'static str, PathBuf>,
    /// The entry's line in the file.
    pub line: usize,
}

/// A read document: its entries, none when it has no `[accounts]`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AccountsDocument {
    pub entries: Vec<AccountEntry>,
    /// A digest of the whole file's text; empty when there is no file.
    pub identity: String,
}

/// One fault of the document, with its line. Its text names no label.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountsFault {
    pub line: usize,
    pub message: String,
    /// The labels the fault is about, for the operator alone.
    pub labels: Vec<String>,
}

impl AccountsFault {
    /// The fault with its labels, for the operator's own terminal and
    /// nothing that is kept.
    #[must_use]
    pub fn for_operator(&self) -> String {
        if self.labels.is_empty() {
            self.to_string()
        } else {
            format!("{self} (account {})", self.labels.join(" and "))
        }
    }
}

impl fmt::Display for AccountsFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {}: {}", self.line, self.message)
    }
}

struct Reader<'a> {
    source: &'a str,
    user_home: &'a Path,
    vendors: &'a [&'static dyn AccountVendor],
    faults: Vec<AccountsFault>,
}

impl Reader<'_> {
    fn line(&self, offset: usize) -> usize {
        self.source
            .bytes()
            .take(offset)
            .filter(|byte| *byte == b'\n')
            .count()
            + 1
    }

    fn fault(&mut self, offset: usize, message: impl Into<String>) {
        self.fault_of(offset, message, &[]);
    }

    fn fault_of(&mut self, offset: usize, message: impl Into<String>, labels: &[&str]) {
        let line = self.line(offset);
        self.faults.push(AccountsFault {
            line,
            message: message.into(),
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
        });
    }

    fn directory(&mut self, key: &str, value: &Spanned<DeValue<'_>>) -> Option<PathBuf> {
        let start = value.span().start;
        let Some(text) = value.get_ref().as_str() else {
            self.fault(start, format!("{key} must be a directory path in quotes"));
            return None;
        };
        let path = match text.strip_prefix("~/") {
            Some(rest) if !rest.starts_with('/') => self.user_home.join(rest),
            Some(_) => PathBuf::new(),
            None => PathBuf::from(text),
        };
        let plain = path.is_absolute()
            && !text.contains(['\n', '\r', '\0'])
            && path
                .components()
                .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
            && path.components().count() > 1;
        if !plain {
            self.fault(
                start,
                format!("{key} must be an absolute path or start with ~/, with no .. in it"),
            );
            return None;
        }
        Some(path)
    }

    fn vendor_home(
        &mut self,
        vendor: &'static dyn AccountVendor,
        value: &Spanned<DeValue<'_>>,
    ) -> Option<PathBuf> {
        let key = vendor.key();
        if vendor.role() == AccountRole::Host {
            return self.directory(key, value);
        }
        let start = value.span().start;
        let Some(fields) = value.get_ref().as_table() else {
            self.fault(
                start,
                format!("{key} must be a table, as {{ home = \"~/...\" }}"),
            );
            return None;
        };
        let mut home = None;
        for (name, field) in fields {
            if name.get_ref() == HOME {
                home = self.directory(&format!("{key}.{HOME}"), field);
            } else {
                self.fault(
                    name.span().start,
                    format!("unknown field {key}.{}", name.get_ref()),
                );
            }
        }
        if !fields.iter().any(|(name, _)| name.get_ref() == HOME) {
            self.fault(start, format!("{key} has no {HOME}"));
        }
        home
    }

    fn entry(&mut self, label: &str, start: usize, table: &DeTable<'_>) -> AccountEntry {
        let mut homes = BTreeMap::new();
        for (name, value) in table {
            let vendor = self
                .vendors
                .iter()
                .copied()
                .find(|vendor| vendor.key() == name.get_ref());
            match vendor {
                Some(vendor) => {
                    if let Some(home) = self.vendor_home(vendor, value) {
                        homes.insert(vendor.key(), home);
                    }
                }
                None => self.fault_of(
                    name.span().start,
                    format!("unknown field {}", name.get_ref()),
                    &[label],
                ),
            }
        }
        for vendor in self.vendors {
            let named = table.iter().any(|(name, _)| name.get_ref() == vendor.key());
            if vendor.role() == AccountRole::Host && !named {
                self.fault_of(
                    start,
                    format!("this account has no {}", vendor.key()),
                    &[label],
                );
            }
        }
        AccountEntry {
            label: label.to_owned(),
            homes,
            line: self.line(start),
        }
    }

    fn accounts(&mut self, value: &Spanned<DeValue<'_>>) -> Vec<AccountEntry> {
        let start = value.span().start;
        let Some(table) = value.get_ref().as_table() else {
            self.fault(start, "accounts must be a table");
            return Vec::new();
        };
        if table.is_empty() {
            self.fault(start, "[accounts] has no entry; add one or remove it");
        }
        let mut entries: Vec<AccountEntry> = Vec::new();
        for (name, value) in table {
            let start = name.span().start;
            let label = name.get_ref();
            if !is_label(label) {
                self.fault(
                    start,
                    "an account label is 1 to 64 letters, digits, - or _, and starts with a letter or digit",
                );
                continue;
            }
            let Some(fields) = value.get_ref().as_table() else {
                self.fault_of(start, "an account must be a table", &[label]);
                continue;
            };
            let entry = self.entry(label, start, fields);
            for earlier in &entries {
                for (key, home) in &entry.homes {
                    if earlier.homes.get(key) == Some(home) {
                        self.faults.push(AccountsFault {
                            line: entry.line,
                            message: format!("two accounts have the same {key} directory"),
                            labels: vec![earlier.label.clone(), entry.label.clone()],
                        });
                    }
                }
            }
            entries.push(entry);
        }
        entries
    }
}

/// Whether `label` can name an entry.
fn is_label(label: &str) -> bool {
    (1..=MAX_LABEL).contains(&label.len())
        && label.as_bytes()[0].is_ascii_alphanumeric()
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Read a whole `larch.toml` and its account entries.
///
/// # Errors
///
/// Returns every fault found, or the one syntax fault that stopped the read.
pub fn parse_accounts(
    source: &str,
    user_home: &Path,
    vendors: &[&'static dyn AccountVendor],
) -> Result<AccountsDocument, Vec<AccountsFault>> {
    let mut reader = Reader {
        source,
        user_home,
        vendors,
        faults: Vec::new(),
    };
    let document = match DeTable::parse(source) {
        Ok(document) => document,
        Err(error) => {
            let start = error.span().map_or(0, |span| span.start);
            // The parser's own words may quote the file's text.
            reader.fault(
                start,
                "this is not valid TOML; nothing after it was checked",
            );
            return Err(reader.faults);
        }
    };
    let mut entries = Vec::new();
    for (name, value) in document.get_ref() {
        if name.get_ref() == ACCOUNTS {
            entries = reader.accounts(value);
        } else if !RESERVED_DOMAINS.contains(&name.get_ref().as_ref()) {
            reader.fault(
                name.span().start,
                format!("unknown setting {}", name.get_ref()),
            );
        }
    }
    if reader.faults.is_empty() {
        Ok(AccountsDocument {
            entries,
            identity: crate::hex_lower(&Sha256::digest(source)),
        })
    } else {
        reader.faults.sort_by_key(|fault| fault.line);
        Err(reader.faults)
    }
}
