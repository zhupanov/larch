//! What a run finds (section 14): filed issues become steps at once, and
//! anomalies are logged as `A<n>.` entries.

use super::table::{StateTable, Step, StepKind, reference_parts};

/// The kind of a filed issue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FoundKind {
    /// A bug: an `issue` step named `b<n>`, labeled `bug`.
    Bug,
    /// Work left undone or a finding left for later: an `issue` step `w<n>`.
    Work,
    /// Only a person can act: a `person` step `p<n>` on the waiting list.
    Person,
}

impl FoundKind {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "bug" => Some(Self::Bug),
            "work" => Some(Self::Work),
            "person" => Some(Self::Person),
            _ => None,
        }
    }

    const fn letter(self) -> char {
        match self {
            Self::Bug => 'b',
            Self::Work => 'w',
            Self::Person => 'p',
        }
    }
}

/// The step name for a filed issue: `b<n>`, `w<n>`, or `p<n>`, with `-2`,
/// `-3`, ... on a clash.
///
/// # Errors
/// Refuses an issue reference without a number.
pub fn step_name(kind: FoundKind, issue: &str, table: &StateTable) -> Result<String, String> {
    let (_, number) =
        reference_parts(issue, '#').ok_or_else(|| format!("`{issue}` is no issue"))?;
    let base = format!("{}{number}", kind.letter());
    if table.get(&base).is_none() {
        return Ok(base);
    }
    (2_u32..=10_000)
        .map(|suffix| format!("{base}-{suffix}"))
        .find(|name| table.get(name).is_none())
        .ok_or_else(|| "no free step name".to_owned())
}

/// The step a filed issue becomes. It is inserted first by the caller.
///
/// # Errors
/// As [`step_name`].
pub fn found_step(kind: FoundKind, issue: &str, table: &StateTable) -> Result<Step, String> {
    let name = step_name(kind, issue, table)?;
    let step_kind = if kind == FoundKind::Person {
        StepKind::Person
    } else {
        StepKind::Issue
    };
    Ok(Step::new(&name, step_kind, Some(issue)))
}

/// The next anomaly number in an `anomalies.md`.
#[must_use]
pub fn next_anomaly(text: &str) -> u32 {
    text.lines()
        .filter_map(|line| {
            line.strip_prefix('A')?
                .split_once('.')?
                .0
                .parse::<u32>()
                .ok()
        })
        .max()
        .map_or(1, |largest| largest + 1)
}

/// One anomaly entry: what, where, what was done instead, and how it was filed.
#[must_use]
pub fn anomaly_entry(number: u32, what: &str, place: &str, instead: &str, filed: &str) -> String {
    let one = super::table::one_line;
    format!(
        "A{number}. {}\nWhere: {}\nInstead: {}\nFiled as: {}\n",
        one(what),
        one(place),
        one(instead),
        one(filed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_clash_into_suffixes() {
        let mut table = StateTable::default();
        assert_eq!(
            step_name(FoundKind::Bug, "o/r#42", &table).as_deref(),
            Ok("b42")
        );
        table.steps.push(Step::new("b42", StepKind::Issue, None));
        table.steps.push(Step::new("b42-2", StepKind::Issue, None));
        assert_eq!(
            step_name(FoundKind::Bug, "o/s#42", &table).as_deref(),
            Ok("b42-3")
        );
        let person = found_step(FoundKind::Person, "o/r#7", &table).expect("step");
        assert_eq!(
            (person.name.as_str(), person.kind),
            ("p7", StepKind::Person)
        );
        let work = found_step(FoundKind::Work, "o/r#8", &table).expect("step");
        assert_eq!((work.name.as_str(), work.kind), ("w8", StepKind::Issue));
        assert!(step_name(FoundKind::Work, "nope", &table).is_err());
        assert_eq!(FoundKind::parse("bug"), Some(FoundKind::Bug));
        assert_eq!(FoundKind::parse("x"), None);
    }

    #[test]
    fn anomalies_number_in_order() {
        assert_eq!(next_anomaly(""), 1);
        let entry = anomaly_entry(
            1,
            "helper\tfailed",
            "checkpoint",
            "retried",
            "- no SKILL_BUGS_REPO",
        );
        assert!(entry.starts_with("A1. helper failed\n"));
        assert!(entry.ends_with("Filed as: - no SKILL_BUGS_REPO\n"));
        assert_eq!(next_anomaly(&format!("{entry}\nA7. x\n")), 8);
    }
}
