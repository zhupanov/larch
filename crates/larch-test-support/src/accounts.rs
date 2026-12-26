//! A vendor of tests alone, for the shared account procedures.

use larch_core::accounts::{
    AccountIdentity, AccountInspection, AccountReading, AccountRole, AccountRoute, AccountVendor,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

/// A vendor larch doesn't ship, registered through the ordinary interface.
#[derive(Clone, Copy, Debug)]
pub struct Invented;

impl AccountVendor for Invented {
    fn key(&self) -> &'static str {
        "invented"
    }
    fn display_name(&self) -> &'static str {
        "Invented"
    }
    fn role(&self) -> AccountRole {
        AccountRole::External
    }
    fn executables(&self) -> &'static [&'static str] {
        &["invented"]
    }
    fn home_variable(&self) -> Option<&'static str> {
        Some("INVENTED_HOME")
    }
    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.join(".invented")
    }
    fn credential_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join("login"))
    }
    fn stored_route(&self, credential: &[u8]) -> AccountRoute {
        match credential {
            b"login" => AccountRoute::Login,
            b"key" => AccountRoute::ApiKey,
            _ => AccountRoute::Unknown,
        }
    }
    fn excluded_environment(&self) -> &'static [&'static str] {
        &["INVENTED_KEY"]
    }
    fn key_variables(&self) -> &'static [&'static str] {
        &["INVENTED_KEY"]
    }
    fn refused_arguments(&self) -> &'static [&'static str] {
        &["--key"]
    }
    fn managed_environment(&self, home: &Path, _: &Path) -> Vec<(&'static str, OsString)> {
        vec![("INVENTED_HOME", home.as_os_str().to_owned())]
    }
    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["whoami"],
            stdin: "",
            stdin_open: Duration::ZERO,
            timeout: Duration::from_secs(1),
        }
    }
    fn read_inspection(&self, stdout: &str) -> AccountReading {
        AccountReading {
            signed_in: Some(true),
            route: AccountRoute::Login,
            identity: Some(AccountIdentity {
                user: stdout.to_owned(),
                workspace: None,
                shown: None,
            }),
            login_expires_at: None,
        }
    }
}
