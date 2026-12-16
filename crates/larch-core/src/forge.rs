//! Forge selection from the `origin` remote, forge-neutral epic references,
//! and the guard for commands not yet ported to GitLab.
//!
//! larch reads the forge from the `origin` remote of the repository it runs
//! in. There is no per-command forge flag. Parsing of hosts, project paths,
//! and GitLab references is owned by [`crate::gitlab`]; this module only
//! decides which forge a URL or reference belongs to.

use crate::{
    GitHubRepositoryRef,
    gitlab::{
        GitLabHost, GitLabNamespacePath, GitLabProjectPath, GitLabReference, GitLabReferenceError,
        GitLabRemote, parse_iid,
    },
    issue::EPIC_PREFIX,
};
use std::{error::Error, fmt, future::Future};

/// The only GitHub host larch talks to.
pub const GITHUB_HOST: &str = "github.com";

const GITHUB_WEB_ORIGIN: &str = "https://github.com/";

/// The page sizes a forge list read falls back through when one page's
/// answer passes the response cap. Each divides the one before, so the rows
/// already read always fill whole pages of the next size.
pub const LIST_PAGE_SIZES: [usize; 5] = [100, 50, 25, 5, 1];

/// The page size after `size` in [`LIST_PAGE_SIZES`], or `None` at the
/// smallest.
#[must_use]
pub fn smaller_page_size(size: usize) -> Option<usize> {
    LIST_PAGE_SIZES
        .iter()
        .copied()
        .find(|&smaller| smaller < size)
}

/// The forge that hosts the repository larch runs in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Forge {
    GitHub,
    /// A GitLab instance, named by its API host.
    GitLab(GitLabHost),
}

/// Why the forge of the `origin` remote could not be selected.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForgeError {
    /// The repository has no `origin` remote, or larch is not in a repository.
    MissingOrigin,
    /// `origin` is not an ssh or https URL of a project.
    InvalidOrigin,
    /// `LARCH_GITLAB_HOST` is set but is not a `host` or `host:port`.
    InvalidGitLabHost,
    /// `origin` is on a host that is neither github.com nor a known GitLab host.
    UnknownHost(GitLabHost),
}

impl fmt::Display for ForgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingOrigin => formatter.write_str(
                "no `origin` remote: larch selects GitHub or GitLab from the `origin` remote of the repository it runs in",
            ),
            Self::InvalidOrigin => formatter
                .write_str("the `origin` remote is not an ssh or https URL of a forge project"),
            Self::InvalidGitLabHost => {
                formatter.write_str("LARCH_GITLAB_HOST is not a valid `host` or `host:port`")
            }
            Self::UnknownHost(host) => write!(
                formatter,
                "`origin` is on {host}, which is neither {GITHUB_HOST} nor a known GitLab host; \
                 set LARCH_GITLAB_HOST={host} or run `glab auth login --hostname {host}`"
            ),
        }
    }
}

impl Error for ForgeError {}

/// Select the forge from the `origin` remote URL.
///
/// `github.com` means GitHub, over any transport larch's GitHub remote parsing
/// accepts. A host that matches `explicit_gitlab_host`
/// (`LARCH_GITLAB_HOST`), or one `glab_has_login` confirms, means GitLab. The
/// glab lookup runs only for a host that is neither of the first two.
///
/// # Errors
/// Fails closed on a missing or malformed `origin`, a malformed explicit host,
/// and any other host.
pub async fn resolve_forge<F, Fut>(
    origin_url: Option<&str>,
    explicit_gitlab_host: Option<&str>,
    glab_has_login: F,
) -> Result<Forge, ForgeError>
where
    F: FnOnce(GitLabHost) -> Fut,
    Fut: Future<Output = bool>,
{
    let origin_url = origin_url
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or(ForgeError::MissingOrigin)?;
    if is_plain_github_url(origin_url) {
        return Ok(Forge::GitHub);
    }
    let origin = GitLabRemote::parse(origin_url).map_err(|_| ForgeError::InvalidOrigin)?;
    let host = origin.host();
    if host.name() == GITHUB_HOST {
        return Ok(Forge::GitHub);
    }
    if let Some(explicit) = explicit_gitlab_host
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let explicit = GitLabHost::parse(explicit).map_err(|_| ForgeError::InvalidGitLabHost)?;
        // An ssh `origin` carries no API port, so the names decide the match
        // and the explicit setting supplies the port.
        if explicit.name() == host.name() {
            return Ok(Forge::GitLab(explicit));
        }
    }
    if glab_has_login(host.clone()).await {
        return Ok(Forge::GitLab(host.clone()));
    }
    Err(ForgeError::UnknownHost(host.clone()))
}

/// A command that is not yet ported to GitLab was run on a GitLab `origin`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnsupportedForgeError {
    host: GitLabHost,
}

impl fmt::Display for UnsupportedForgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "unsupported forge: `origin` is on the GitLab host {}, and this larch command \
             supports only a {GITHUB_HOST} `origin` so far",
            self.host
        )
    }
}

impl Error for UnsupportedForgeError {}

/// Why a command that still works only on GitHub refused to run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForgeGuardError {
    /// `origin` is on GitLab.
    Unsupported(UnsupportedForgeError),
    /// `LARCH_GITLAB_HOST` is malformed, so a GitLab `origin` cannot be ruled out.
    Setting(ForgeError),
}

impl fmt::Display for ForgeGuardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(error) => error.fmt(formatter),
            Self::Setting(error) => error.fmt(formatter),
        }
    }
}

impl Error for ForgeGuardError {}

/// Decide whether a command that still works only on GitHub may run.
///
/// A GitLab `origin` is refused, and so is a malformed `LARCH_GITLAB_HOST` next
/// to an ssh or https `origin` on a host other than github.com. A missing, malformed, or unknown `origin`
/// keeps the GitHub path, which resolves only github.com repositories; its
/// typed error is for commands ported to GitLab.
///
/// # Errors
/// Returns [`ForgeGuardError`] for a refused resolution.
pub fn guard_github_only(resolution: Result<Forge, ForgeError>) -> Result<(), ForgeGuardError> {
    match resolution {
        Ok(Forge::GitHub)
        | Err(ForgeError::MissingOrigin | ForgeError::InvalidOrigin | ForgeError::UnknownHost(_)) => {
            Ok(())
        }
        Ok(Forge::GitLab(host)) => {
            Err(ForgeGuardError::Unsupported(UnsupportedForgeError { host }))
        }
        Err(error @ ForgeError::InvalidGitLabHost) => Err(ForgeGuardError::Setting(error)),
    }
}

/// Return the title prefix that marks an epic: `[EPIC] ` on GitHub, none on GitLab.
#[must_use]
pub const fn epic_identity_prefix(forge: &Forge) -> &'static str {
    match forge {
        Forge::GitHub => EPIC_PREFIX,
        Forge::GitLab(_) => "",
    }
}

/// Why an epic or epic-child reference was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ForgeReferenceError {
    /// The text is not this forge's reference or web URL form.
    Unrecognized,
    /// The repository, group, or project path is invalid.
    InvalidPath,
    /// The issue number or iid is not a positive integer.
    InvalidNumber,
    /// The web URL names a different host than the selected forge.
    ForeignHost,
}

impl fmt::Display for ForgeReferenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unrecognized => "text is not a reference or web URL on the selected forge",
            Self::InvalidPath => "repository, group, or project path is invalid",
            Self::InvalidNumber => "issue number or iid must be a positive integer",
            Self::ForeignHost => "web URL names a different host than the selected forge",
        })
    }
}

impl Error for ForgeReferenceError {}

impl From<GitLabReferenceError> for ForgeReferenceError {
    fn from(error: GitLabReferenceError) -> Self {
        match error {
            GitLabReferenceError::InvalidPath => Self::InvalidPath,
            GitLabReferenceError::InvalidIid => Self::InvalidNumber,
            GitLabReferenceError::ForeignHost => Self::ForeignHost,
            GitLabReferenceError::InvalidGlobalId | GitLabReferenceError::Unrecognized => {
                Self::Unrecognized
            }
        }
    }
}

/// An epic on either forge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EpicRef {
    /// A repository issue titled `[EPIC] <title>`, written `owner/repo#N`.
    GitHub {
        repository: GitHubRepositoryRef,
        number: u64,
    },
    /// A group-level work item, written `group/sub&iid`. Epic iids are per group.
    GitLab {
        group: GitLabNamespacePath,
        iid: u64,
    },
}

impl EpicRef {
    /// Parse `owner/repo#N` on GitHub or `group/sub&iid` on GitLab.
    ///
    /// # Errors
    /// Rejects the other forge's form, invalid paths, and non-positive numbers.
    pub fn parse(text: &str, forge: &Forge) -> Result<Self, ForgeReferenceError> {
        match forge {
            Forge::GitHub => {
                let (repository, number) = parse_github_reference(text)?;
                Ok(Self::GitHub { repository, number })
            }
            Forge::GitLab(_) => match GitLabReference::parse(text)? {
                GitLabReference::Epic { group, iid } => Ok(Self::GitLab { group, iid }),
                _ => Err(ForgeReferenceError::Unrecognized),
            },
        }
    }

    /// Parse a GitHub issue URL or a GitLab group epic URL
    /// (`/groups/<group>/-/epics/<iid>` or `/groups/<group>/-/work_items/<iid>`).
    ///
    /// # Errors
    /// Rejects other hosts, other resource kinds, and malformed URLs.
    pub fn parse_web_url(url: &str, forge: &Forge) -> Result<Self, ForgeReferenceError> {
        match forge {
            Forge::GitHub => {
                let (repository, number) = parse_github_issue_url(url)?;
                Ok(Self::GitHub { repository, number })
            }
            Forge::GitLab(host) => match GitLabReference::parse_web_url(url, host)? {
                GitLabReference::Epic { group, iid }
                | GitLabReference::GroupWorkItem { group, iid } => Ok(Self::GitLab { group, iid }),
                _ => Err(ForgeReferenceError::Unrecognized),
            },
        }
    }
}

impl fmt::Display for EpicRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub { repository, number } => write!(
                formatter,
                "{}/{}#{number}",
                repository.owner(),
                repository.name()
            ),
            Self::GitLab { group, iid } => write!(formatter, "{group}&{iid}"),
        }
    }
}

/// A child of an epic. It carries its full project reference because GitLab
/// issue iids are per project while epic iids are per group.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EpicChildRef {
    /// A repository issue, written `owner/repo#N`.
    GitHub {
        repository: GitHubRepositoryRef,
        number: u64,
    },
    /// A project issue, written `group/sub/project#iid`.
    GitLab {
        project: GitLabProjectPath,
        iid: u64,
    },
}

impl EpicChildRef {
    /// Parse `owner/repo#N` on GitHub or `group/sub/project#iid` on GitLab.
    ///
    /// # Errors
    /// Rejects other reference kinds, invalid paths, and non-positive numbers.
    pub fn parse(text: &str, forge: &Forge) -> Result<Self, ForgeReferenceError> {
        match forge {
            Forge::GitHub => {
                let (repository, number) = parse_github_reference(text)?;
                Ok(Self::GitHub { repository, number })
            }
            Forge::GitLab(_) => match GitLabReference::parse(text)? {
                GitLabReference::Issue { project, iid } => Ok(Self::GitLab { project, iid }),
                _ => Err(ForgeReferenceError::Unrecognized),
            },
        }
    }

    /// Parse a GitHub issue URL or a GitLab `<project>/-/issues/<iid>` URL.
    ///
    /// # Errors
    /// Rejects other hosts, other resource kinds, and malformed URLs.
    pub fn parse_web_url(url: &str, forge: &Forge) -> Result<Self, ForgeReferenceError> {
        match forge {
            Forge::GitHub => {
                let (repository, number) = parse_github_issue_url(url)?;
                Ok(Self::GitHub { repository, number })
            }
            Forge::GitLab(host) => match GitLabReference::parse_web_url(url, host)? {
                GitLabReference::Issue { project, iid } => Ok(Self::GitLab { project, iid }),
                _ => Err(ForgeReferenceError::Unrecognized),
            },
        }
    }
}

impl fmt::Display for EpicChildRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub { repository, number } => write!(
                formatter,
                "{}/{}#{number}",
                repository.owner(),
                repository.name()
            ),
            Self::GitLab { project, iid } => write!(formatter, "{project}#{iid}"),
        }
    }
}

/// Recognize a github.com `origin` over `http` or `git`, which the GitLab
/// remote parser refuses but larch's GitHub remote parsing accepts.
fn is_plain_github_url(url: &str) -> bool {
    url.strip_prefix("http://")
        .or_else(|| url.strip_prefix("git://"))
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(authority, _)| {
            authority
                .rsplit_once('@')
                .map_or(authority, |(_user, host)| host)
                .eq_ignore_ascii_case(GITHUB_HOST)
        })
}

fn parse_github_reference(text: &str) -> Result<(GitHubRepositoryRef, u64), ForgeReferenceError> {
    let (slug, number) = text
        .trim()
        .rsplit_once('#')
        .ok_or(ForgeReferenceError::Unrecognized)?;
    Ok((parse_github_slug(slug)?, parse_number(number)?))
}

fn parse_github_issue_url(url: &str) -> Result<(GitHubRepositoryRef, u64), ForgeReferenceError> {
    let rest = url
        .trim()
        .strip_prefix(GITHUB_WEB_ORIGIN)
        .ok_or(ForgeReferenceError::ForeignHost)?;
    let path = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut segments = path.trim_end_matches('/').split('/');
    match (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) {
        (Some(owner), Some(name), Some("issues"), Some(number), None) => {
            Ok((github_repository(owner, name)?, parse_number(number)?))
        }
        _ => Err(ForgeReferenceError::Unrecognized),
    }
}

fn parse_github_slug(slug: &str) -> Result<GitHubRepositoryRef, ForgeReferenceError> {
    let (owner, name) = slug
        .split_once('/')
        .ok_or(ForgeReferenceError::InvalidPath)?;
    github_repository(owner, name)
}

fn github_repository(owner: &str, name: &str) -> Result<GitHubRepositoryRef, ForgeReferenceError> {
    GitHubRepositoryRef::new(owner, name).map_err(|_| ForgeReferenceError::InvalidPath)
}

fn parse_number(text: &str) -> Result<u64, ForgeReferenceError> {
    parse_iid(text).map_err(|_| ForgeReferenceError::InvalidNumber)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        future::{self, Future},
        task::{Context, Poll, Waker},
    };

    #[test]
    fn each_smaller_page_size_divides_the_one_before() {
        let mut sizes = vec![LIST_PAGE_SIZES[0]];
        while let Some(next) = smaller_page_size(*sizes.last().expect("a size")) {
            assert_eq!(sizes.last().expect("a size") % next, 0);
            sizes.push(next);
        }
        assert_eq!(sizes, LIST_PAGE_SIZES);
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut context = Context::from_waker(Waker::noop());
        let mut future = Box::pin(future);
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
    }

    fn gitlab() -> Forge {
        Forge::GitLab(GitLabHost::parse("gitlab.example.com").expect("host"))
    }

    /// Resolve with a glab lookup that answers `login` and counts its calls.
    fn resolve(
        origin: Option<&str>,
        explicit: Option<&str>,
        login: bool,
    ) -> (Result<Forge, ForgeError>, Vec<String>) {
        let asked = Cell::new(Vec::new());
        let result = block_on(resolve_forge(origin, explicit, |host: GitLabHost| {
            let mut hosts = asked.take();
            hosts.push(host.authority());
            asked.set(hosts);
            future::ready(login)
        }));
        (result, asked.take())
    }

    #[test]
    fn github_dot_com_means_github_over_ssh_and_https_without_a_glab_lookup() {
        for origin in [
            "git@github.com:owner/repo.git",
            "ssh://git@github.com/owner/repo.git",
            "https://github.com/owner/repo",
            "https://x-access-token@github.com/owner/repo.git",
            "http://github.com/owner/repo.git",
            "git://github.com/owner/repo.git",
        ] {
            assert_eq!(
                resolve(Some(origin), Some("gitlab.example.com"), true),
                (Ok(Forge::GitHub), Vec::new()),
                "{origin}"
            );
        }
    }

    #[test]
    fn the_explicit_gitlab_host_selects_gitlab_and_supplies_its_port() {
        let (result, asked) = resolve(
            Some("git@GitLab.Example.com:group/sub/project.git"),
            Some("gitlab.example.com:8443"),
            false,
        );
        assert_eq!(
            result,
            Ok(Forge::GitLab(
                GitLabHost::parse("gitlab.example.com:8443").expect("host")
            ))
        );
        assert_eq!(asked, Vec::<String>::new());

        let (result, asked) = resolve(
            Some("https://gitlab.example.com/group/project.git"),
            Some("gitlab.example.com"),
            false,
        );
        assert_eq!(result, Ok(gitlab()));
        assert_eq!(asked, Vec::<String>::new());
    }

    #[test]
    fn a_glab_login_selects_gitlab_for_any_other_host() {
        let (result, asked) = resolve(
            Some("ssh://git@gitlab.example.com:2222/group/project.git"),
            Some("other.example.com"),
            true,
        );
        assert_eq!(result, Ok(gitlab()));
        assert_eq!(asked, ["gitlab.example.com"]);
    }

    #[test]
    fn an_unknown_host_fails_closed_naming_both_remedies() {
        let (result, asked) = resolve(Some("git@code.example.com:group/project.git"), None, false);
        let error = result.expect_err("unknown host");
        assert_eq!(
            error,
            ForgeError::UnknownHost(GitLabHost::parse("code.example.com").expect("host"))
        );
        assert_eq!(asked, ["code.example.com"]);
        let message = error.to_string();
        assert!(
            message.contains("LARCH_GITLAB_HOST=code.example.com"),
            "{message}"
        );
        assert!(
            message.contains("glab auth login --hostname code.example.com"),
            "{message}"
        );
    }

    #[test]
    fn a_missing_or_malformed_origin_or_setting_fails_closed() {
        for origin in [None, Some(""), Some("  ")] {
            assert_eq!(
                resolve(origin, Some("gitlab.example.com"), true),
                (Err(ForgeError::MissingOrigin), Vec::new())
            );
        }
        for origin in [
            "/srv/git/project.git",
            "file:///srv/git/project.git",
            "http://gitlab.example.com/group/project.git",
            "git@gitlab.example.com:project.git",
        ] {
            assert_eq!(
                resolve(Some(origin), None, true),
                (Err(ForgeError::InvalidOrigin), Vec::new()),
                "{origin}"
            );
        }
        assert_eq!(
            resolve(
                Some("git@gitlab.example.com:group/project.git"),
                Some("https://gitlab.example.com"),
                true
            ),
            (Err(ForgeError::InvalidGitLabHost), Vec::new())
        );
        for error in [
            ForgeError::MissingOrigin,
            ForgeError::InvalidOrigin,
            ForgeError::InvalidGitLabHost,
        ] {
            assert_ne!(error.to_string(), "");
        }
    }

    #[test]
    fn the_guard_refuses_gitlab_and_a_malformed_setting_only() {
        let unknown = GitLabHost::parse("code.example.com").expect("host");
        for admitted in [
            Ok(Forge::GitHub),
            Err(ForgeError::MissingOrigin),
            Err(ForgeError::InvalidOrigin),
            Err(ForgeError::UnknownHost(unknown)),
        ] {
            assert_eq!(guard_github_only(admitted.clone()), Ok(()), "{admitted:?}");
        }
        let error = guard_github_only(Ok(gitlab())).expect_err("GitLab is not ported");
        assert!(matches!(error, ForgeGuardError::Unsupported(_)));
        assert!(error.to_string().starts_with("unsupported forge: "));
        assert!(error.to_string().contains("gitlab.example.com"));
        let error = guard_github_only(Err(ForgeError::InvalidGitLabHost))
            .expect_err("a malformed setting cannot rule GitLab out");
        assert_eq!(
            error,
            ForgeGuardError::Setting(ForgeError::InvalidGitLabHost)
        );
        assert!(error.to_string().contains("LARCH_GITLAB_HOST"));
    }

    #[test]
    fn only_github_titles_carry_the_epic_prefix() {
        assert_eq!(epic_identity_prefix(&Forge::GitHub), EPIC_PREFIX);
        assert_eq!(epic_identity_prefix(&Forge::GitHub), "[EPIC] ");
        assert_eq!(epic_identity_prefix(&gitlab()), "");
    }

    #[test]
    fn epic_references_parse_and_print_on_both_forges() {
        let github = EpicRef::parse(" owner/repo#42 ", &Forge::GitHub).expect("github epic");
        assert_eq!(
            github,
            EpicRef::GitHub {
                repository: GitHubRepositoryRef::new("owner", "repo").expect("repository"),
                number: 42
            }
        );
        assert_eq!(github.to_string(), "owner/repo#42");

        let gitlab_epic = EpicRef::parse("group/sub/team&5", &gitlab()).expect("gitlab epic");
        assert_eq!(
            gitlab_epic,
            EpicRef::GitLab {
                group: GitLabNamespacePath::parse("group/sub/team").expect("group"),
                iid: 5
            }
        );
        assert_eq!(gitlab_epic.to_string(), "group/sub/team&5");
        assert_eq!(
            EpicRef::parse("group&7", &gitlab())
                .expect("top-level group")
                .to_string(),
            "group&7"
        );

        for (text, forge, error) in [
            (
                "group/sub&5",
                Forge::GitHub,
                ForgeReferenceError::Unrecognized,
            ),
            (
                "owner/repo",
                Forge::GitHub,
                ForgeReferenceError::Unrecognized,
            ),
            ("owner#4", Forge::GitHub, ForgeReferenceError::InvalidPath),
            (
                "owner/sub/repo#4",
                Forge::GitHub,
                ForgeReferenceError::InvalidPath,
            ),
            (
                "owner/repo#0",
                Forge::GitHub,
                ForgeReferenceError::InvalidNumber,
            ),
            (
                "owner/repo#x",
                Forge::GitHub,
                ForgeReferenceError::InvalidNumber,
            ),
            (
                "group/project#5",
                gitlab(),
                ForgeReferenceError::Unrecognized,
            ),
            (
                "group/project!5",
                gitlab(),
                ForgeReferenceError::Unrecognized,
            ),
            ("group//sub&5", gitlab(), ForgeReferenceError::InvalidPath),
            ("group&0", gitlab(), ForgeReferenceError::InvalidNumber),
            ("group", gitlab(), ForgeReferenceError::Unrecognized),
        ] {
            assert_eq!(EpicRef::parse(text, &forge), Err(error), "{text}");
        }
    }

    #[test]
    fn epic_child_references_carry_their_full_project() {
        let github = EpicChildRef::parse("owner/repo#9", &Forge::GitHub).expect("github child");
        assert_eq!(github.to_string(), "owner/repo#9");

        let child = EpicChildRef::parse("group/sub/project#34", &gitlab()).expect("gitlab child");
        assert_eq!(
            child,
            EpicChildRef::GitLab {
                project: GitLabProjectPath::parse("group/sub/project").expect("project"),
                iid: 34
            }
        );
        assert_eq!(child.to_string(), "group/sub/project#34");

        for (text, forge, error) in [
            ("group/sub&5", gitlab(), ForgeReferenceError::Unrecognized),
            (
                "group/project!5",
                gitlab(),
                ForgeReferenceError::Unrecognized,
            ),
            ("project#5", gitlab(), ForgeReferenceError::InvalidPath),
            (
                "group/project#-1",
                gitlab(),
                ForgeReferenceError::InvalidNumber,
            ),
            (
                "owner/repo&5",
                Forge::GitHub,
                ForgeReferenceError::Unrecognized,
            ),
        ] {
            assert_eq!(EpicChildRef::parse(text, &forge), Err(error), "{text}");
        }
    }

    #[test]
    fn github_web_urls_parse_issues_only() {
        let github = Forge::GitHub;
        for url in [
            "https://github.com/owner/repo/issues/42",
            "https://github.com/owner/repo/issues/42/",
            "https://github.com/owner/repo/issues/42#issuecomment-1",
            "https://github.com/owner/repo/issues/42?x=1",
        ] {
            assert_eq!(
                EpicRef::parse_web_url(url, &github).expect(url).to_string(),
                "owner/repo#42"
            );
            assert_eq!(
                EpicChildRef::parse_web_url(url, &github)
                    .expect(url)
                    .to_string(),
                "owner/repo#42"
            );
        }
        for (url, error) in [
            (
                "https://gitlab.example.com/owner/repo/issues/42",
                ForgeReferenceError::ForeignHost,
            ),
            (
                "http://github.com/owner/repo/issues/42",
                ForgeReferenceError::ForeignHost,
            ),
            (
                "https://github.com/owner/repo/pull/42",
                ForgeReferenceError::Unrecognized,
            ),
            (
                "https://github.com/owner/repo/issues/42/comments",
                ForgeReferenceError::Unrecognized,
            ),
            (
                "https://github.com/owner/repo/issues/0",
                ForgeReferenceError::InvalidNumber,
            ),
            (
                "https://github.com/own%20er/repo/issues/1",
                ForgeReferenceError::InvalidPath,
            ),
        ] {
            assert_eq!(EpicRef::parse_web_url(url, &github), Err(error), "{url}");
        }
    }

    #[test]
    fn gitlab_web_urls_parse_epics_and_project_issues() {
        let gitlab = gitlab();
        assert_eq!(
            EpicRef::parse_web_url(
                "https://gitlab.example.com/groups/group/sub/-/epics/5#note_1",
                &gitlab
            )
            .expect("gitlab epic url")
            .to_string(),
            "group/sub&5"
        );
        assert_eq!(
            EpicRef::parse_web_url(
                "https://gitlab.example.com/groups/group/sub/-/work_items/5",
                &gitlab
            )
            .expect("gitlab group work item url")
            .to_string(),
            "group/sub&5"
        );
        assert_eq!(
            EpicRef::parse_web_url(
                "https://gitlab.example.com/group/project/-/work_items/5",
                &gitlab
            ),
            Err(ForgeReferenceError::Unrecognized)
        );
        assert_eq!(
            EpicChildRef::parse_web_url(
                "https://gitlab.example.com/group/sub/project/-/issues/34",
                &gitlab
            )
            .expect("gitlab issue url")
            .to_string(),
            "group/sub/project#34"
        );
        assert_eq!(
            EpicRef::parse_web_url(
                "https://gitlab.example.com/group/sub/project/-/issues/34",
                &gitlab
            ),
            Err(ForgeReferenceError::Unrecognized)
        );
        assert_eq!(
            EpicChildRef::parse_web_url(
                "https://gitlab.example.com/groups/group/-/epics/5",
                &gitlab
            ),
            Err(ForgeReferenceError::Unrecognized)
        );
        assert_eq!(
            EpicRef::parse_web_url("https://gitlab.com/groups/group/-/epics/5", &gitlab),
            Err(ForgeReferenceError::ForeignHost)
        );
        assert_eq!(
            EpicChildRef::parse_web_url(
                "https://gitlab.example.com/group/project/-/issues/0",
                &gitlab
            ),
            Err(ForgeReferenceError::InvalidNumber)
        );
        for error in [
            ForgeReferenceError::Unrecognized,
            ForgeReferenceError::InvalidPath,
            ForgeReferenceError::InvalidNumber,
            ForgeReferenceError::ForeignHost,
        ] {
            assert_ne!(error.to_string(), "");
        }
        assert_eq!(
            ForgeReferenceError::from(GitLabReferenceError::InvalidGlobalId),
            ForgeReferenceError::Unrecognized
        );
    }
}
