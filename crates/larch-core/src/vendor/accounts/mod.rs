//! One account decision per run: which login each vendor uses, and why.
//!
//! An operator pairs Claude configurations with Codex and Cursor homes in the
//! `[accounts]` table of `~/.config/larch/larch.toml`. This module owns the
//! pure half: the table's grammar, the selection, and each vendor's account
//! rules behind [`AccountVendor`]. Nothing here names a vendor outside
//! [`vendors`], so a new vendor needs only its own adapter and registration.
//! Files and processes belong to `larch_adapters::accounts`.

mod config;
pub mod edit;
mod health;
mod kind;
mod selection;
pub mod setup;
pub mod signin;
pub mod vendors;

pub use config::{
    AccountEntry, AccountsDocument, AccountsFault, RESERVED_DOMAINS, home_of, is_label,
    parse_accounts,
};
pub use health::{
    AccountHealth, AccountIdentity, AccountReading, LOGIN_EXPIRY_WARNING, UNCONFIRMED, judge,
};
pub use kind::AccountKind;
pub use selection::{
    AccountDecision, AccountRequest, DirectoryIdentity, SelectionError, VendorAccount, VendorHome,
    select,
};

use crate::{StdinHold, implement_epic::cost::prices::Billing};
use std::{
    ffi::OsString,
    fmt::Debug,
    path::{Path, PathBuf},
    time::Duration,
};

/// Names the entry a run uses; larch sets it for every nested larch command.
pub const LARCH_ACCOUNT_ENV: &str = "LARCH_ACCOUNT";
/// Claude Code's configuration directory.
pub const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";
/// Carries [`AccountDecision::mark`] into nested larch commands, so that one
/// run never uses two versions of its account.
pub const LARCH_ACCOUNT_SELECTED_ENV: &str = "LARCH_ACCOUNT_SELECTED";
/// Carries the identity of the operator's whole file into a nested larch of
/// before there was [`LARCH_ACCOUNT_SELECTED_ENV`].
pub const LARCH_ACCOUNTS_DOCUMENT_ENV: &str = "LARCH_ACCOUNTS_DOCUMENT";
/// The value of both where the operator has no file or no account.
pub const NO_ACCOUNTS_DOCUMENT: &str = "none";
/// Set by Claude Code in every command it runs.
pub const CLAUDE_HOST_ENV: &str = "CLAUDECODE";

/// What a vendor is to larch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountRole {
    /// The vendor larch runs under. Its configuration directory selects the
    /// entry, so every entry names one.
    Host,
    /// A vendor larch launches. An entry may leave it out.
    External,
}

/// How a vendor's calls sign in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountRoute {
    /// The vendor's own login, whose use its subscription accounts for.
    Login,
    /// An API key, whose use is metered.
    ApiKey,
    /// The evidence does not say.
    Unknown,
}

impl AccountRoute {
    /// Whether the vendor charges each call by its tokens.
    #[must_use]
    pub const fn is_metered(self) -> bool {
        matches!(self, Self::ApiKey)
    }

    /// The word reports and private records use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::ApiKey => "api-key",
            Self::Unknown => "unknown",
        }
    }
}

/// One bounded command that reports a login without calling a model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountInspection {
    pub arguments: Vec<&'static str>,
    /// Lines written to the command's standard input.
    pub stdin: &'static str,
    /// Keeps the input open after them, for a command that stops at its end and
    /// answers before it.
    pub stdin_hold: Option<StdinHold>,
    pub timeout: Duration,
}

/// What an option of a launch adds to the vendor's settings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OptionSettings {
    /// Settings in the form [`AccountVendor::competing_setting`] reads.
    Text(String),
    /// A file of them, relative to the working directory.
    File(PathBuf),
}

/// The operator's own side of a managed launch: what a child whose home is
/// another one still has to find.
#[derive(Clone, Copy)]
pub struct Operator<'a> {
    pub home: &'a Path,
    /// The operator's own environment.
    pub variable: &'a dyn Fn(&str) -> Option<OsString>,
    pub is_file: &'a dyn Fn(&Path) -> bool,
}

/// One vendor's account rules: its fields, isolation, evidence and billing.
///
/// Implementations are pure. The shared procedures take any registered
/// vendor through this trait and never branch on its name.
pub trait AccountVendor: Debug + Sync {
    /// The vendor's registry key and its field in an account entry.
    fn key(&self) -> &'static str;
    /// The name an operator reads.
    fn display_name(&self) -> &'static str;
    fn role(&self) -> AccountRole;
    /// Executable names, the preferred first.
    fn executables(&self) -> &'static [&'static str];
    /// The variable that selects this vendor's home in an ordinary session,
    /// where the vendor has one.
    fn home_variable(&self) -> Option<&'static str>;
    /// The home used when nothing selects another, under the operator's home.
    fn default_home(&self, user_home: &Path) -> PathBuf;
    /// The credential file of a home, when the vendor keeps one there.
    fn credential_file(&self, home: &Path) -> Option<PathBuf>;
    /// Whether a managed home must be the vendor's alone: never the ordinary
    /// home, nor one whose login is another's file.
    fn needs_private_home(&self) -> bool {
        false
    }
    /// How a stored credential signs in.
    fn stored_route(&self, credential: &[u8]) -> AccountRoute;
    /// Whether the vendor charges a call that signs in by `route` per token.
    fn metered(&self, route: AccountRoute) -> bool {
        route.is_metered()
    }
    /// How a call that signs in by `route` is billed.
    fn billing(&self, route: AccountRoute) -> Billing {
        if self.metered(route) {
            Billing::Metered
        } else {
            Billing::Subscription
        }
    }
    /// Variables that could give a launch another credential, provider or
    /// store. A managed launch carries none of them.
    fn excluded_environment(&self) -> &'static [&'static str];
    /// Variables an unconfigured launch may sign in by, in order.
    fn key_variables(&self) -> &'static [&'static str];
    /// Setting files that may give a launch under `home` another credential,
    /// with those of the project whose `directories` run from the launch's
    /// own to the root. A vendor whose launches ignore such files has none.
    fn settings_files(&self, _home: &Path, _directories: &[&Path]) -> Vec<PathBuf> {
        Vec::new()
    }
    /// The options by which a launch takes more settings.
    fn settings_options(&self) -> &'static [&'static str] {
        &[]
    }
    /// What `arg`, given to one of [`Self::settings_options`], adds under
    /// `home`.
    fn option_settings(&self, _option: &str, arg: &str, _home: &Path) -> OptionSettings {
        OptionSettings::Text(arg.to_owned())
    }
    /// The first setting of a file's text that selects another credential or
    /// provider than the vendor's own login.
    ///
    /// # Errors
    ///
    /// Returns when the text can't be understood.
    fn competing_setting(&self, _settings: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// The options that choose a credential or a service, each long one also
    /// as the start of others. A managed launch that carries one is refused.
    fn refused_arguments(&self) -> &'static [&'static str];
    /// The commands that manage the installed product: they call no model and
    /// sign in to nothing, so they belong to no account.
    fn installation_commands(&self) -> &'static [&'static str] {
        &[]
    }
    /// The general launcher that starts this vendor's executable by a first
    /// argument, as the launcher's name and that argument. A managed launch
    /// runs the executable itself in its place.
    fn launcher(&self) -> Option<(&'static str, &'static str)> {
        None
    }
    /// The variables a managed launch under `home` sets.
    fn managed_environment(
        &self,
        home: &Path,
        operator: Operator<'_>,
    ) -> Vec<(&'static str, OsString)>;
    /// The sign-in inspection.
    fn inspection(&self) -> AccountInspection;
    /// The vendor's own login command, for a new session of it.
    fn sign_in(&self) -> signin::SignIn;
    /// Read the inspection's output.
    fn read_inspection(&self, stdout: &str) -> AccountReading;
    /// A check that the installed executable honors the isolated store, for a
    /// vendor whose isolation depends on its version.
    fn capability(&self) -> Option<AccountCapability> {
        None
    }
}

/// A free check, in an empty home, that an executable uses the store a managed
/// launch asks for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountCapability {
    /// A made-up credential, relative to the test home.
    pub sample_path: &'static str,
    pub sample: String,
    pub arguments: Vec<&'static str>,
    /// Makes the executable say its version.
    pub version_arguments: Vec<&'static str>,
    pub timeout: Duration,
}

impl AccountCapability {
    /// Whether the two answers prove the store: the sample is seen when it is
    /// there, and nothing is seen when it isn't.
    #[must_use]
    pub fn proved_by(with_sample: &AccountReading, without: &AccountReading) -> bool {
        with_sample.signed_in == Some(true) && without.signed_in == Some(false)
    }
}

/// The environment of one managed launch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchEnvironment {
    pub remove: Vec<&'static str>,
    pub set: Vec<(&'static str, OsString)>,
}

/// Build a managed launch's environment, the same way for every vendor.
///
/// Every registered vendor's credentials are removed, not only this one's: no
/// vendor's child has a use for another's.
///
/// # Errors
///
/// Returns the argument that would choose another credential.
pub fn managed_launch(
    vendors: &[&'static dyn AccountVendor],
    vendor: &dyn AccountVendor,
    home: &Path,
    operator: Operator<'_>,
    arguments: &[OsString],
) -> Result<LaunchEnvironment, String> {
    for argument in arguments {
        // Everything after `--` is the prompt, never an option.
        if argument == "--" {
            break;
        }
        let text = argument.to_string_lossy();
        if let Some(refused) = vendor
            .refused_arguments()
            .iter()
            .find(|refused| carries(&text, refused))
        {
            return Err((*refused).to_owned());
        }
    }
    let mut remove: Vec<&'static str> = vendors
        .iter()
        .flat_map(|vendor| vendor.excluded_environment().iter().copied())
        .collect();
    remove.sort_unstable();
    remove.dedup();
    Ok(LaunchEnvironment {
        remove,
        set: vendor.managed_environment(home, operator),
    })
}

/// Whether `argument` gives `option`: a long one by its start, a short one
/// also with its value attached or among other letters behind one dash.
fn carries(argument: &str, option: &str) -> bool {
    match (option.strip_prefix('-'), argument.strip_prefix('-')) {
        (Some(letter), Some(letters)) if letter.len() == 1 => letters
            .split(|character: char| !character.is_ascii_alphabetic())
            .next()
            .is_some_and(|letters| letters.contains(letter)),
        _ => argument.starts_with(option),
    }
}
