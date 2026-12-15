//! Which larch a protocol-2 session ran (#9153): the `skill` line of the
//! costs comment, the state block's `Written by larch` line, `loop-start`'s
//! `skill` line, and the semantic-version order they compare by.

use std::cmp::Ordering;

/// A field larch can't read: a version, a projection or a source commit.
pub const UNKNOWN: &str = "-";

/// A release version's three numbers, when `text` is exactly
/// `<major>.<minor>.<patch>`, each ASCII digits.
#[must_use]
pub fn parse(text: &str) -> Option<[u64; 3]> {
    let mut numbers = [0; 3];
    let mut parts = text.split('.');
    for number in &mut numbers {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

/// `text` when it is a release version, else [`UNKNOWN`].
#[must_use]
pub fn or_unknown(text: &str) -> String {
    if parse(text).is_some() {
        text.to_owned()
    } else {
        UNKNOWN.to_owned()
    }
}

/// `text` when it is a 40-hex commit, lowercase, else [`UNKNOWN`].
#[must_use]
pub fn commit_or_unknown(text: Option<&str>) -> String {
    text.filter(|sha| {
        sha.len() == 40
            && sha
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
    .map_or_else(|| UNKNOWN.to_owned(), str::to_owned)
}

/// Whether the `recorded` version is higher than the `running` one, by
/// major, then minor, then patch, each as a number. A version that is not
/// three numbers is never older or newer.
#[must_use]
pub fn is_older(running: &str, recorded: &str) -> bool {
    matches!((parse(running), parse(recorded)), (Some(running), Some(recorded)) if recorded > running)
}

/// The costs comment's line: `skill <version> <projection> <source>`.
#[must_use]
pub fn skill_line(version: &str, projection: &str, source: &str) -> String {
    format!("skill {version} {projection} {source}")
}

/// A [`skill_line`] read back: version, projection and source, each a field
/// of its own form or `-`.
#[must_use]
pub fn parse_skill_line(line: &str) -> Option<[String; 3]> {
    let mut words = line.strip_prefix("skill ")?.split(' ');
    let version = words.next()?;
    let projection = words.next()?;
    let source = words.next()?;
    if words.next().is_some() {
        return None;
    }
    let version_ok = version == UNKNOWN || parse(version).is_some();
    let commit_ok = |sha: &str| sha == UNKNOWN || commit_or_unknown(Some(sha)) != UNKNOWN;
    (version_ok && commit_ok(projection) && commit_ok(source))
        .then(|| [version.to_owned(), projection.to_owned(), source.to_owned()])
}

/// The state block's line naming its last writer's version.
#[must_use]
pub fn written_line(version: &str) -> String {
    format!("Written by larch {version}.")
}

/// The version a `state` block's [`written_line`] records, if it has one.
#[must_use]
pub fn read_written(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Written by larch ")?
            .strip_suffix('.')
            .map(str::to_owned)
    })
}

/// Order two versions as `check-stale-plugin.sh` does: up to three
/// `.`-separated parts, each read as the number its leading digits make
/// (none is 0), a missing part 0.
#[must_use]
pub fn compare_loose(left: &str, right: &str) -> Ordering {
    let numbers = |text: &str| {
        let mut parts = text.split('.');
        std::array::from_fn::<u64, 3, _>(|_| {
            parts.next().map_or(0, |part| {
                let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap_or(0)
            })
        })
    };
    numbers(left).cmp(&numbers(right))
}

/// What larch's stale-plugin rule found, as `check-stale-plugin.sh` prints
/// it in `STALE_PLUGIN_CHECK`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stale {
    Skip,
    NotADevClone,
    VersionsMatch,
    /// The working tree's version, then the installed one.
    WorkingTreeAhead(String, String),
    InstalledAhead,
}

/// The rule for two versions read: the working tree's and the installed
/// plugin's. An empty version skips.
#[must_use]
pub fn stale(working_tree: &str, installed: &str) -> Stale {
    if working_tree.is_empty() || installed.is_empty() {
        return Stale::Skip;
    }
    match compare_loose(working_tree, installed) {
        Ordering::Greater => Stale::WorkingTreeAhead(working_tree.to_owned(), installed.to_owned()),
        Ordering::Less => Stale::InstalledAhead,
        Ordering::Equal => Stale::VersionsMatch,
    }
}

/// `loop-start`'s `skill` line for the `running` version: `older than the
/// run's` when the state block's `recorded` version is higher, else
/// `stale` when the rule found the working tree ahead, else plain.
#[must_use]
pub fn loop_line(running: &str, recorded: Option<&str>, stale: &Stale) -> String {
    match (recorded, stale) {
        (Some(recorded), _) if is_older(running, recorded) => {
            format!("skill {running} older than the run's {recorded}")
        }
        (_, Stale::WorkingTreeAhead(tree, installed)) => {
            format!("skill {running} stale working tree {tree} ahead of installed {installed}")
        }
        _ => format!("skill {running}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn a_version_is_three_numbers() {
        assert_eq!(parse("58.10.0"), Some([58, 10, 0]));
        for bad in [
            "",
            "58",
            "58.1",
            "58.1.0.1",
            "58.1.x",
            "v58.1.0",
            "58..0",
            "58.1.0-rc",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
            assert_eq!(or_unknown(bad), "-", "{bad}");
        }
        assert_eq!(or_unknown("58.1.0"), "58.1.0");
    }

    #[test]
    fn older_is_by_numbers_not_text() {
        assert!(is_older("58.1.0", "58.2.0"));
        assert!(is_older("58.9.0", "58.10.0"));
        assert!(!is_older("58.1.0", "58.1.0"));
        assert!(!is_older("58.1.0", "57.9.9"));
        assert!(!is_older("58.1.0", "x"));
        assert!(!is_older("-", "58.2.0"));
    }

    #[test]
    fn the_loop_line_prefers_older_to_stale() {
        let ahead = Stale::WorkingTreeAhead("58.2.0".to_owned(), "58.1.0".to_owned());
        assert_eq!(
            loop_line("58.1.0", Some("58.2.0"), &Stale::Skip),
            "skill 58.1.0 older than the run's 58.2.0"
        );
        for recorded in [Some("58.1.0"), Some("57.9.9"), Some("bad"), None] {
            assert_eq!(
                loop_line("58.1.0", recorded, &Stale::InstalledAhead),
                "skill 58.1.0"
            );
        }
        assert_eq!(
            loop_line("58.9.0", Some("58.10.0"), &Stale::Skip),
            "skill 58.9.0 older than the run's 58.10.0"
        );
        assert_eq!(
            loop_line("58.1.0", None, &ahead),
            "skill 58.1.0 stale working tree 58.2.0 ahead of installed 58.1.0"
        );
        assert_eq!(
            loop_line("58.1.0", Some("58.3.0"), &ahead),
            "skill 58.1.0 older than the run's 58.3.0"
        );
        assert_eq!(loop_line("-", Some("58.3.0"), &Stale::Skip), "skill -");
    }

    #[test]
    fn the_stale_rule_has_the_scripts_cases() {
        assert_eq!(
            stale("58.2.0", "58.1.0"),
            Stale::WorkingTreeAhead("58.2.0".to_owned(), "58.1.0".to_owned())
        );
        assert_eq!(
            stale("59.0.0", "58.9.9"),
            Stale::WorkingTreeAhead("59.0.0".to_owned(), "58.9.9".to_owned())
        );
        assert_eq!(stale("58.1.0", "58.1.0"), Stale::VersionsMatch);
        assert_eq!(stale("58.1", "58.1.0"), Stale::VersionsMatch);
        assert_eq!(stale("58.0.0", "58.1.0"), Stale::InstalledAhead);
        assert_eq!(stale("", "58.1.0"), Stale::Skip);
        assert_eq!(compare_loose("58.10.0", "58.9.0"), Ordering::Greater);
    }

    #[test]
    fn the_skill_line_reads_back() {
        let line = skill_line("58.1.0", SHA, SHA);
        assert_eq!(
            parse_skill_line(&line),
            Some(["58.1.0".to_owned(), SHA.to_owned(), SHA.to_owned()])
        );
        assert_eq!(
            parse_skill_line("skill - - -"),
            Some(["-".to_owned(), "-".to_owned(), "-".to_owned()])
        );
        for bad in [
            "skill 58.1.0",
            "skill 58.1.0 - - x",
            "skill x - -",
            "skill 58.1.0 ABC -",
            "skills 1 2",
        ] {
            assert_eq!(parse_skill_line(bad), None, "{bad}");
        }
        assert_eq!(commit_or_unknown(Some(&SHA.to_uppercase())), "-");
        assert_eq!(commit_or_unknown(None), "-");
    }

    #[test]
    fn the_written_line_reads_back() {
        let content = format!(
            "Protocol: 2\n\n{}\n\n```state.tsv\n```\n",
            written_line("58.1.0")
        );
        assert_eq!(read_written(&content).as_deref(), Some("58.1.0"));
        assert_eq!(read_written("Protocol: 2\n"), None);
    }
}
