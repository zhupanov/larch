//! What a sign-in inspection says of a login.

use super::AccountRoute;
use sha2::{Digest as _, Sha256};
use std::{fmt, time::Duration};

/// How long before a known login expiry larch warns.
pub const LOGIN_EXPIRY_WARNING: Duration = Duration::from_hours(7 * 24);

/// Who a login belongs to. Private: only a bounded display may show it.
#[derive(Clone, Eq, PartialEq)]
pub struct AccountIdentity {
    /// The vendor's stable user identifier, or the address it signs in by.
    pub user: String,
    /// The workspace, team or organization, when the vendor names one.
    pub workspace: Option<String>,
    /// The name or address an operator knows the login by. No evidence.
    pub shown: Option<String>,
}

/// The most characters of each part of [`AccountIdentity::confirmation`].
const SHOWN_LIMIT: usize = 100;

impl AccountIdentity {
    /// One short line for the operator to confirm the login by, for the
    /// interface the operator chose and nothing else: never a log, a record
    /// or a model's context.
    #[must_use]
    pub fn confirmation(&self) -> String {
        let bounded = |text: &str| -> String {
            text.chars()
                .filter(|character| !character.is_control())
                .take(SHOWN_LIMIT)
                .collect()
        };
        let user = bounded(self.shown.as_deref().unwrap_or(&self.user));
        match &self.workspace {
            Some(workspace) => format!("{user} (workspace {})", bounded(workspace)),
            None => user,
        }
    }

    /// What a private record keeps of the identity: enough to know it again,
    /// and no name or address.
    #[must_use]
    pub fn evidence(&self) -> String {
        let workspace = self.workspace.as_deref().unwrap_or_default();
        crate::hex_lower(&Sha256::digest(format!("{}\n{workspace}", self.user)))
    }
}

impl fmt::Debug for AccountIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccountIdentity(<private>)")
    }
}

/// One inspection's answer. A field the vendor didn't give stays `None`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountReading {
    pub signed_in: Option<bool>,
    pub route: AccountRoute,
    pub identity: Option<AccountIdentity>,
    /// When the login itself ends, in Unix seconds. An access token that
    /// renews itself says nothing about that.
    pub login_expires_at: Option<u64>,
}

impl AccountReading {
    /// An answer that says nothing.
    #[must_use]
    pub const fn unread() -> Self {
        Self {
            signed_in: None,
            route: AccountRoute::Unknown,
            identity: None,
            login_expires_at: None,
        }
    }

    /// A clear "not signed in".
    #[must_use]
    pub const fn signed_out() -> Self {
        Self {
            signed_in: Some(false),
            route: AccountRoute::Unknown,
            identity: None,
            login_expires_at: None,
        }
    }
}

/// The state of a managed login.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountHealth {
    /// Signed in. `expiry_known` is false when the vendor gives no expiry.
    Healthy {
        expiry_known: bool,
    },
    /// Signed in, and the login ends within [`LOGIN_EXPIRY_WARNING`].
    Expiring {
        at: u64,
    },
    SignedOut,
    /// Signed in as someone other than the confirmed identity.
    IdentityMismatch,
    /// The installed version can't isolate or report the login, or the home
    /// holds something other than a login.
    Unsupported,
    /// The vendor's executable or home is not there.
    Unavailable,
    /// The answer proves nothing.
    Indeterminate,
}

impl AccountHealth {
    /// Whether work may start on this login.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        match self {
            Self::Healthy { .. } | Self::Expiring { .. } => true,
            Self::SignedOut
            | Self::IdentityMismatch
            | Self::Unsupported
            | Self::Unavailable
            | Self::Indeterminate => false,
        }
    }

    /// The state's word in output and private records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy { .. } => "healthy",
            Self::Expiring { .. } => "expiring",
            Self::SignedOut => "signed-out",
            Self::IdentityMismatch => "identity-mismatch",
            Self::Unsupported => "unsupported",
            Self::Unavailable => "unavailable",
            Self::Indeterminate => "indeterminate",
        }
    }
}

/// Judge a managed login against the [`AccountIdentity::evidence`] confirmed
/// for it, if any.
#[must_use]
pub fn judge(reading: &AccountReading, confirmed: Option<&str>, now: u64) -> AccountHealth {
    match reading.signed_in {
        None => return AccountHealth::Indeterminate,
        Some(false) => return AccountHealth::SignedOut,
        Some(true) => {}
    }
    match reading.route {
        AccountRoute::Login => {}
        AccountRoute::ApiKey => return AccountHealth::Unsupported,
        AccountRoute::Unknown => return AccountHealth::Indeterminate,
    }
    let Some(identity) = &reading.identity else {
        return AccountHealth::Indeterminate;
    };
    if confirmed.is_some_and(|confirmed| confirmed != identity.evidence()) {
        return AccountHealth::IdentityMismatch;
    }
    match reading.login_expires_at {
        None => AccountHealth::Healthy {
            expiry_known: false,
        },
        Some(at) if at <= now => AccountHealth::SignedOut,
        Some(at) if at - now <= LOGIN_EXPIRY_WARNING.as_secs() => AccountHealth::Expiring { at },
        Some(_) => AccountHealth::Healthy { expiry_known: true },
    }
}

#[cfg(test)]
mod tests {
    use super::{AccountHealth, AccountIdentity, AccountReading, AccountRoute, judge};

    const NOW: u64 = 1_800_000_000;
    const DAY: u64 = 86_400;

    fn reading(workspace: &str, login_expires_at: Option<u64>) -> AccountReading {
        AccountReading {
            signed_in: Some(true),
            route: AccountRoute::Login,
            identity: Some(AccountIdentity {
                user: "user-1".to_owned(),
                workspace: Some(workspace.to_owned()),
                shown: None,
            }),
            login_expires_at,
        }
    }

    #[test]
    fn expiry_is_judged_only_when_the_vendor_gives_one() {
        let judged = |at| judge(&reading("w", at), None, NOW);
        assert_eq!(
            judged(None),
            AccountHealth::Healthy {
                expiry_known: false
            }
        );
        assert_eq!(
            judged(Some(NOW + 8 * DAY)),
            AccountHealth::Healthy { expiry_known: true }
        );
        let soon = NOW + 7 * DAY;
        assert_eq!(judged(Some(soon)), AccountHealth::Expiring { at: soon });
        assert_eq!(judged(Some(NOW)), AccountHealth::SignedOut);
    }

    #[test]
    fn another_workspace_of_the_same_user_is_another_identity() {
        let confirmed = reading("one", None).identity.map(|one| one.evidence());
        assert_eq!(
            judge(&reading("two", None), confirmed.as_deref(), NOW),
            AccountHealth::IdentityMismatch
        );
        assert!(judge(&reading("one", None), confirmed.as_deref(), NOW).is_usable());
    }

    #[test]
    fn a_bare_authenticated_flag_or_a_stored_key_is_not_a_managed_login() {
        let mut bare = reading("w", None);
        bare.identity = None;
        assert_eq!(judge(&bare, None, NOW), AccountHealth::Indeterminate);
        let mut key = reading("w", None);
        key.route = AccountRoute::ApiKey;
        assert_eq!(judge(&key, None, NOW), AccountHealth::Unsupported);
        assert_eq!(
            judge(&AccountReading::unread(), None, NOW),
            AccountHealth::Indeterminate
        );
        assert_eq!(
            judge(&AccountReading::signed_out(), None, NOW),
            AccountHealth::SignedOut
        );
    }

    #[test]
    fn a_confirmation_is_one_short_line_and_no_evidence() {
        let mut identity = AccountIdentity {
            user: "7".to_owned(),
            workspace: None,
            shown: None,
        };
        let evidence = identity.evidence();
        identity.shown = Some(format!("ada@b.c\n\u{1b}[2J{}", "x".repeat(500)));
        assert_eq!(identity.evidence(), evidence);
        let line = identity.confirmation();
        assert!(line.starts_with("ada@b.c[2Jx") && line.chars().count() == 100);
        assert!(!format!("{identity:?}").contains("ada"));
    }
}
