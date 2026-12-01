//! Timestamp formatting and parsing over `jiff` with the exact output and
//! parse strictness of the `chrono` calls larch used before #9098.
//!
//! `chrono` is unmaintained (RUSTSEC-2026-0543). These helpers keep every
//! wire spelling byte-identical: run-log and lease timestamps, report dates,
//! and GitHub freshness identities. Parsers accept exactly the inputs the
//! replaced `chrono` parsers accepted, with two representation limits:
//!
//! - A leap second (`:60`) reads as `:59` with its fraction kept, because
//!   `jiff` has no leap seconds. `chrono` stored it as `:59` plus one second
//!   of nanoseconds.
//! - Values outside `jiff`'s range are rejected. A civil date or datetime
//!   must fall in years -9999 through 9999. An instant must fall between
//!   `-009999-01-02T01:59:59Z` and `9999-12-30T22:00:00.999999999Z`.
//!   `chrono` accepted years up to 262,142.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::Offset;

/// `chrono` strftime pattern for a UTC instant with a `T` separator and a
/// fraction of any length.
pub const ISO_DATETIME_FRACTION: &str = "%Y-%m-%dT%H:%M:%S%.f";
/// `chrono` strftime pattern for a UTC instant with a space separator and a
/// fraction of any length.
pub const SPACE_DATETIME_FRACTION: &str = "%Y-%m-%d %H:%M:%S%.f";
/// `chrono` strftime pattern for a minute-precision UTC instant with a `T`
/// separator.
pub const ISO_DATETIME_MINUTES: &str = "%Y-%m-%dT%H:%M";
/// `chrono` strftime pattern for a minute-precision UTC instant with a space
/// separator.
pub const SPACE_DATETIME_MINUTES: &str = "%Y-%m-%d %H:%M";
/// `chrono` strftime pattern for a whole-second UTC instant with a literal
/// `Z` suffix.
pub const UTC_SECONDS_Z: &str = "%Y-%m-%dT%H:%M:%SZ";
/// `chrono` strftime pattern for a calendar date.
pub const ISO_DATE: &str = "%Y-%m-%d";

/// Sub-second precision for [`rfc3339`], mirroring `chrono::SecondsFormat`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SecondsFormat {
    /// Whole seconds; the fraction is truncated.
    Secs,
    /// Exactly six fractional digits; extra precision is truncated.
    Micros,
    /// No fraction when it is zero, otherwise 3, 6, or 9 digits.
    AutoSi,
}

/// Render `timestamp` in UTC as RFC 3339.
///
/// Output matches `chrono`'s `DateTime<Utc>::to_rfc3339_opts(precision,
/// use_z)`: `Z` when `use_z` is set, otherwise `+00:00`.
#[must_use]
pub fn rfc3339(timestamp: Timestamp, precision: SecondsFormat, use_z: bool) -> String {
    let datetime = Offset::UTC.to_datetime(timestamp);
    let seconds = format_civil(datetime, "%Y-%m-%dT%H:%M:%S");
    let nanos = datetime.subsec_nanosecond();
    let fraction = match precision {
        SecondsFormat::Secs => String::new(),
        SecondsFormat::Micros => format!(".{:06}", nanos / 1_000),
        SecondsFormat::AutoSi if nanos == 0 => String::new(),
        SecondsFormat::AutoSi if nanos % 1_000_000 == 0 => format!(".{:03}", nanos / 1_000_000),
        SecondsFormat::AutoSi if nanos % 1_000 == 0 => format!(".{:06}", nanos / 1_000),
        SecondsFormat::AutoSi => format!(".{nanos:09}"),
    };
    let zone = if use_z { "Z" } else { "+00:00" };
    format!("{seconds}{fraction}{zone}")
}

/// Render `timestamp` as `YYYY-MM-DDTHH:MM:SSZ`.
///
/// Output matches `chrono`'s `format("%Y-%m-%dT%H:%M:%SZ")` and
/// `to_rfc3339_opts(SecondsFormat::Secs, true)` on a UTC value.
#[must_use]
pub fn utc_seconds_z(timestamp: Timestamp) -> String {
    rfc3339(timestamp, SecondsFormat::Secs, true)
}

/// Render `timestamp` as `chrono`'s default `DateTime<Utc>::to_rfc3339()`.
#[must_use]
pub fn to_rfc3339(timestamp: Timestamp) -> String {
    rfc3339(timestamp, SecondsFormat::AutoSi, false)
}

/// Render a calendar date as `chrono`'s `NaiveDate` `Display` and
/// `format("%Y-%m-%d")` did.
#[must_use]
pub fn iso_date(date: Date) -> String {
    format_civil(date.to_datetime(jiff::civil::Time::midnight()), ISO_DATE)
}

/// Render `timestamp` in UTC with a `chrono` strftime `pattern`, as
/// `DateTime<Utc>::format(pattern)` did.
///
/// See [`format_civil`] for the supported specifiers.
#[must_use]
pub fn format_utc(timestamp: Timestamp, pattern: &str) -> String {
    format_civil(Offset::UTC.to_datetime(timestamp), pattern)
}

/// Render `timestamp` in the host time zone with a `chrono` strftime
/// `pattern`, as `DateTime<Local>::format(pattern)` did.
///
/// `jiff`'s `TimeZone::system()` honors `TZ` (an IANA name, a `TZif` path, or
/// a POSIX rule) and otherwise reads `/etc/localtime`, the same sources
/// `chrono::Local` used, and it falls back to UTC when neither resolves. The
/// migration keeps host local time instead of a fixed `jiff` tzdb zone so
/// operators outside any one zone see unchanged output.
#[must_use]
pub fn format_local(timestamp: Timestamp, pattern: &str) -> String {
    format_civil(jiff::tz::TimeZone::system().to_datetime(timestamp), pattern)
}

/// Render a civil datetime with a `chrono` strftime `pattern`.
///
/// Supported specifiers are `%Y`, `%m`, `%d`, `%H`, `%M`, `%S`, and `%.6f`.
/// `%Y` keeps `chrono`'s spelling: four digits for years 0 through 9999,
/// otherwise a sign and at least four digits. Any other `%` sequence is
/// copied verbatim.
#[must_use]
pub fn format_civil(datetime: DateTime, pattern: &str) -> String {
    let mut text = String::with_capacity(pattern.len() + 16);
    let mut rest = pattern;
    while let Some(position) = rest.find('%') {
        text.push_str(&rest[..position]);
        rest = &rest[position..];
        let (rendered, width) = match rest.get(1..2) {
            Some("Y") => {
                let year = datetime.year();
                if (0..=9999).contains(&year) {
                    (format!("{year:04}"), 2)
                } else {
                    (format!("{year:+05}"), 2)
                }
            }
            Some("m") => (format!("{:02}", datetime.month()), 2),
            Some("d") => (format!("{:02}", datetime.day()), 2),
            Some("H") => (format!("{:02}", datetime.hour()), 2),
            Some("M") => (format!("{:02}", datetime.minute()), 2),
            Some("S") => (format!("{:02}", datetime.second()), 2),
            Some(".") if rest.starts_with("%.6f") => {
                (format!(".{:06}", datetime.subsec_nanosecond() / 1_000), 4)
            }
            _ => (String::from("%"), 1),
        };
        text.push_str(&rendered);
        rest = &rest[width..];
    }
    text.push_str(rest);
    text
}

/// Return whole Unix seconds rounded toward negative infinity, as `chrono`'s
/// `DateTime::timestamp()` did. `jiff`'s `as_second()` rounds toward zero.
#[must_use]
pub fn unix_seconds(timestamp: Timestamp) -> i64 {
    timestamp.as_second() - i64::from(timestamp.subsec_nanosecond() < 0)
}

/// Return the UTC calendar date of `timestamp`, as `chrono`'s
/// `DateTime<Utc>::date_naive()` did.
#[must_use]
pub fn utc_date(timestamp: Timestamp) -> Date {
    Offset::UTC.to_datetime(timestamp).date()
}

/// Return the instant at UTC midnight starting `date`, as `chrono`'s
/// `date.and_hms_opt(0, 0, 0)` followed by `and_utc()` did.
#[must_use]
pub fn utc_midnight(date: Date) -> Option<Timestamp> {
    Offset::UTC
        .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
        .ok()
}

/// Return the whole days from `earlier` to `later`, as `chrono`'s
/// `(later - earlier).num_days()` did on calendar dates.
#[must_use]
pub fn days_between(earlier: Date, later: Date) -> i64 {
    later.duration_since(earlier).as_hours() / 24
}

/// Parse a strict RFC 3339 timestamp and keep its UTC offset.
///
/// Accepts exactly what `chrono::DateTime::parse_from_rfc3339` accepted: a
/// four-digit year, a `T`, `t`, or space separator, any number of fraction
/// digits (only nine are kept), and `Z`, `z`, or a `+HH:MM`, `-HH:MM`, or
/// U+2212 offset below 24 hours.
#[must_use]
pub fn parse_rfc3339_with_offset(text: &str) -> Option<(Timestamp, Offset)> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let digit = |index: usize| -> Option<u8> {
        let byte = bytes[index];
        byte.is_ascii_digit().then(|| byte - b'0')
    };
    let pair = |index: usize| -> Option<u8> { Some(digit(index)? * 10 + digit(index + 1)?) };
    let year = i16::from(digit(0)?) * 1000
        + i16::from(digit(1)?) * 100
        + i16::from(digit(2)?) * 10
        + i16::from(digit(3)?);
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    if !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    let (month, day, hour, minute, second) = (pair(5)?, pair(8)?, pair(11)?, pair(14)?, pair(17)?);
    let (rest, nanos) = if bytes.get(19) == Some(&b'.') {
        scan_fraction(&text[20..])?
    } else {
        (&text[19..], 0)
    };
    // `chrono` accepts a leap second in any minute.
    let second = if second == 60 { 59 } else { second };
    let datetime = civil_datetime(
        i64::from(year),
        i64::from(month),
        i64::from(day),
        (i64::from(hour), i64::from(minute), i64::from(second)),
        nanos,
    )?;
    let (rest, offset) = scan_offset(rest, |text| text.strip_prefix(':'))?;
    if !rest.is_empty() {
        return None;
    }
    let offset = Offset::from_seconds(offset).ok()?;
    Some((offset.to_timestamp(datetime).ok()?, offset))
}

/// Parse a strict RFC 3339 timestamp as `chrono::DateTime::parse_from_rfc3339`
/// did.
#[must_use]
pub fn parse_rfc3339(text: &str) -> Option<Timestamp> {
    parse_rfc3339_with_offset(text).map(|(timestamp, _offset)| timestamp)
}

/// Parse a timestamp as `chrono`'s `DateTime<FixedOffset>::from_str` and
/// `DateTime<Utc>` serde deserialization did.
///
/// This relaxed RFC 3339 form also allows whitespace around date and time
/// separators and before the offset, an optional fraction, a signed year of
/// any width, a `UTC` suffix, and a space between offset hours and minutes.
#[must_use]
pub fn parse_rfc3339_relaxed(text: &str) -> Option<Timestamp> {
    let mut fields = Fields::default();
    let rest = scan_pattern(text, "%Y -%m -%d", &mut fields)?;
    let rest = match rest.as_bytes().first()? {
        b'T' | b't' | b' ' => &rest[1..],
        _ => return None,
    };
    let rest = scan_pattern(rest, "%H :%M :%S%.f ", &mut fields)?.trim_start();
    let (rest, offset) = if rest.len() >= 3 && rest.as_bytes()[..3].eq_ignore_ascii_case(b"UTC") {
        (&rest[3..], 0)
    } else {
        scan_offset(rest, |text| {
            Some(text.trim_start_matches(|character: char| {
                character == ':' || character.is_whitespace()
            }))
        })?
    };
    if !rest.trim_start().is_empty() {
        return None;
    }
    let offset = Offset::from_seconds(offset).ok()?;
    offset.to_timestamp(fields.datetime()?).ok()
}

/// Parse a UTC datetime with a `chrono` strftime `pattern`, as
/// `NaiveDateTime::parse_from_str(text, pattern)` followed by `and_utc()` did.
///
/// Supported specifiers are `%Y`, `%m`, `%d`, `%H`, `%M`, `%S`, and `%.f`.
/// Whitespace in `pattern` matches any run of whitespace, including none.
#[must_use]
pub fn parse_utc_datetime(text: &str, pattern: &str) -> Option<Timestamp> {
    Offset::UTC
        .to_timestamp(parse_civil_datetime(text, pattern)?)
        .ok()
}

/// Parse a civil datetime with a `chrono` strftime `pattern`, as
/// `NaiveDateTime::parse_from_str(text, pattern)` did.
#[must_use]
pub fn parse_civil_datetime(text: &str, pattern: &str) -> Option<DateTime> {
    let mut fields = Fields::default();
    if !scan_pattern(text, pattern, &mut fields)?.is_empty() {
        return None;
    }
    fields.datetime()
}

/// Parse a calendar date with a `chrono` strftime `pattern`, as
/// `NaiveDate::parse_from_str(text, pattern)` did.
#[must_use]
pub fn parse_date(text: &str, pattern: &str) -> Option<Date> {
    let mut fields = Fields::default();
    if !scan_pattern(text, pattern, &mut fields)?.is_empty() {
        return None;
    }
    fields.date()
}

/// Fields captured while scanning a `chrono` strftime pattern.
#[derive(Default)]
struct Fields {
    year: Option<i64>,
    month: Option<i64>,
    day: Option<i64>,
    hour: Option<i64>,
    minute: Option<i64>,
    second: Option<i64>,
    nanosecond: Option<u32>,
}

impl Fields {
    fn date(&self) -> Option<Date> {
        let year = i16::try_from(self.year?).ok()?;
        let month = i8::try_from(self.month?).ok()?;
        let day = i8::try_from(self.day?).ok()?;
        Date::new(year, month, day).ok()
    }

    fn datetime(&self) -> Option<DateTime> {
        let date = self.date()?;
        let (hour, minute) = (self.hour?, self.minute?);
        let nanos = match (self.second, self.nanosecond) {
            (None, Some(_)) => return None,
            (_, nanos) => nanos.unwrap_or(0),
        };
        // `chrono` accepts a leap second in any minute.
        let second = match self.second.unwrap_or(0) {
            60 => 59,
            second => second,
        };
        civil_datetime(
            i64::from(date.year()),
            i64::from(date.month()),
            i64::from(date.day()),
            (hour, minute, second),
            nanos,
        )
    }
}

fn civil_datetime(
    year: i64,
    month: i64,
    day: i64,
    (hour, minute, second): (i64, i64, i64),
    nanos: u32,
) -> Option<DateTime> {
    DateTime::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        i8::try_from(second).ok()?,
        i32::try_from(nanos).ok()?,
    )
    .ok()
}

/// Scan `text` against a `chrono` strftime `pattern` and return the unread
/// remainder, mirroring `chrono::format::parse` item by item.
fn scan_pattern<'text>(
    mut text: &'text str,
    mut pattern: &str,
    fields: &mut Fields,
) -> Option<&'text str> {
    while let Some(character) = pattern.chars().next() {
        if let Some(after) = pattern.strip_prefix("%.f") {
            if let Some(digits) = text.strip_prefix('.') {
                let (rest, nanos) = scan_fraction(digits)?;
                fields.nanosecond = Some(nanos);
                text = rest;
            }
            pattern = after;
        } else if let Some(after) = pattern.strip_prefix('%') {
            let specifier = after.chars().next()?;
            text = text.trim_start();
            let (rest, value) = if specifier == 'Y' {
                scan_signed_year(text)?
            } else {
                scan_number(text, 2)?
            };
            let (slot, range) = match specifier {
                'Y' => (&mut fields.year, i64::from(i32::MIN)..=i64::from(i32::MAX)),
                'm' => (&mut fields.month, 1..=12),
                'd' => (&mut fields.day, 1..=31),
                'H' => (&mut fields.hour, 0..=23),
                'M' => (&mut fields.minute, 0..=59),
                'S' => (&mut fields.second, 0..=60),
                _ => return None,
            };
            if !range.contains(&value) {
                return None;
            }
            *slot = Some(value);
            text = rest;
            pattern = &after[specifier.len_utf8()..];
        } else if character.is_whitespace() {
            text = text.trim_start();
            pattern = pattern.trim_start();
        } else {
            text = text.strip_prefix(character)?;
            pattern = &pattern[character.len_utf8()..];
        }
    }
    Some(text)
}

/// Scan a `%Y` year: an explicit sign takes any number of digits, otherwise at
/// most four.
fn scan_signed_year(text: &str) -> Option<(&str, i64)> {
    if let Some(digits) = text.strip_prefix('-') {
        let (rest, value) = scan_number(digits, usize::MAX)?;
        Some((rest, 0_i64.checked_sub(value)?))
    } else if let Some(digits) = text.strip_prefix('+') {
        scan_number(digits, usize::MAX)
    } else {
        scan_number(text, 4)
    }
}

/// Scan one to `max` ASCII digits, as `chrono::format::scan::number` did.
fn scan_number(text: &str, max: usize) -> Option<(&str, i64)> {
    let mut value = 0_i64;
    let mut consumed = 0;
    for byte in text.bytes().take(max) {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
        consumed += 1;
    }
    (consumed > 0).then(|| (&text[consumed..], value))
}

/// Scan fraction digits after a `.`, keeping nine and skipping the rest.
fn scan_fraction(text: &str) -> Option<(&str, u32)> {
    let (rest, value) = scan_number(text, 9)?;
    let consumed = u32::try_from(text.len() - rest.len()).ok()?;
    let nanos = u32::try_from(value).ok()? * 10_u32.pow(9 - consumed);
    Some((
        rest.trim_start_matches(|character: char| character.is_ascii_digit()),
        nanos,
    ))
}

/// Scan `Z`, `z`, or a signed `HH<sep>MM` offset below 24 hours, as
/// `chrono::format::scan::timezone_offset` did for RFC 3339.
fn scan_offset(text: &str, separator: impl Fn(&str) -> Option<&str>) -> Option<(&str, i32)> {
    if let Some(rest) = text.strip_prefix(['Z', 'z']) {
        return Some((rest, 0));
    }
    let (rest, negative) = match text.strip_prefix('+') {
        Some(rest) => (rest, false),
        None => (text.strip_prefix(['-', '\u{2212}'])?, true),
    };
    let two_digits = |text: &str| -> Option<i32> {
        let bytes = text.as_bytes().get(..2)?;
        bytes
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| i32::from(bytes[0] - b'0') * 10 + i32::from(bytes[1] - b'0'))
    };
    let hours = two_digits(rest)?;
    let rest = separator(&rest[2..])?;
    let minutes = two_digits(rest).filter(|minutes| *minutes < 60)?;
    let seconds = hours * 3600 + minutes * 60;
    if seconds >= 86_400 {
        return None;
    }
    Some((&rest[2..], if negative { -seconds } else { seconds }))
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::civil::date;

    use super::{
        ISO_DATE, ISO_DATETIME_FRACTION, ISO_DATETIME_MINUTES, SPACE_DATETIME_FRACTION,
        SPACE_DATETIME_MINUTES, SecondsFormat, UTC_SECONDS_Z, days_between, format_civil,
        format_local, format_utc, iso_date, parse_civil_datetime, parse_date, parse_rfc3339,
        parse_rfc3339_relaxed, parse_rfc3339_with_offset, parse_utc_datetime, rfc3339, to_rfc3339,
        unix_seconds, utc_date, utc_midnight, utc_seconds_z,
    };

    #[test]
    fn strftime_formatting_matches_chrono_for_every_call_site_pattern() {
        // Goldens are chrono 0.4.45 `format(pattern)` output for the same instant.
        let value = instant("2026-08-04T05:06:07.0123456Z");
        let cases = [
            ("%Y%m%dT%H%M%SZ", "20260804T050607Z"),
            ("%Y%m%d-%H%M%S", "20260804-050607"),
            ("%Y-%m-%d %H:%M UTC", "2026-08-04 05:06 UTC"),
            ("%Y-%m-%dT%H:%M:%S%.6fZ", "2026-08-04T05:06:07.012345Z"),
            (UTC_SECONDS_Z, "2026-08-04T05:06:07Z"),
            (ISO_DATE, "2026-08-04"),
            ("%H:%M", "05:06"),
        ];
        for (pattern, expected) in cases {
            assert_eq!(format_utc(value, pattern), expected, "{pattern}");
        }
        assert_eq!(
            format_utc(instant("-000042-01-02T00:00:00Z"), "%Y%m%d"),
            "-00420102"
        );
        // Unsupported sequences are copied verbatim rather than guessed.
        assert_eq!(
            format_civil(date(2026, 8, 4).at(0, 0, 0, 0), "%q %% 100%"),
            "%q %% 100%"
        );
        // Host-zone output keeps the pattern's shape whatever `TZ` is.
        let local = format_local(value, "%H:%M");
        assert_eq!(local.len(), 5);
        assert_eq!(local.as_bytes()[2], b':');
    }

    #[test]
    fn calendar_and_epoch_helpers_match_chrono_arithmetic() {
        // chrono's `timestamp()` floors; jiff's `as_second()` truncates.
        assert_eq!(unix_seconds(instant("2024-01-01T00:00:00Z")), 1_704_067_200);
        assert_eq!(unix_seconds(instant("1970-01-01T00:00:01.5Z")), 1);
        assert_eq!(unix_seconds(instant("1969-12-31T23:59:59.5Z")), -1);
        assert_eq!(unix_seconds(instant("1969-12-31T23:59:59Z")), -1);
        assert_eq!(
            utc_date(instant("2026-08-14T23:59:59.9Z")),
            date(2026, 8, 14)
        );
        assert_eq!(
            utc_midnight(date(2026, 8, 14)),
            Some(instant("2026-08-14T00:00:00Z"))
        );
        assert_eq!(utc_midnight(date(9999, 12, 31)), None);
        assert_eq!(days_between(date(2026, 8, 10), date(2026, 8, 14)), 4);
        assert_eq!(days_between(date(2026, 8, 14), date(2026, 8, 10)), -4);
        assert_eq!(days_between(date(2024, 2, 28), date(2024, 3, 1)), 2);
    }

    fn instant(text: &str) -> Timestamp {
        text.parse().expect("test instant parses")
    }

    #[test]
    fn rfc3339_matches_chrono_seconds_formats() {
        let whole = instant("2026-08-14T12:00:00Z");
        let millis = instant("2026-08-14T12:00:00.25Z");
        let micros = instant("2026-08-14T12:00:00.123456Z");
        let nanos = instant("2026-08-14T12:00:00.123456789Z");
        // Goldens are the strings chrono 0.4.45 produced for the same instants.
        let cases = [
            (whole, SecondsFormat::Secs, true, "2026-08-14T12:00:00Z"),
            (nanos, SecondsFormat::Secs, true, "2026-08-14T12:00:00Z"),
            (
                nanos,
                SecondsFormat::Secs,
                false,
                "2026-08-14T12:00:00+00:00",
            ),
            (
                whole,
                SecondsFormat::Micros,
                true,
                "2026-08-14T12:00:00.000000Z",
            ),
            (
                nanos,
                SecondsFormat::Micros,
                true,
                "2026-08-14T12:00:00.123456Z",
            ),
            (
                nanos,
                SecondsFormat::Micros,
                false,
                "2026-08-14T12:00:00.123456+00:00",
            ),
            (whole, SecondsFormat::AutoSi, true, "2026-08-14T12:00:00Z"),
            (
                millis,
                SecondsFormat::AutoSi,
                true,
                "2026-08-14T12:00:00.250Z",
            ),
            (
                micros,
                SecondsFormat::AutoSi,
                false,
                "2026-08-14T12:00:00.123456+00:00",
            ),
            (
                nanos,
                SecondsFormat::AutoSi,
                false,
                "2026-08-14T12:00:00.123456789+00:00",
            ),
        ];
        for (timestamp, precision, use_z, expected) in cases {
            assert_eq!(rfc3339(timestamp, precision, use_z), expected);
        }
        assert_eq!(utc_seconds_z(nanos), "2026-08-14T12:00:00Z");
        assert_eq!(to_rfc3339(whole), "2026-08-14T12:00:00+00:00");
        assert_eq!(to_rfc3339(millis), "2026-08-14T12:00:00.250+00:00");
    }

    #[test]
    fn rfc3339_pads_and_signs_years_like_chrono() {
        let early = instant("0042-01-02T03:04:05Z");
        assert_eq!(utc_seconds_z(early), "0042-01-02T03:04:05Z");
        let before_epoch = instant("1969-12-31T23:59:59.5Z");
        assert_eq!(utc_seconds_z(before_epoch), "1969-12-31T23:59:59Z");
        let negative = instant("-000001-06-01T00:00:00Z");
        assert_eq!(utc_seconds_z(negative), "-0001-06-01T00:00:00Z");
        assert_eq!(iso_date(date(2026, 7, 4)), "2026-07-04");
        assert_eq!(iso_date(date(7, 1, 2)), "0007-01-02");
        assert_eq!(iso_date(date(-1, 1, 2)), "-0001-01-02");
    }

    #[test]
    fn strict_rfc3339_accepts_what_chrono_accepted() {
        let cases = [
            ("2026-08-14T12:00:00Z", "2026-08-14T12:00:00Z", 0),
            ("2026-08-14t12:00:00z", "2026-08-14T12:00:00Z", 0),
            ("2026-08-14 12:00:00Z", "2026-08-14T12:00:00Z", 0),
            ("2026-08-14T12:00:00+00:00", "2026-08-14T12:00:00Z", 0),
            ("2026-08-14T12:00:00-00:00", "2026-08-14T12:00:00Z", 0),
            ("2026-08-14T13:30:00+01:30", "2026-08-14T12:00:00Z", 5400),
            (
                "2026-08-14T07:00:00\u{2212}05:00",
                "2026-08-14T12:00:00Z",
                -18_000,
            ),
            ("2026-08-14T12:00:00.5Z", "2026-08-14T12:00:00.5Z", 0),
            (
                "2026-08-14T12:00:00.1234567891234Z",
                "2026-08-14T12:00:00.123456789Z",
                0,
            ),
            ("2026-08-15T11:59:00+23:59", "2026-08-14T12:00:00Z", 86_340),
            ("2026-08-14T12:00:60Z", "2026-08-14T12:00:59Z", 0),
            ("2026-08-14T12:00:60.25Z", "2026-08-14T12:00:59.25Z", 0),
            ("0000-01-01T00:00:00Z", "0000-01-01T00:00:00Z", 0),
            ("2024-02-29T00:00:00Z", "2024-02-29T00:00:00Z", 0),
        ];
        for (text, expected, offset) in cases {
            let (timestamp, parsed_offset) =
                parse_rfc3339_with_offset(text).unwrap_or_else(|| panic!("{text} should parse"));
            assert_eq!(timestamp, instant(expected), "{text}");
            assert_eq!(parsed_offset.seconds(), offset, "{text}");
        }
    }

    #[test]
    fn strict_rfc3339_rejects_what_chrono_rejected() {
        for text in [
            "",
            "2026-08-14",
            "2026-08-14T12:00Z",
            "2026-08-14T12:00:00",
            "2026-08-14T12:00:00ZZ",
            "2026-08-14T12:00:00Z ",
            " 2026-08-14T12:00:00Z",
            "2026-08-14T12:00:00.Z",
            "2026-08-14T12:00:00,5Z",
            "2026-08-14T12:00:00+0000",
            "2026-08-14T12:00:00+00",
            "2026-08-14T12:00:00+24:00",
            "2026-08-14T12:00:00+05:60",
            "2026-08-14T12:00:00UTC",
            "2026-08-14X12:00:00Z",
            "2026-08-14T24:00:00Z",
            "2026-08-14T12:60:00Z",
            "2026-08-14T12:00:61Z",
            "2026-02-30T12:00:00Z",
            "2026-13-01T12:00:00Z",
            "2026-00-01T12:00:00Z",
            "26-08-14T12:00:00Z",
            "+2026-08-14T12:00:00Z",
            "20260814T120000Z",
            "2026-8-14T12:00:00Z",
            "2023-02-29T00:00:00Z",
        ] {
            assert_eq!(parse_rfc3339(text), None, "{text:?} should be rejected");
        }
    }

    #[test]
    fn relaxed_rfc3339_matches_chrono_from_str() {
        let expected = instant("2026-08-14T12:00:00Z");
        for text in [
            "2026-08-14T12:00:00Z",
            "2026-08-14T12:00:00+00:00",
            "2026-08-14 12:00:00 UTC",
            "2026-08-14T12:00:00utc",
            "2026-08-14T12:00:00 +00 00",
            "2026-08-14T12:00:00 Z  ",
            "2026 - 08 - 14T12 : 00 : 00Z",
            "  2026-8-14T12:0:0Z",
            "+2026-08-14T12:00:00Z",
            "2026-08-14T13:00:00+01::00",
        ] {
            assert_eq!(parse_rfc3339_relaxed(text), Some(expected), "{text:?}");
        }
        assert_eq!(
            parse_rfc3339_relaxed("2026-08-14T12:00:00.75Z"),
            Some(instant("2026-08-14T12:00:00.75Z"))
        );
        for text in [
            "2026-08-14T12:00Z",
            "2026-08-14T12:00:00",
            "2026-08-14T12:00:00+00",
            "2026-08-14T12:00:00+24:00",
            "2026-08-14T12:00:00Zx",
            "2026-08-14X12:00:00Z",
            "2026-08-14T12:00:00.Z",
        ] {
            assert_eq!(
                parse_rfc3339_relaxed(text),
                None,
                "{text:?} should be rejected"
            );
        }
    }

    #[test]
    fn strftime_patterns_accept_what_chrono_naive_parsing_accepted() {
        let accepted = [
            (
                ISO_DATETIME_FRACTION,
                "2026-08-14T12:00:00",
                "2026-08-14T12:00:00Z",
            ),
            (
                ISO_DATETIME_FRACTION,
                "2026-08-14T12:00:00.5",
                "2026-08-14T12:00:00.5Z",
            ),
            (
                ISO_DATETIME_FRACTION,
                "2026-8-4T1:2:3",
                "2026-08-04T01:02:03Z",
            ),
            (
                ISO_DATETIME_FRACTION,
                "2026-08-14T 12: 00: 00",
                "2026-08-14T12:00:00Z",
            ),
            (
                ISO_DATETIME_FRACTION,
                "2026-08-14T12:00:60",
                "2026-08-14T12:00:59Z",
            ),
            (
                SPACE_DATETIME_FRACTION,
                "2026-08-14 12:00:00.123",
                "2026-08-14T12:00:00.123Z",
            ),
            (
                SPACE_DATETIME_FRACTION,
                "2026-08-1412:00:00",
                "2026-08-14T12:00:00Z",
            ),
            (
                SPACE_DATETIME_FRACTION,
                "2026-08-14   12:00:00",
                "2026-08-14T12:00:00Z",
            ),
            (
                ISO_DATETIME_MINUTES,
                "2026-08-14T12:34",
                "2026-08-14T12:34:00Z",
            ),
            (
                SPACE_DATETIME_MINUTES,
                "2026-08-14 12:34",
                "2026-08-14T12:34:00Z",
            ),
            (
                UTC_SECONDS_Z,
                "2026-08-14T12:00:00Z",
                "2026-08-14T12:00:00Z",
            ),
            (
                UTC_SECONDS_Z,
                "-0001-08-14T12:00:00Z",
                "-000001-08-14T12:00:00Z",
            ),
        ];
        for (pattern, text, expected) in accepted {
            assert_eq!(
                parse_utc_datetime(text, pattern),
                Some(instant(expected)),
                "{pattern} {text:?}"
            );
        }
    }

    #[test]
    fn strftime_patterns_reject_what_chrono_naive_parsing_rejected() {
        let rejected = [
            (ISO_DATETIME_FRACTION, "2026-08-14T12:00:00Z"),
            (ISO_DATETIME_FRACTION, "2026-08-14T12:00:00."),
            (ISO_DATETIME_FRACTION, "2026-08-14T12:00"),
            (ISO_DATETIME_FRACTION, "2026-08-14 12:00:00"),
            (ISO_DATETIME_FRACTION, "2026-08-14T12:00:00 "),
            (SPACE_DATETIME_FRACTION, "2026-08-14T12:00:00"),
            (ISO_DATETIME_MINUTES, "2026-08-14T12:34:56"),
            (UTC_SECONDS_Z, "2026-08-14T12:00:00"),
            (UTC_SECONDS_Z, "2026-08-14T12:00:00.5Z"),
            (UTC_SECONDS_Z, "2026-08-14T12:00:00z"),
            (UTC_SECONDS_Z, "2026-08-14T12:00:00+00:00"),
            (UTC_SECONDS_Z, "2026-02-30T12:00:00Z"),
            (UTC_SECONDS_Z, "2026-08-14T24:00:00Z"),
            (UTC_SECONDS_Z, "2026-08-14T12:00:61Z"),
            (UTC_SECONDS_Z, "12026-08-14T12:00:00Z"),
            (UTC_SECONDS_Z, "2026-08-14T12:00:00Z%"),
        ];
        for (pattern, text) in rejected {
            assert_eq!(
                parse_utc_datetime(text, pattern),
                None,
                "{pattern} {text:?}"
            );
        }
        assert_eq!(
            parse_civil_datetime("9999-12-31T23:00:00Z", UTC_SECONDS_Z),
            Some(date(9999, 12, 31).at(23, 0, 0, 0))
        );
        assert_eq!(parse_civil_datetime("2026-08-14", ISO_DATE), None);
        assert_eq!(
            parse_civil_datetime("2026-08-14T12:00", "%Y-%m-%dT%H:%q"),
            None
        );
    }

    #[test]
    fn values_outside_jiff_range_are_the_documented_divergence() {
        // chrono accepted each of these; jiff cannot represent them.
        assert_eq!(parse_rfc3339("9999-12-31T23:59:59Z"), None);
        assert_eq!(parse_rfc3339_relaxed("+12026-08-14T12:00:00Z"), None);
        assert_eq!(
            parse_utc_datetime("+12026-08-14T12:00:00Z", UTC_SECONDS_Z),
            None
        );
        assert_eq!(
            parse_utc_datetime("9999-12-31T23:00:00Z", UTC_SECONDS_Z),
            None
        );
        assert_eq!(parse_date("+20260-08-14", ISO_DATE), None);
        assert_eq!(parse_date("-10000-01-01", ISO_DATE), None);
    }

    #[test]
    fn date_pattern_matches_chrono_naive_date_parsing() {
        for (text, expected) in [
            ("2026-08-14", date(2026, 8, 14)),
            ("2026-8-4", date(2026, 8, 4)),
            (" 2026- 08-14", date(2026, 8, 14)),
            ("+2026-08-14", date(2026, 8, 14)),
            ("-0001-08-14", date(-1, 8, 14)),
            ("0000-01-01", date(0, 1, 1)),
        ] {
            assert_eq!(parse_date(text, ISO_DATE), Some(expected), "{text:?}");
        }
        for text in [
            "",
            "2026-08-14 ",
            "2026-08-14T00:00:00",
            "2026/08/14",
            "2026-08",
            "2026-08-",
            "2026-02-30",
            "2026-00-10",
            "2026-08-32",
            "20260-08-14",
            "2026-008-14",
            "--2026-08-14",
            "+99999999999999999999-01-01",
        ] {
            assert_eq!(
                parse_date(text, ISO_DATE),
                None,
                "{text:?} should be rejected"
            );
        }
    }
}
