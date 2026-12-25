//! The number and text forms every figure table shares.

use super::run::{Row, cell};
pub use crate::implement_epic::parse_utc as secs;
use crate::implement_epic::{
    cost::{Amount, parse_dollars4},
    rounds::longest_backtick_run,
    timeline::decode_path,
};

/// A cell with nothing to compute it from.
pub const UNKNOWN: &str = "-";

/// Dollars, to the cent.
#[must_use]
pub fn money(dollars: f64) -> String {
    format!("{dollars:.2}")
}

/// `a` as a share of `b`; `-` when `b` is 0.
#[must_use]
pub fn pct(a: f64, b: f64) -> String {
    if b == 0.0 {
        UNKNOWN.to_owned()
    } else {
        format!("{:.1}%", 100.0 * a / b)
    }
}

/// `a` and its share of `b`; `-` when `b` is 0.
#[must_use]
pub fn over(a: u64, b: u64) -> String {
    if b == 0 {
        UNKNOWN.to_owned()
    } else {
        format!("{a} ({})", pct(float(a), float(b)))
    }
}

/// Dollars for each of `n`; `-` when `n` is 0.
#[must_use]
pub fn each(dollars: f64, n: u64) -> String {
    if n == 0 {
        UNKNOWN.to_owned()
    } else {
        money(dollars / float(n))
    }
}

/// The mean of `counts`, however large their sum; `None` with none.
#[must_use]
pub fn mean(counts: &[u64]) -> Option<f64> {
    let n = u128::try_from(counts.len()).ok()?;
    let sum: u128 = counts.iter().copied().map(u128::from).sum();
    let part = |count: u128| u64::try_from(count).ok().map(float);
    Some(part(sum.checked_div(n)?)? + part(sum % n)? / part(n)?)
}

/// Seconds as `H:MM:SS`, the hours unpadded.
#[must_use]
pub fn hms(seconds: i64) -> String {
    let total = seconds.max(0);
    format!(
        "{}:{:02}:{:02}",
        total / 3600,
        total % 3600 / 60,
        total % 60
    )
}

/// A count as a number to divide or multiply by.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "a run's counts and dollars are far below 2^53"
)]
pub const fn float(count: u64) -> f64 {
    count as f64
}

/// A recorded count; `None` where it wasn't recorded.
#[must_use]
pub fn count(row: &Row, column: &str) -> Option<u64> {
    cell(row, column).parse().ok()
}

/// Recorded dollars; `None` where they weren't recorded.
#[must_use]
pub fn dollars(row: &Row, column: &str) -> Option<f64> {
    sum_dollars([row], column)
}

/// The sum of a column of counts over the rows that recorded it.
#[must_use]
pub fn sum_count<'a>(rows: impl IntoIterator<Item = &'a Row>, column: &str) -> Option<u64> {
    rows.into_iter()
        .filter_map(|row| count(row, column))
        .reduce(u64::saturating_add)
}

/// The sum of a column of dollars over `rows`, in ten-thousandths: at least
/// that when a row's cell is a bound, or `-` beside one that isn't; `None`
/// when no row recorded any (#9526).
#[must_use]
pub fn sum_amount<'a>(rows: impl IntoIterator<Item = &'a Row>, column: &str) -> Option<Amount> {
    let cells: Vec<Option<Amount>> = rows
        .into_iter()
        .map(|row| Amount::parse(cell(row, column), parse_dollars4))
        .collect();
    cells.iter().any(Option::is_some).then(|| {
        cells
            .into_iter()
            .map(|cell| cell.unwrap_or(Amount::Unknown))
            .sum()
    })
}

/// A column of dollars in ten-thousandths, when all of it is known.
#[must_use]
pub fn known_dollars4(row: &Row, column: &str) -> Option<u64> {
    match sum_amount([row], column) {
        Some(Amount::Known(sum)) => u64::try_from(sum).ok(),
        _ => None,
    }
}

/// An amount of ten-thousandths of a dollar as [`money`]; `-` when nothing
/// recorded it.
#[must_use]
pub fn shown_amount(amount: Option<Amount>) -> String {
    known(amount, |amount| {
        amount.show(|sum| money(float(u64::try_from(sum).unwrap_or(u64::MAX)) / 10_000.0))
    })
}

/// The reliable part of a column of dollars over the rows that recorded it,
/// in ten-thousandths, so that no sum drifts: for shares and orders.
/// [`sum_amount`] is what a reader is shown.
#[must_use]
pub fn sum_dollars4<'a>(rows: impl IntoIterator<Item = &'a Row>, column: &str) -> Option<u64> {
    rows.into_iter()
        .filter_map(|row| Amount::parse(cell(row, column), parse_dollars4)?.floor())
        .filter_map(|sum| u64::try_from(sum).ok())
        .reduce(u64::saturating_add)
}

/// [`sum_dollars4`], in dollars.
#[must_use]
pub fn sum_dollars<'a>(rows: impl IntoIterator<Item = &'a Row>, column: &str) -> Option<f64> {
    sum_dollars4(rows, column).map(|sum| float(sum) / 10_000.0)
}

/// A figure's text, `-` when it is unknown.
#[must_use]
pub fn known<T>(figure: Option<T>, form: impl FnOnce(T) -> String) -> String {
    figure.map_or_else(|| UNKNOWN.to_owned(), form)
}

/// `text` on one line, its tabs and line breaks as spaces.
#[must_use]
pub fn fold(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\n', '\r', '\t'], " ")
}

/// `text` as a table cell shows it.
#[must_use]
pub fn escaped(text: &str) -> String {
    fold(text).replace('|', "\\|")
}

/// `text` as a code span, its fence longer than any run of backticks in it.
///
/// It is padded where it holds a backtick, which could otherwise run into the
/// fence, and where Markdown would strip a space from each end.
#[must_use]
pub fn code(text: &str) -> String {
    let text = fold(text);
    let fence = "`".repeat(longest_backtick_run(&text) + 1);
    let stripped = text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty();
    let pad = if text.contains('`') || stripped {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// A recorded path, decoded; one in no form a `rows:` note writes stays as it
/// is recorded.
#[must_use]
pub fn path(recorded: &str) -> String {
    decode_path(recorded).unwrap_or_else(|| recorded.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{code, each, escaped, float, hms, mean, money, over, path, pct, secs, sum_dollars};
    use crate::audit_epic_run::figures::run::Row;

    #[test]
    fn numbers_have_one_form_and_nothing_to_divide_by_is_unknown() {
        assert_eq!(money(1234.5), "1234.50");
        assert_eq!(pct(1.0, 0.0), "-");
        assert_eq!(pct(1.0, 3.0), "33.3%");
        assert_eq!(over(15, 210), "15 (7.1%)");
        assert_eq!(over(0, 210), "0 (0.0%)");
        assert_eq!(over(0, 0), "-");
        assert_eq!(each(7.0, 4), "1.75");
        assert_eq!(each(7.0, 0), "-");
        assert_eq!(
            mean(&[100_000, 1, 2]).map(money).as_deref(),
            Some("33334.33")
        );
        assert_eq!(
            mean(&[u64::MAX; 3]).map(money),
            Some(money(float(u64::MAX)))
        );
        assert_eq!(mean(&[]), None);
        assert_eq!(hms(3725), "1:02:05");
        assert_eq!(hms(360_000), "100:00:00");
        assert_eq!(secs("1970-01-01T01:02:05Z"), Some(3725));
        assert_eq!(secs("-"), None);
    }

    #[test]
    fn a_sum_skips_what_was_not_recorded_and_is_unknown_with_nothing() {
        let rows = |cells: &[&str]| -> Vec<Row> {
            cells
                .iter()
                .map(|cell| Row::from([("cost".to_owned(), (*cell).to_owned())]))
                .collect()
        };
        assert_eq!(
            sum_dollars(&rows(&["0.1000", "-", "0.20"]), "cost").map(money),
            Some("0.30".to_owned())
        );
        assert_eq!(sum_dollars(&rows(&["-"]), "cost"), None);
        assert_eq!(sum_dollars(&rows(&["1.0000"]), "other"), None);
    }

    #[test]
    fn a_cell_is_one_line_and_a_path_a_code_span_that_holds_it() {
        assert_eq!(escaped("a|b\r\nc\td"), "a\\|b c d");
        for (text, span) in [
            ("a b", "`a b`"),
            ("a`b", "`` a`b ``"),
            ("`a", "`` `a ``"),
            ("a``", "``` a`` ```"),
            (" a ", "`  a  `"),
            (" a", "` a`"),
            ("  ", "`  `"),
        ] {
            assert_eq!(code(text), span, "{text:?}");
        }
        assert_eq!(path("%2D"), "-");
        assert_eq!(path("a%20b%09c%3Bd%25"), "a b\tc;d%");
        assert_eq!(path("a%2Cb"), "a%2Cb");
    }
}
