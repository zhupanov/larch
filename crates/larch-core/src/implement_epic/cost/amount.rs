//! An amount of money that carries whether it is known (#9526).
//!
//! The unit is the caller's: picodollars in a priced row, ten-thousandths of
//! a dollar in a recorded one.

/// What is known of an amount.
///
/// Nothing turns one into a number without naming the case, so an unknown
/// amount can't be added into a plain total:
///
/// ```compile_fail
/// use larch_core::implement_epic::cost::Amount;
/// let total: u128 = 1 + Amount::Unknown;
/// ```
///
/// ```
/// use larch_core::implement_epic::cost::Amount;
/// assert_eq!(Amount::Known(1).plus(Amount::Unknown), Amount::AtLeast(1));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Amount {
    /// All of it, zero included.
    Known(u128),
    /// A reliable sum above zero, with something missing that can't be negative.
    AtLeast(u128),
    /// Nothing reliable.
    Unknown,
}

impl Default for Amount {
    fn default() -> Self {
        Self::ZERO
    }
}

impl Amount {
    pub const ZERO: Self = Self::Known(0);

    /// This amount with a part of it missing.
    #[must_use]
    pub const fn lacking(self) -> Self {
        match self {
            Self::Known(0) | Self::AtLeast(0) | Self::Unknown => Self::Unknown,
            Self::Known(sum) | Self::AtLeast(sum) => Self::AtLeast(sum),
        }
    }

    /// Both amounts together: known only when both are.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        let sum = match (self.floor(), other.floor()) {
            (Some(one), Some(two)) => one.saturating_add(two),
            (Some(one), None) | (None, Some(one)) => one,
            (None, None) => 0,
        };
        if self.is_known() && other.is_known() {
            Self::Known(sum)
        } else {
            Self::Known(sum).lacking()
        }
    }

    #[must_use]
    pub const fn is_known(self) -> bool {
        matches!(self, Self::Known(_))
    }

    /// The reliable lower bound; `None` when nothing is reliable.
    #[must_use]
    pub const fn floor(self) -> Option<u128> {
        match self {
            Self::Known(sum) | Self::AtLeast(sum) => Some(sum),
            Self::Unknown => None,
        }
    }

    /// The same kind of amount with its figure converted.
    #[must_use]
    pub fn map(self, convert: impl FnOnce(u128) -> u128) -> Self {
        match self {
            Self::Known(sum) => Self::Known(convert(sum)),
            Self::AtLeast(sum) => Self::AtLeast(convert(sum)),
            Self::Unknown => Self::Unknown,
        }
    }

    /// This reading of a charge, after an `earlier` one of it: at least what
    /// that one had, which a shorter reading, known or not, lacks. A
    /// difference of `grain` or less is a rounding.
    #[must_use]
    pub fn or_more(self, earlier: Self, grain: u128) -> Self {
        let (now, then) = (self.floor().unwrap_or(0), earlier.floor().unwrap_or(0));
        if now.saturating_add(grain) >= then {
            self
        } else {
            Self::AtLeast(then)
        }
    }

    /// `<figure>`, `≥ <figure>`, or `?`; a bound that prints as zero says
    /// nothing, so it is `?` too.
    #[must_use]
    pub fn show(self, figure: impl FnOnce(u128) -> String) -> String {
        match self {
            Self::Known(sum) => figure(sum),
            Self::AtLeast(sum) => {
                let text = figure(sum);
                if text.bytes().all(|byte| matches!(byte, b'0' | b'.')) {
                    "?".to_owned()
                } else {
                    format!("≥ {text}")
                }
            }
            Self::Unknown => "?".to_owned(),
        }
    }

    /// Read what [`Self::show`] writes, `figure` reading its number.
    #[must_use]
    pub fn parse(text: &str, figure: impl FnOnce(&str) -> Option<u64>) -> Option<Self> {
        if text == "?" {
            return Some(Self::Unknown);
        }
        match text.strip_prefix("≥ ") {
            Some(bound) => figure(bound).map(|sum| Self::Known(sum.into()).lacking()),
            None => figure(text).map(|sum| Self::Known(sum.into())),
        }
    }
}

impl From<u128> for Amount {
    fn from(sum: u128) -> Self {
        Self::Known(sum)
    }
}

impl std::iter::Sum for Amount {
    fn sum<I: Iterator<Item = Self>>(amounts: I) -> Self {
        amounts.fold(Self::ZERO, Self::plus)
    }
}

#[cfg(test)]
mod tests {
    use super::Amount::{self, AtLeast, Known, Unknown};
    use crate::implement_epic::settings::{dollars, parse_dollars};

    #[test]
    fn each_kind_keeps_its_kind_through_sums_and_text() {
        assert_eq!([Known(0), Known(2)].into_iter().sum::<Amount>(), Known(2));
        assert_eq!(
            [Known(2), Unknown, Known(1)].into_iter().sum::<Amount>(),
            AtLeast(3)
        );
        assert_eq!(Known(0).plus(Unknown), Unknown, "nothing reliable");
        assert_eq!(AtLeast(2).plus(Known(1)), AtLeast(3));
        assert_eq!(Known(0).lacking(), Unknown);
        for amount in [Known(0), Known(1230), AtLeast(1230), Unknown] {
            let text = amount.show(|cents| dollars(u64::try_from(cents).expect("cents")));
            assert_eq!(Amount::parse(&text, parse_dollars), Some(amount), "{text}");
        }
        assert_eq!(AtLeast(3).show(|_| "0.00".to_owned()), "?");
        assert_eq!(Amount::parse("≥ x", parse_dollars), None);
    }

    #[test]
    fn a_reading_gives_at_least_what_an_earlier_one_had() {
        assert_eq!(Known(2).or_more(Known(1), 0), Known(2));
        assert_eq!(Known(2).or_more(AtLeast(5), 0), AtLeast(5));
        assert_eq!(Known(2).or_more(Known(5), 0), AtLeast(5));
        assert_eq!(Known(4).or_more(Known(5), 1), Known(4), "a rounding");
        assert_eq!(AtLeast(5).or_more(Known(2), 0), AtLeast(5));
        assert_eq!(Unknown.or_more(AtLeast(2), 0), AtLeast(2));
        assert_eq!(Unknown.or_more(Unknown, 0), Unknown);
    }
}
