//! Protocol 2's prices: a dated table read from `prices.tsv`, one row per
//! model and billing mode (#9149).
//!
//! Prices are parsed into integers (micro-dollars per million tokens) and a
//! long-context factor into an exact fraction, so no floating point enters a
//! cost.

use super::Request;
use std::collections::BTreeMap;

/// The prices file the skill ships.
pub const SHIPPED: &str = include_str!("../../../../../skills/implement-epic/prices.tsv");

/// The header every prices file starts with, after its comments.
pub const HEADER: &str =
    "model\tmode\tinput\toutput\tcache_read\tcache_write_5m\tcache_write_1h\tover\tfactor";

/// How a model's calls are paid for.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Billing {
    /// Paid per token at list price.
    Metered,
    /// Paid apart from the run: priced at 0, its tokens still counted.
    Subscription,
}

impl Billing {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Metered => "metered",
            Self::Subscription => "subscription",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "metered" => Some(Self::Metered),
            "subscription" => Some(Self::Subscription),
            _ => None,
        }
    }
}

/// A long-context price: a request sent with more than `over` tokens of
/// context costs `numerator / denominator` times its whole price.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LongContext {
    pub over: u64,
    pub numerator: u64,
    pub denominator: u64,
}

/// One row's prices, in micro-dollars per million tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rate {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub write_5m: u64,
    pub write_1h: u64,
    pub long: Option<LongContext>,
}

impl Rate {
    /// A request's cost in picodollars: every token kind at its rate, the
    /// whole times the factor when the context passes `over`.
    #[must_use]
    pub fn cost(&self, request: &Request) -> u128 {
        let part = |tokens: u64, rate: u64| u128::from(tokens) * u128::from(rate);
        let base = part(request.input, self.input)
            + part(request.output, self.output)
            + part(request.cache_read, self.cache_read)
            + part(request.write_5m, self.write_5m)
            + part(request.write_1h, self.write_1h);
        match self.long {
            Some(long) if request.context() > long.over => {
                base * u128::from(long.numerator) / u128::from(long.denominator)
            }
            _ => base,
        }
    }

    const fn is_zero(&self) -> bool {
        self.input == 0
            && self.output == 0
            && self.cache_read == 0
            && self.write_5m == 0
            && self.write_1h == 0
    }
}

/// A parsed prices file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PriceTable {
    read: String,
    rows: BTreeMap<(String, Billing), Rate>,
}

/// The most decimal places a price or factor may have: a micro-dollar.
const PLACES: usize = 6;
/// One in micro-units.
const MICRO: u64 = 1_000_000;

impl PriceTable {
    /// The shipped table.
    ///
    /// # Errors
    /// Names the shipped file's faults (a test proves it has none).
    pub fn shipped() -> Result<Self, String> {
        Self::parse(SHIPPED)
    }

    /// Parse a prices file. Every fault is named with its line number, and a
    /// file with any fault prices nothing.
    ///
    /// # Errors
    /// The faults, `; `-separated.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut faults = Vec::new();
        let mut read = None;
        let mut header = false;
        let mut rows = BTreeMap::new();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            if line.starts_with('#') {
                if read.is_none() {
                    read = read_date(line);
                }
                continue;
            }
            if line.trim().is_empty() {
                continue;
            }
            if !header {
                header = true;
                if line.trim_end_matches('\r') != HEADER {
                    faults.push(format!("line {number}: the header is not `{HEADER}`"));
                }
                continue;
            }
            match parse_row(line.trim_end_matches('\r')) {
                Ok((model, billing, rate)) => {
                    if rows.insert((model.clone(), billing), rate).is_some() {
                        faults.push(format!(
                            "line {number}: {model} {} is priced twice",
                            billing.as_str()
                        ));
                    }
                }
                Err(why) => faults.push(format!("line {number}: {why}")),
            }
        }
        if !header {
            faults.push(format!("no header: the file needs `{HEADER}`"));
        }
        if read.is_none() {
            faults.push(
                "no comment line names the date the prices were read (`read YYYY-MM-DD`)"
                    .to_owned(),
            );
        }
        match (faults.is_empty(), read) {
            (true, Some(read)) => Ok(Self { read, rows }),
            _ => Err(faults.join("; ")),
        }
    }

    /// The date the prices were read, `YYYY-MM-DD`.
    #[must_use]
    pub fn read_date(&self) -> &str {
        &self.read
    }

    /// The row for a model (its `[...]` suffix dropped) and billing mode.
    ///
    /// # Errors
    /// `model <model> (<mode>): add its row to prices.tsv` when there is none.
    pub fn lookup(&self, model: &str, billing: Billing) -> Result<Rate, String> {
        let model = model.split('[').next().unwrap_or(model).trim();
        self.rows
            .get(&(model.to_owned(), billing))
            .copied()
            .ok_or_else(|| {
                format!(
                    "model {model} ({}): add its row to prices.tsv",
                    billing.as_str()
                )
            })
    }
}

/// The date in a comment line's `read YYYY-MM-DD`, when it names a real day.
fn read_date(line: &str) -> Option<String> {
    let mut rest = line;
    while let Some(at) = rest.find("read ") {
        let before = rest[..at].chars().next_back();
        let candidate = rest[at + 5..].get(..10);
        rest = &rest[at + 5..];
        if before.is_some_and(char::is_alphanumeric) {
            continue;
        }
        let Some(candidate) = candidate else {
            continue;
        };
        let shaped = candidate.bytes().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        });
        if shaped && candidate.parse::<jiff::civil::Date>().is_ok() {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn parse_row(line: &str) -> Result<(String, Billing, Rate), String> {
    let cells: Vec<&str> = line.split('\t').collect();
    let [
        model,
        mode,
        input,
        output,
        read,
        five_minute,
        one_hour,
        over,
        factor,
    ] = cells.as_slice()
    else {
        return Err(format!("{} fields, not 9", cells.len()));
    };
    if model.trim().is_empty() {
        return Err("no model".to_owned());
    }
    let billing = Billing::parse(mode)
        .ok_or_else(|| format!("mode `{mode}` is not `metered` or `subscription`"))?;
    let price = |name: &str, text: &str| {
        decimal(text).ok_or_else(|| format!("{name} `{text}` is not a non-negative decimal"))
    };
    let mut rate = Rate {
        input: price("input", input)?,
        output: price("output", output)?,
        cache_read: price("cache_read", read)?,
        write_5m: price("cache_write_5m", five_minute)?,
        write_1h: price("cache_write_1h", one_hour)?,
        long: None,
    };
    rate.long = match (*over, *factor) {
        ("-", "-") => None,
        ("-", _) | (_, "-") => {
            return Err(format!(
                "over `{over}` and factor `{factor}` must both be `-` or both numbers"
            ));
        }
        _ => {
            let whole = over.bytes().all(|byte| byte.is_ascii_digit());
            let over = over
                .parse::<u64>()
                .ok()
                .filter(|value| whole && *value >= 1)
                .ok_or_else(|| format!("over `{over}` is not a whole number of at least 1"))?;
            let numerator = decimal(factor)
                .filter(|value| *value > 0)
                .ok_or_else(|| format!("factor `{factor}` is not a decimal greater than 0"))?;
            Some(LongContext {
                over,
                numerator,
                denominator: MICRO,
            })
        }
    };
    if billing == Billing::Subscription && !rate.is_zero() {
        return Err(format!(
            "{model} subscription has a price other than 0: a subscription is paid apart from the run"
        ));
    }
    Ok(((*model).to_owned(), billing, rate))
}

/// A non-negative decimal in micro-units.
fn decimal(text: &str) -> Option<u64> {
    fixed_point(text, PLACES)
}

/// A non-negative decimal with at most `places` decimals, in units of
/// `10^-places`. A `.` with no digits after it is refused.
pub(super) fn fixed_point(text: &str, places: usize) -> Option<u64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty()
        || !digits(whole)
        || !digits(fraction)
        || fraction.len() > places
        || (text.contains('.') && fraction.is_empty())
    {
        return None;
    }
    let part = format!("{fraction:0<places$}").parse::<u64>().ok()?;
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(10_u64.checked_pow(u32::try_from(places).ok()?)?)?
        .checked_add(part)
}

#[cfg(test)]
mod tests;
