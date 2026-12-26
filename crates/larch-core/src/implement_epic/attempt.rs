//! One attempt of `land`, `reformat-do` or `reformat-check` (#9780).
//!
//! Its identity and inputs are kept before its work starts, and the digest of
//! the result the command itself printed after it, so a record takes no other
//! output.

use super::{is_token, table::one_line};
use crate::hex_lower;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::fmt;

/// The command an attempt ran.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttemptVerb {
    Land,
    ReformatDo,
    ReformatCheck,
}

impl AttemptVerb {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Land => "land",
            Self::ReformatDo => "reformat-do",
            Self::ReformatCheck => "reformat-check",
        }
    }

    /// The verb a job of an older larch ran, by the job's name
    /// `<verb>-<k>`; an owner's landing is `landing-<k>`.
    #[must_use]
    pub fn of_job(job: &str) -> Option<Self> {
        let (name, number) = job.rsplit_once('-')?;
        number.parse::<u32>().ok()?;
        Some(match name {
            "land" | "landing" => Self::Land,
            "reformat-do" => Self::ReformatDo,
            "reformat-check" => Self::ReformatCheck,
            _ => return None,
        })
    }
}

/// What an attempt's command printed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AttemptEnd {
    /// The digest of the printed result ([`digest`]).
    pub result: String,
    /// It did nothing because another job of the step was running, so it
    /// replaces no earlier attempt.
    pub yielded: bool,
    /// It is a landing whose every PR merged as agreed; an older larch, which
    /// did not say, counts as none.
    #[serde(default)]
    pub merged: bool,
}

/// An attempt's record.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Attempt {
    /// `<k>.<nonce>`, `k` its place among the step's attempts.
    pub id: String,
    /// The run directory's name.
    pub run: String,
    pub step: String,
    pub verb: AttemptVerb,
    /// The background job it ran in, `-` for none.
    pub job: String,
    pub project: String,
    /// The step's issue.
    pub issue: Option<String>,
    /// The branch a reformat makes or checks.
    pub branch: Option<String>,
    /// The PRs in order, each with the head it started from; none for a
    /// reformat that has yet to make its PR.
    pub prs: Vec<String>,
    pub heads: Vec<String>,
    /// The commit a reformat's formatters start from: the default branch's
    /// tip, or the PR's merge base; `None` when the forge showed none.
    pub base: Option<String>,
    pub end: Option<AttemptEnd>,
    /// Its result passed every check and was given to the record.
    pub accepted: bool,
}

impl fmt::Display for Attempt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verb = self.verb.as_str();
        write!(
            formatter,
            "{} {} ({verb}, job {})",
            self.step, self.id, self.job
        )
    }
}

const MARK: &str = "attempt ";

/// The first line of the result of attempt `id` of `step`.
#[must_use]
pub fn attempt_line(step: &str, id: &str) -> String {
    format!("{MARK}{step} {id}")
}

/// Whether `name` is `<step> <k>.<8 hex digits>`, as [`attempt_line`] has it.
fn is_name(name: &str) -> bool {
    let id = name.split_once(' ').filter(|(step, _)| is_token(step));
    id.and_then(|(_, id)| id.split_once('.'))
        .is_some_and(|(number, nonce)| {
            number.parse::<u32>().is_ok()
                && nonce.len() == 8
                && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// The `<step> <id>` an output names, `None` for an older larch's output.
///
/// # Errors
/// An output naming two, or a line of another form, never its text.
pub fn named(output: &str) -> Result<Option<&str>, String> {
    let mut names = output.lines().filter_map(|line| line.strip_prefix(MARK));
    let first = names.next();
    if names.next().is_some() {
        return Err("the output names more than one attempt".to_owned());
    }
    if first.is_some_and(|name| !is_name(name)) {
        return Err("the output's attempt line is not `<step> <k>.<8 hex digits>`".to_owned());
    }
    Ok(first)
}

/// The digest of a result, exact but for the newlines at its end.
#[must_use]
pub fn digest(output: &str) -> String {
    hex_lower(&Sha256::digest(output.trim_end_matches('\n')))
}

impl Attempt {
    /// Check `output`, given as this attempt's result for `verbs` of `run`.
    ///
    /// # Errors
    /// Both identities, never the output's own text.
    pub fn owns(&self, run: &str, verbs: &[AttemptVerb], output: &str) -> Result<(), String> {
        if self.run != run {
            return Err(format!("attempt {self} is of run {}, not {run}", self.run));
        }
        if !verbs.contains(&self.verb) {
            let wanted: Vec<&str> = verbs.iter().map(|verb| verb.as_str()).collect();
            return Err(format!(
                "attempt {self} is no result of {}",
                wanted.join(" or ")
            ));
        }
        let Some(end) = &self.end else {
            return Err(format!("attempt {self} kept no result"));
        };
        let given = digest(output);
        if end.result != given {
            return Err(format!(
                "attempt {self} printed result {}, and the file holds {given}",
                end.result
            ));
        }
        Ok(())
    }
}

/// Text from a file, short and on one line, for a refusal.
#[must_use]
pub fn shown(text: &str) -> String {
    one_line(text).chars().take(80).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_owned_only_whole_by_its_own_attempt() {
        let output = format!(
            "{}\nhead o/r#1 a b\nmerged s1",
            attempt_line("s1", "1.0123abcd")
        );
        let mut attempt = Attempt {
            id: "1.0123abcd".to_owned(),
            run: "run".to_owned(),
            step: "s1".to_owned(),
            verb: AttemptVerb::Land,
            job: "land-1".to_owned(),
            project: "o/r".to_owned(),
            issue: None,
            branch: None,
            prs: vec!["o/r#1".to_owned()],
            heads: vec!["a".to_owned()],
            base: None,
            end: None,
            accepted: false,
        };
        let land = [AttemptVerb::Land];
        assert!(attempt.owns("run", &land, &output).is_err());
        attempt.end = Some(AttemptEnd {
            result: digest(&output),
            yielded: false,
            merged: true,
        });
        assert_eq!(attempt.owns("run", &land, &format!("{output}\n\n")), Ok(()));
        for other in [" ", "\n ", "\r\n"] {
            let spaced = format!("{output}{other}");
            assert!(attempt.owns("run", &land, &spaced).is_err());
        }
        let spaced = output.replace(" b\n", " b \n");
        assert!(attempt.owns("run", &land, &spaced).is_err());
        assert!(attempt.owns("other", &land, &output).is_err());
        assert!(
            attempt
                .owns("run", &[AttemptVerb::ReformatDo], &output)
                .is_err()
        );
        let why = attempt
            .owns("run", &land, &format!("private\n{output}"))
            .expect_err("changed");
        assert!(why.contains("s1 1.0123abcd (land, job land-1)") && !why.contains("private"));
        assert_eq!(named(&output), Ok(Some("s1 1.0123abcd")));
        assert_eq!(named("merged s1"), Ok(None));
        assert!(named(&format!("{output}\n{output}")).is_err());
        for line in [
            "private words",
            "s1 1.0123abcd private",
            "s1 1.0123abcd ",
            "s1 1.private1",
            "s1 1.ab",
        ] {
            let why = named(&format!("attempt {line}")).map(|_| ());
            assert!(!why.expect_err(line).contains("private"));
        }
        assert_eq!(AttemptVerb::of_job("landing-2"), Some(AttemptVerb::Land));
        assert_eq!(AttemptVerb::of_job("green-2"), None);
    }
}
