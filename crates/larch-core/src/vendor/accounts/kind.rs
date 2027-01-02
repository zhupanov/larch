//! Whether an account is private or corporate.

use std::fmt;

/// Who an account belongs to. larch never uses accounts of both kinds for one
/// session or one epic.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Deserialize, serde::Serialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum AccountKind {
    /// The user's own: they pay for it, for their own work and data.
    Private,
    /// An employer's or a client's, whose rules hold for its data.
    Corporate,
}

impl AccountKind {
    pub const ALL: [Self; 2] = [Self::Private, Self::Corporate];

    /// The word of the operator's file and of larch's private records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Corporate => "corporate",
        }
    }

    /// The kind `word` names in the operator's file.
    #[must_use]
    pub fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == word)
    }
}

impl fmt::Display for AccountKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Private => "Private",
            Self::Corporate => "Corporate",
        })
    }
}
