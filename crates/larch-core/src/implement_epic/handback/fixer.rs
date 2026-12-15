//! Protocol 2's fixer past the fixer limit (#9175): the fixer's hand-back
//! file `fixer-<n>.md`, which `fixer-check` reads.
//!
//! ```text
//! round: <n>
//! head: <each PR's head, 40 hex digits, or - for a PR merged already; comma-separated>
//! answers: <step dir>/candidate-answers-<n>.md fixed <n> disputed <n> later <n>
//! changed: <what it changed, in a line>
//! checks: <each check it ran and its result, ;-separated, or none>
//! ```
//!
//! The owner's decisions file `decisions-<n>.md` is checked by
//! [`super::super::answers::check_decisions`].

use super::super::{answers::Counts, timeline::is_full_sha};
use super::split_keys;

const KEYS: [&str; 5] = ["round", "head", "answers", "changed", "checks"];

/// A fixer's hand-back file, in its form.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FixerHandback {
    pub round: u32,
    /// Each PR's head in the PRs' order; `None` for a PR merged already.
    pub heads: Vec<Option<String>>,
    /// The candidate answers file's path, as written.
    pub answers: String,
    pub counts: Counts,
    pub changed: String,
    pub checks: String,
}

impl FixerHandback {
    /// The heads as the file gives them: comma-separated, `-` for a PR merged
    /// already.
    #[must_use]
    pub fn heads_text(&self) -> String {
        self.heads
            .iter()
            .map(|head| head.as_deref().unwrap_or("-"))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The `handback` log text `fixer-check` writes on success:
    /// `fix <n> <heads> fixed <n> disputed <n> later <n>`.
    #[must_use]
    pub fn log_text(&self) -> String {
        format!(
            "fix {} {} fixed {} disputed {} later {}",
            self.round,
            self.heads_text(),
            self.counts.fixed,
            self.counts.disputed,
            self.counts.later
        )
    }
}

/// The round of a fixer's hand-back file name, `fixer-<n>.md`, `n` above 0.
#[must_use]
pub fn file_round(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("fixer-")?.strip_suffix(".md")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|round| *round > 0)
}

/// Parse a fixer's hand-back file.
///
/// # Errors
/// Names the first fault: a line that is not `key: value`, an unknown,
/// duplicate or missing key, a round that is no number above 0, a head that
/// is neither 40 hex digits nor `-`, an `answers` value out of its form, and
/// a blank `changed` or `checks`.
pub fn parse(text: &str) -> Result<FixerHandback, String> {
    let (keys, _) = split_keys(text, &KEYS, &[])?;
    let value = |key: &str| keys.get(key).map_or("", String::as_str);
    let round = value("round")
        .parse::<u32>()
        .ok()
        .filter(|round| *round > 0)
        .ok_or_else(|| format!("`round` is not a round: `{}`", value("round")))?;
    let heads = value("head")
        .split(',')
        .map(|head| match head.trim() {
            "-" => Ok(None),
            head if is_full_sha(head) => Ok(Some(head.to_owned())),
            head => Err(format!(
                "head `{head}` is neither 40 hex digits nor `-` for a merged PR"
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (answers, counts) = answers_value(value("answers"))?;
    for key in ["changed", "checks"] {
        if value(key).is_empty() {
            return Err(format!("`{key}` is blank"));
        }
    }
    Ok(FixerHandback {
        round,
        heads,
        answers,
        counts,
        changed: value("changed").to_owned(),
        checks: value("checks").to_owned(),
    })
}

/// `<path> fixed <n> disputed <n> later <n>`.
fn answers_value(text: &str) -> Result<(String, Counts), String> {
    let form = || format!("`answers` reads `<path> fixed <n> disputed <n> later <n>`: `{text}`");
    let words: Vec<&str> = text.rsplitn(7, ' ').collect();
    let [
        later,
        later_word,
        disputed,
        disputed_word,
        fixed,
        fixed_word,
        path,
    ] = words.as_slice()
    else {
        return Err(form());
    };
    let count = |word: &str| word.parse::<usize>().map_err(|_| form());
    if (*fixed_word, *disputed_word, *later_word) != ("fixed", "disputed", "later")
        || path.trim().is_empty()
    {
        return Err(form());
    }
    Ok((
        path.trim().to_owned(),
        Counts {
            fixed: count(fixed)?,
            disputed: count(disputed)?,
            later: count(later)?,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn file(round: &str, head: &str) -> String {
        format!(
            "round: {round}\nhead: {head}\nanswers: /r/steps/s4/candidate-answers-3.md fixed 2 disputed 0 later 1\nchanged: fixed the parser\nchecks: cargo test: ok\n"
        )
    }

    #[test]
    fn a_fixer_file_in_its_form_parses() {
        let parsed = parse(&file("3", &format!("{HEAD},-"))).expect("parsed");
        assert_eq!(parsed.round, 3);
        assert_eq!(parsed.heads, vec![Some(HEAD.to_owned()), None]);
        assert_eq!(parsed.answers, "/r/steps/s4/candidate-answers-3.md");
        assert_eq!(
            parsed.counts,
            Counts {
                fixed: 2,
                disputed: 0,
                later: 1
            }
        );
        assert_eq!(
            parsed.log_text(),
            format!("fix 3 {HEAD},- fixed 2 disputed 0 later 1")
        );
    }

    #[test]
    fn a_fixer_file_out_of_form_is_refused() {
        assert!(parse(&file("3", "0123456")).is_err(), "a short head");
        assert!(parse(&file("0", HEAD)).is_err(), "round 0");
        assert!(parse(&file("x", HEAD)).is_err(), "no round");
        assert!(parse(&format!("{}extra: 1\n", file("3", HEAD))).is_err());
        let no_counts = file("3", HEAD).replace(" later 1", "");
        assert!(parse(&no_counts).is_err());
        let blank = file("3", HEAD).replace("fixed the parser", "");
        assert!(parse(&blank).is_err());
    }

    #[test]
    fn only_fixer_files_name_a_round() {
        assert_eq!(file_round("fixer-3.md"), Some(3));
        for name in [
            "fixer-0.md",
            "fixer-.md",
            "fixer-3.md.tmp",
            "fixer-3x.md",
            "fix-3.md",
        ] {
            assert_eq!(file_round(name), None, "{name}");
        }
    }
}
