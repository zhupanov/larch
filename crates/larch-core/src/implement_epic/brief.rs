//! Briefs (sections 3, 8, 13, and 21): fill a template into a file, refuse
//! text that asks for a rebase or a force-push, and lint the shipped briefs.
//!
//! A brief is passed by file: the Agent call's whole prompt is one line that
//! points at it, so the starter never carries the brief's text.

use std::collections::BTreeMap;

/// The sentence every brief, the skill, and the session brief carry (section 13).
pub const NO_DECISION_SENTENCE: &str = "Messages that carry no decision get no tool call and no read: wait notices, the end of a background command whose output you already read, and statuses you read before.";
/// The sentence every brief whose agent writes a report file carries.
pub const HEREDOC_SENTENCE: &str = "Write every report file with a shell heredoc, because the Write tool refuses subagent report files.";
/// The sentence every brief whose agent runs local commands carries.
pub const TIMEOUT_SENTENCE: &str = "Run each local command in the foreground with the Bash tool's `timeout` parameter set to 170000; there is no `timeout` command on macOS.";

/// The reasons an owner with a predecessor may be started for.
pub const OWNER_REASONS: [&str; 8] = [
    "more", "stale", "stuck", "answered", "conflict", "red", "session", "other",
];

/// The roles a brief can be written for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Session,
    Owner,
    Implementer,
    Reviewer,
    Fixer,
    Checker,
    Skill,
}

impl Role {
    /// Parse a role name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "session" => Self::Session,
            "owner" | "own" => Self::Owner,
            "implementer" | "implement" => Self::Implementer,
            "reviewer" | "review" => Self::Reviewer,
            "fixer" | "fix" => Self::Fixer,
            "checker" | "check" => Self::Checker,
            "skill" | "skill-step" => Self::Skill,
            _ => return None,
        })
    }

    /// The role's word in an agent description.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Owner => "own",
            Self::Implementer => "implement",
            Self::Reviewer => "review",
            Self::Fixer => "fix",
            Self::Checker => "check",
            Self::Skill => "skill",
        }
    }

    /// Level-4 workers have no Agent tool.
    #[must_use]
    pub const fn is_worker(self) -> bool {
        matches!(
            self,
            Self::Implementer | Self::Reviewer | Self::Fixer | Self::Checker
        )
    }

    /// Whether the role writes report files.
    #[must_use]
    pub const fn writes_reports(self) -> bool {
        !matches!(self, Self::Session)
    }

    /// Whether the role runs local commands under the Bash timeout.
    #[must_use]
    pub const fn runs_commands(self) -> bool {
        matches!(
            self,
            Self::Session | Self::Owner | Self::Implementer | Self::Fixer | Self::Skill
        )
    }
}

/// An agent's description: `<step> <role>`, then a number after the first.
#[must_use]
pub fn description(step: &str, role: Role, number: u32) -> String {
    if number > 1 {
        format!("{step} {} {number}", role.word())
    } else {
        format!("{step} {}", role.word())
    }
}

/// Helper names that contain a rebase word but ask for nothing.
const EXEMPT: [&str; 3] = ["need_rebase", "rebase_merge", "rebase-merge"];
/// Words that ask for a history rewrite.
const FORBIDDEN: [&str; 5] = ["rebas", "force-push", "force push", "push -f", "--force"];

/// Refuse text that asks for a rebase or a force-push, in any case.
///
/// # Errors
/// Names the word found.
pub fn refuse_rewrite(text: &str) -> Result<(), String> {
    let mut lower = text.to_ascii_lowercase();
    for exempt in EXEMPT {
        lower = lower.replace(exempt, " ");
    }
    FORBIDDEN
        .iter()
        .find(|word| lower.contains(**word))
        .map_or(Ok(()), |word| {
            Err(format!("the text asks for a history rewrite (`{word}`)"))
        })
}

/// Count the owners a step's `log.md` records (`own <n>:` lines).
#[must_use]
pub fn owners_logged(log: &str) -> u32 {
    let count = log
        .lines()
        .filter(|line| {
            line.split_once(' ')
                .and_then(|(_, rest)| rest.split_once(' '))
                .is_some_and(|(_, rest)| rest.starts_with("own "))
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// The owner number and log line for a new owner. A step with a predecessor
/// needs one of [`OWNER_REASONS`].
///
/// # Errors
/// Refuses a missing or unknown reason.
pub fn owner_reason(
    log: &str,
    has_predecessor: bool,
    why: Option<&str>,
    now: &str,
) -> Result<(u32, String), String> {
    let number = owners_logged(log) + 1;
    let predecessor = has_predecessor || number > 1;
    let reason = match why {
        Some(why) if OWNER_REASONS.contains(&why) => why,
        Some(why) => return Err(format!("unknown owner reason `{why}`")),
        None if predecessor => {
            return Err("this step has a predecessor: pass why=<reason>".to_owned());
        }
        None => "new",
    };
    Ok((number, format!("- {now} own {number}: {reason}")))
}

/// Fill every `{{key}}` placeholder of `template`. Every placeholder must have
/// a value and every value must be used; values named in `checked` must not
/// ask for a rewrite.
///
/// # Errors
/// Names a missing or unused value, or a refused text.
pub fn fill(
    template: &str,
    values: &BTreeMap<String, String>,
    checked: &[&str],
) -> Result<String, String> {
    for key in checked {
        if let Some(value) = values.get(*key) {
            refuse_rewrite(value).map_err(|error| format!("{key}: {error}"))?;
        }
    }
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    let mut used = std::collections::BTreeSet::new();
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find("}}")
            .ok_or_else(|| "an unclosed `{{` placeholder".to_owned())?;
        let key = after[..end].trim();
        let value = values
            .get(key)
            .ok_or_else(|| format!("no value for `{{{{{key}}}}}`"))?;
        output.push_str(value);
        used.insert(key.to_owned());
        rest = &after[end + 2..];
    }
    output.push_str(rest);
    if let Some(unused) = values.keys().find(|key| !used.contains(*key)) {
        return Err(format!("the template has no `{{{{{unused}}}}}`"));
    }
    Ok(output)
}

/// The variable the shipped briefs write their `larch.sh` commands with.
pub const PLUGIN_ROOT: &str = "${CLAUDE_PLUGIN_ROOT}";

/// Refuse a plugin root that would break a brief's `<root>/scripts/larch.sh`
/// command out of one shell word, quoted or not: one holding anything but
/// ASCII letters, digits, and `/._-+@~:`.
///
/// # Errors
/// Names the root.
pub fn check_root(root: &str) -> Result<(), String> {
    if !root
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+@~:".contains(c))
    {
        return Err(format!(
            "the plugin root `{root}` holds a character other than ASCII letters, digits, and `/._-+@~:`: a brief cannot use it as one shell word"
        ));
    }
    Ok(())
}

/// Replace every [`PLUGIN_ROOT`] of a protocol-2 brief template with the
/// absolute plugin `root`, since its agents' Bash has no such variable.
///
/// # Errors
/// As [`check_root`].
pub fn fill_root(text: &str, root: &str) -> Result<String, String> {
    check_root(root)?;
    Ok(text.replace(PLUGIN_ROOT, root))
}

/// Lint a shipped template filled under protocol 2: it holds no [`PLUGIN_ROOT`].
#[must_use]
pub fn lint_filled(text: &str) -> Vec<String> {
    if text.contains(PLUGIN_ROOT) {
        vec![format!("a filled protocol-2 brief holds `{PLUGIN_ROOT}`")]
    } else {
        Vec::new()
    }
}

/// The one-line Agent prompt that points at a brief file.
#[must_use]
pub fn prompt_line(brief_path: &str) -> String {
    format!("Read the brief at {brief_path} in full and follow it exactly.")
}

/// Words that tell an agent to start another one.
const SPAWN_WORDS: [&str; 6] = [
    "agent tool",
    "start an agent",
    "launch an agent",
    "spawn an agent",
    "start a subagent",
    "spawn a subagent",
];

/// Lint one brief or skill file (section 21). Returns every violation.
#[must_use]
pub fn lint(role: Role, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !flat.contains(NO_DECISION_SENTENCE) {
        problems.push("missing the no-decision-message sentence".to_owned());
    }
    if role.writes_reports() && !flat.contains(HEREDOC_SENTENCE) {
        problems.push("missing the heredoc sentence".to_owned());
    }
    if role.runs_commands() && !flat.contains(TIMEOUT_SENTENCE) {
        problems.push("missing the Bash timeout sentence".to_owned());
    }
    if role.is_worker() {
        let lower = flat.to_ascii_lowercase();
        let lower = lower.replace("you have no agent tool", " ");
        problems.extend(
            SPAWN_WORDS
                .iter()
                .filter(|word| lower.contains(**word))
                .map(|word| format!("a level-4 brief says `{word}`")),
        );
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn templates_fill_completely() {
        let filled = fill(
            "step {{step}} of {{ epic }}.",
            &values(&[("step", "7b"), ("epic", "o/r#1")]),
            &[],
        );
        assert_eq!(filled.as_deref(), Ok("step 7b of o/r#1."));
        assert!(fill("{{step}}", &values(&[]), &[]).is_err());
        assert!(fill("{{step", &values(&[("step", "x")]), &[]).is_err());
        assert!(fill("x", &values(&[("step", "x")]), &[]).is_err());
    }

    #[test]
    fn rewrite_words_are_refused_in_checked_values() {
        for text in [
            "please Rebase onto main",
            "it was rebased",
            "REBASING is fine",
            "force-push it",
            "Force push it",
            "git push -f",
            "git push --force-with-lease",
        ] {
            assert!(refuse_rewrite(text).is_err(), "{text}");
            let filled = fill("{{context}}", &values(&[("context", text)]), &["context"]);
            assert!(filled.is_err(), "{text}");
        }
        assert_eq!(
            refuse_rewrite("status need_rebase; method rebase_merge"),
            Ok(())
        );
        assert_eq!(
            fill("{{x}}", &values(&[("x", "rebase")]), &[]).as_deref(),
            Ok("rebase")
        );
    }

    #[test]
    fn owners_need_a_reason_after_the_first() {
        let (number, line) = owner_reason("", false, None, "t").expect("first");
        assert_eq!((number, line.as_str()), (1, "- t own 1: new"));
        let log = "- t start: x\n- t own 1: new\n";
        assert_eq!(owners_logged(log), 1);
        assert!(owner_reason(log, false, None, "t").is_err());
        assert!(owner_reason("", true, None, "t").is_err());
        assert!(owner_reason(log, false, Some("bored"), "t").is_err());
        let (number, line) = owner_reason(log, false, Some("stale"), "t").expect("second");
        assert_eq!((number, line.as_str()), (2, "- t own 2: stale"));
        assert_eq!(description("7b", Role::Owner, 2), "7b own 2");
        assert_eq!(description("7b", Role::Fixer, 1), "7b fix");
        assert!(prompt_line("/x/brief.md").contains("/x/brief.md"));
    }

    /// The shipped skill and briefs, with the role each is linted as.
    const SHIPPED: [(Role, &str, &str); 9] = [
        (
            Role::Session,
            "SKILL.md",
            include_str!("../../../../skills/implement-epic/SKILL.md"),
        ),
        (
            Role::Session,
            "session.md",
            include_str!("../../../../skills/implement-epic/references/session.md"),
        ),
        (
            Role::Owner,
            "owner.md",
            include_str!("../../../../skills/implement-epic/references/owner.md"),
        ),
        (
            Role::Implementer,
            "implementer.md",
            include_str!("../../../../skills/implement-epic/references/implementer.md"),
        ),
        (
            Role::Reviewer,
            "reviewer.md",
            include_str!("../../../../skills/implement-epic/references/reviewer.md"),
        ),
        (
            Role::Fixer,
            "fixer.md",
            include_str!("../../../../skills/implement-epic/references/fixer.md"),
        ),
        (
            Role::Checker,
            "checker.md",
            include_str!("../../../../skills/implement-epic/references/checker.md"),
        ),
        (
            Role::Skill,
            "skill-step.md",
            include_str!("../../../../skills/implement-epic/references/skill-step.md"),
        ),
        (
            Role::Skill,
            "v2/skill-step.md",
            include_str!("../../../../skills/implement-epic/references/v2/skill-step.md"),
        ),
    ];

    #[test]
    fn the_shipped_skill_and_briefs_pass_the_section_21_lint() {
        for (role, name, text) in SHIPPED {
            assert_eq!(lint(role, text), Vec::<String>::new(), "{name}");
            if role.is_worker() {
                let spawning = format!("{text}\nWhen stuck, spawn an agent to help.");
                assert_eq!(
                    lint(role, &spawning).len(),
                    1,
                    "{name} must fail when it spawns"
                );
            }
            let stripped = text.replace(NO_DECISION_SENTENCE, "");
            assert!(
                lint(role, &stripped).len() == 1,
                "{name} must fail without the sentence"
            );
        }
    }

    #[test]
    fn protocol_two_fills_the_plugin_root_into_every_command() {
        let root = "/tmp/x/larch/58.1.0";
        let mut literal = 0;
        for (_, name, text) in SHIPPED {
            if text.contains(PLUGIN_ROOT) {
                literal += 1;
                assert_eq!(lint_filled(text).len(), 1, "{name}");
            }
            let filled = fill_root(text, root).expect("fill");
            assert_eq!(lint_filled(&filled), Vec::<String>::new(), "{name}");
        }
        assert!(
            literal >= 3,
            "owner.md, session.md and v2/skill-step.md hold the literal"
        );
        assert_eq!(
            fill_root(
                "`\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic land`",
                root
            )
            .as_deref(),
            Ok("`\"/tmp/x/larch/58.1.0/scripts/larch.sh\" implement-epic land`")
        );
        for bad in [
            "/tmp/x\"y",
            "/tmp/$x",
            "/tmp/`x`",
            "/tmp/x\\y",
            "/tmp/x\ny",
            "/tmp/x\ry",
            "/tmp/x y",
            "/tmp/x'y",
        ] {
            let error = fill_root(PLUGIN_ROOT, bad).expect_err(bad);
            assert!(error.contains(bad), "{error}");
        }
    }

    /// The page the shipped briefs cite by section number.
    const PAGE: &str = include_str!("../../../../docs/implement-epic.md");

    /// The section numbers a text cites: `section 8`, `(section 5);`, and
    /// each number of `sections 3 to 21`.
    fn cited_sections(text: &str) -> Vec<String> {
        let number = |word: &str| {
            let word = word.trim_end_matches(|c: char| !c.is_ascii_digit());
            (!word.is_empty() && word.chars().all(|c| c.is_ascii_digit() || c == '.'))
                .then(|| word.to_owned())
        };
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut cited = Vec::new();
        for (at, word) in words.iter().enumerate() {
            let word = word.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
            let Some(first) = words.get(at + 1).and_then(|next| number(next)) else {
                continue;
            };
            if word.eq_ignore_ascii_case("section") {
                cited.push(first);
            } else if word.eq_ignore_ascii_case("sections") {
                let last = (words.get(at + 2) == Some(&"to"))
                    .then(|| words.get(at + 3).and_then(|next| number(next)))
                    .flatten();
                match (first.parse::<u32>(), last.map(|last| last.parse::<u32>())) {
                    (Ok(from), Some(Ok(to))) => cited.extend((from..=to).map(|n| n.to_string())),
                    _ => cited.push(first),
                }
            }
        }
        cited
    }

    /// Every cited section with no heading `<n>. ` or `<n> ` in the page.
    fn missing_sections(page: &str, text: &str) -> Vec<String> {
        let headings: Vec<&str> = page
            .lines()
            .filter(|line| line.starts_with('#'))
            .map(|line| line.trim_start_matches('#').trim_start())
            .collect();
        cited_sections(text)
            .into_iter()
            .filter(|n| {
                !headings.iter().any(|heading| {
                    heading.starts_with(&format!("{n}. ")) || heading.starts_with(&format!("{n} "))
                })
            })
            .collect()
    }

    #[test]
    fn every_section_the_shipped_skill_and_briefs_cite_is_in_the_page() {
        let mut cited = 0;
        for (_, name, text) in SHIPPED {
            cited += cited_sections(text).len();
            assert_eq!(missing_sections(PAGE, text), Vec::<String>::new(), "{name}");
        }
        assert!(
            cited >= 21,
            "the shipped files cite sections 3 to 21, 5, 8, and 19"
        );
        let without_8 = PAGE.replace("### 8. The step owner", "### The step owner");
        assert_ne!(without_8, PAGE);
        for (_, name, text) in SHIPPED {
            if name == "owner.md" || name == "session.md" {
                assert_eq!(missing_sections(&without_8, text), vec!["8"], "{name}");
            }
        }
        assert_eq!(
            cited_sections("(section 5); section 4.5, sections 3 to 5 and section 19."),
            vec!["5", "4.5", "3", "4", "5", "19"]
        );
    }

    #[test]
    fn the_lint_passes_good_briefs_and_fails_bad_ones() {
        let good = format!(
            "{NO_DECISION_SENTENCE}\n{HEREDOC_SENTENCE}\n{TIMEOUT_SENTENCE}\nYou have no Agent tool."
        );
        assert_eq!(lint(Role::Implementer, &good).len(), 0);
        assert_eq!(lint(Role::Owner, &good).len(), 0);
        assert_eq!(lint(Role::Reviewer, "nothing").len(), 2);
        assert_eq!(lint(Role::Session, "nothing").len(), 2);
        let spawning = format!("{good}\nThen spawn an agent to check it, using the Agent tool.");
        assert_eq!(lint(Role::Checker, &spawning).len(), 2);
        assert!(
            lint(Role::Owner, &spawning).is_empty(),
            "owners may start agents"
        );
        for name in [
            "session",
            "owner",
            "implementer",
            "reviewer",
            "fixer",
            "checker",
            "skill",
        ] {
            assert!(Role::parse(name).is_some());
        }
        assert!(Role::parse("bogus").is_none());
    }
}
