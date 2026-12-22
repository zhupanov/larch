//! The issues and epics a GitHub text names, and which of them it closes.
//!
//! The text is a commit message, or an issue's title or body. A closing
//! keyword (`close`, `closes`, `closed`, `fix`, `fixes`, `fixed`, `resolve`,
//! `resolves`, `resolved`, any case, an optional `:`) closes the reference
//! after it, and those that follow it on the line, separated by spaces, commas
//! or `and`.

use crate::{
    forge::{EpicRef, Forge},
    gitlab::{GitLabHost, GitLabReference},
};
use regex::Regex;
use std::sync::LazyLock;

/// The host of every GitHub reference.
pub const GITHUB_HOST: &str = "github.com";

/// A URL, or a reference's path, sigil and number. A comma ends a URL, since
/// one may separate it from the next reference with no space.
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([a-z][a-z0-9+.-]*://[^\s<>"'`()\[\]{}|,]+)|([a-z0-9._/-]*)([#&])([0-9]+)"#)
        .expect("a constant pattern")
});
/// The end of the text before a reference that a keyword closes.
static KEYWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^\w-])(?:close[sd]?|fix(?:es|ed)?|resolve[sd]?)(?::[ \t]*|[ \t]+)$")
        .expect("a constant pattern")
});
/// What may stand between two references one keyword closes.
static SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[ \t,]+(?:and[ \t]+)?$").expect("a constant pattern"));

/// An issue or epic that a text names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mention {
    /// `None` for a GitLab reference written without a URL.
    pub host: Option<String>,
    /// `owner/repo#n`, `group/project#n` or `group&iid`.
    pub reference: String,
    /// Whether a closing keyword closes it: only a GitHub issue can be.
    pub closes: bool,
}

impl Mention {
    #[must_use]
    pub fn is_github(&self) -> bool {
        self.host.as_deref() == Some(GITHUB_HOST)
    }

    /// Whether it names `reference` on `host`. Neither forge tells the case
    /// of a path's letters apart.
    #[must_use]
    pub fn names(&self, host: &str, reference: &str) -> bool {
        self.host.as_deref().is_none_or(|own| own == host)
            && self.reference.eq_ignore_ascii_case(reference)
    }
}

/// What a URL names, as its host and reference. A path of GitLab's form names
/// nothing on github.com.
fn url_named(url: &str) -> Option<(String, String)> {
    if let Ok(issue) = EpicRef::parse_web_url(url, &Forge::GitHub) {
        return Some((GITHUB_HOST.to_owned(), issue.to_string()));
    }
    let host = url.strip_prefix("https://")?.split('/').next()?;
    let host = GitLabHost::parse(host).ok()?;
    if host.name() == GITHUB_HOST {
        return None;
    }
    let reference = match GitLabReference::parse_web_url(url, &host).ok()? {
        GitLabReference::Issue { project, iid } => format!("{project}#{iid}"),
        GitLabReference::WorkItem { namespace, iid } => format!("{namespace}#{iid}"),
        GitLabReference::Epic { group, iid } | GitLabReference::GroupWorkItem { group, iid } => {
            format!("{group}&{iid}")
        }
        GitLabReference::MergeRequest { .. } => return None,
    };
    Some((host.to_string(), reference))
}

/// What a written reference names, in a text of the repository `home`. A path
/// of two names is a GitHub repository; GitLab alone has a deeper one, and
/// `&`. A bare `&iid` names nothing, since no GitHub text is in a group.
fn reference_named(
    home: &str,
    path: &str,
    sigil: &str,
    number: &str,
) -> Option<(Option<String>, String)> {
    if number.starts_with('0') {
        return None;
    }
    let path = if path.is_empty() && sigil == "#" {
        home
    } else {
        path
    };
    let written = format!("{path}{sigil}{number}");
    if sigil == "#" && path.matches('/').count() == 1 {
        let issue = EpicRef::parse(&written, &Forge::GitHub).ok()?;
        return Some((Some(GITHUB_HOST.to_owned()), issue.to_string()));
    }
    match GitLabReference::parse(&written).ok()? {
        GitLabReference::Issue { .. } | GitLabReference::Epic { .. } => Some((None, written)),
        _ => None,
    }
}

/// Everything `text`, of the GitHub repository `home`, names, in its order.
#[must_use]
pub fn mentions(text: &str, home: &str) -> Vec<Mention> {
    let mut found: Vec<Mention> = Vec::new();
    // The end of the reference before, and whether a keyword closed it.
    let mut last = (0, false);
    for captures in NAMED.captures_iter(text) {
        let (start, end, named) = if let Some(url) = captures.get(1) {
            let shown = url
                .as_str()
                .trim_end_matches(['.', ';', ':', '!', '?', '*', '_', '~']);
            let named = url_named(shown).map(|(host, reference)| (Some(host), reference));
            (url.start(), url.start() + shown.len(), named)
        } else {
            let (Some(path), Some(sigil), Some(number)) =
                (captures.get(2), captures.get(3), captures.get(4))
            else {
                continue;
            };
            // Punctuation alone, as between `#3/#4`, is no path.
            let bare = path.as_str().bytes().all(|byte| b"./-".contains(&byte));
            let (start, path) = if bare {
                (sigil.start(), "")
            } else {
                (path.start(), path.as_str())
            };
            let joined = |letter: char| letter.is_alphanumeric() || letter == '_';
            let whole = !text[..start]
                .ends_with(|letter: char| joined(letter) || matches!(letter, '#' | '&'))
                && !text[number.end()..].starts_with(joined);
            let named = whole
                .then(|| reference_named(home, path, sigil.as_str(), number.as_str()))
                .flatten();
            (start, number.end(), named)
        };
        let Some((host, reference)) = named else {
            continue;
        };
        let mut mention = Mention {
            host,
            reference,
            closes: false,
        };
        let line = text[..start].rfind('\n').map_or(0, |newline| newline + 1);
        mention.closes = mention.is_github()
            && (KEYWORD.is_match(&text[line..start])
                || (last.1 && SEPARATOR.is_match(&text[last.0..start])));
        last = (end, mention.closes);
        found.push(mention);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::mentions;

    /// The references `text` closes, and those it names besides.
    fn read(text: &str) -> (Vec<String>, Vec<String>) {
        let (closes, refers): (Vec<_>, Vec<_>) = mentions(text, "acme/larch")
            .into_iter()
            .partition(|mention| mention.closes);
        let shown = |mentions: Vec<super::Mention>| {
            mentions
                .into_iter()
                .map(|mention| match mention.host {
                    Some(host) if host != "github.com" => format!("{host} {}", mention.reference),
                    _ => mention.reference,
                })
                .collect()
        };
        (shown(closes), shown(refers))
    }

    #[test]
    fn a_closing_keyword_closes_the_references_that_follow_it() {
        for (text, closes, refers) in [
            (
                "Fixes #3, #4 and acme/x#5, see #7",
                &["acme/larch#3", "acme/larch#4", "acme/x#5"][..],
                &["acme/larch#7"][..],
            ),
            (
                "closed: https://github.com/acme/x/issues/6, #8.",
                &["acme/x#6", "acme/larch#8"],
                &[],
            ),
            (
                "Fixes https://github.com/acme/x/issues/6,#8",
                &["acme/x#6", "acme/larch#8"],
                &[],
            ),
            (
                "Fixes https://github.com/acme/x/issues/6,https://github.com/acme/x/issues/7",
                &["acme/x#6", "acme/x#7"],
                &[],
            ),
            // GitLab's paths are no issue's on github.com.
            ("Fixes https://github.com/acme/app/-/issues/40", &[], &[]),
            (
                "Fixes https://GitHub.com/acme/app/-/work_items/40, https://github.com/groups/acme/-/work_items/4",
                &[],
                &[],
            ),
            ("RESOLVES:#1 #2", &["acme/larch#1", "acme/larch#2"], &[]),
            ("(fix #1, and #2)", &["acme/larch#1", "acme/larch#2"], &[]),
            ("prefixes #1", &[], &["acme/larch#1"]),
            ("a hot-fix #1", &[], &["acme/larch#1"]),
            ("fixing #1", &[], &["acme/larch#1"]),
            ("Fixes#1", &[], &[]),
            ("Fixes the wait #1", &[], &["acme/larch#1"]),
            ("Fixes #1; #2", &["acme/larch#1"], &["acme/larch#2"]),
            ("Fixes #1\n#2 stays", &["acme/larch#1"], &["acme/larch#2"]),
            // Only a GitHub issue is closed from GitHub.
            ("Fixes acme/sub/x#5", &[], &["acme/sub/x#5"]),
        ] {
            let (closed, named) = read(text);
            assert_eq!(closed, closes, "{text}");
            assert_eq!(named, refers, "{text}");
        }
    }

    #[test]
    fn a_reference_is_read_whole() {
        for (text, named) in [
            ("a title (#12)", &["acme/larch#12"][..]),
            ("#3/#4", &["acme/larch#3", "acme/larch#4"]),
            ("#012 #0 #12px x#3 é#3 &#39; x_#3", &[]),
            ("acme/x#12_a acme/x#", &[]),
            ("see acme&12 and &12", &["acme&12"]),
            ("acme/sub&4", &["acme/sub&4"]),
            (
                "[one](https://github.com/acme/x/issues/12#issuecomment-5).",
                &["acme/x#12"],
            ),
            (
                "https://github.com/acme/x/issues/12/events https://github.com/acme/x/pull/12 http://github.com/acme/x/issues/12 https://github.com/acme/x#12",
                &[],
            ),
            (
                "https://gl.example.com/groups/acme/sub/-/epics/4, https://gl.example.com/groups/acme/-/work_items/5",
                &["gl.example.com acme/sub&4", "gl.example.com acme&5"],
            ),
            (
                "https://gl.example.com/acme/app/-/issues/7",
                &["gl.example.com acme/app#7"],
            ),
            ("https://gl.example.com/git/groups/acme/-/epics/4", &[]),
        ] {
            assert_eq!(read(text).1, named, "{text}");
        }
    }

    #[test]
    fn a_mention_names_one_issue_on_one_host() {
        let named = |text: &str, host: &str, reference: &str| {
            mentions(text, "acme/larch")
                .iter()
                .any(|mention| mention.names(host, reference))
        };
        assert!(named("Acme/App#7", "github.com", "acme/app#7"));
        // The same reference on GitLab is another issue.
        assert!(!named("acme/app#7", "gl.example.com", "acme/app#7"));
        assert!(named("acme/sub/app#7", "gl.example.com", "acme/sub/app#7"));
        assert!(named("acme&7", "gl.example.com", "acme&7"));
        let url = "https://gl.example.com/groups/acme/-/epics/7";
        assert!(named(url, "gl.example.com", "acme&7"));
        assert!(!named(url, "gl.other.com", "acme&7"));
    }
}
