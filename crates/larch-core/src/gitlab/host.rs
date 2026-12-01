//! GitLab host selection and `origin` remote parsing.

use super::reference::GitLabProjectPath;
use std::{error::Error, fmt};

const HTTPS_PORT: u16 = 443;
const MAX_HOST_BYTES: usize = 253;

/// One validated GitLab host: a lowercase DNS name and an optional HTTPS port.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct GitLabHost {
    name: String,
    port: Option<u16>,
}

/// Why a GitLab host or `origin` remote could not be used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabHostError {
    /// Neither an explicit host nor a usable `origin` remote was supplied.
    Missing,
    /// The host or remote URL is malformed.
    Invalid,
    /// The remote uses plain `http`, which the transport policy refuses.
    InsecureScheme,
    /// The remote uses a transport larch does not map to an API host.
    UnsupportedRemote,
}

impl fmt::Display for GitLabHostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Missing => {
                "no GitLab host: set LARCH_GITLAB_HOST or add an `origin` remote on the GitLab host"
            }
            Self::Invalid => "the GitLab host or remote URL is malformed",
            Self::InsecureScheme => {
                "the GitLab remote uses http; larch only talks to GitLab over https"
            }
            Self::UnsupportedRemote => "the GitLab remote must use ssh, scp-like ssh, or https",
        })
    }
}

impl Error for GitLabHostError {}

impl GitLabHost {
    /// Parse an explicit `host` or `host:port` setting.
    ///
    /// # Errors
    /// Rejects schemes, paths, user information, and malformed names or ports.
    pub fn parse(text: &str) -> Result<Self, GitLabHostError> {
        let text = text.trim();
        let (name, port) = match text.rsplit_once(':') {
            Some((name, port)) => (name, Some(parse_port(port)?)),
            None => (text, None),
        };
        Self::from_parts(name, port)
    }

    fn from_parts(name: &str, port: Option<u16>) -> Result<Self, GitLabHostError> {
        let name = name.to_ascii_lowercase();
        if !valid_dns_name(&name) {
            return Err(GitLabHostError::Invalid);
        }
        Ok(Self {
            name,
            port: port.filter(|port| *port != HTTPS_PORT),
        })
    }

    /// Return the lowercase DNS name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Return the HTTPS port when it is not the default 443.
    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        self.port
    }

    /// Return the HTTPS port, defaulting to 443.
    #[must_use]
    pub fn https_port(&self) -> u16 {
        self.port.unwrap_or(HTTPS_PORT)
    }

    /// Return `host` or `host:port`, the form `glab --host` and URLs use.
    #[must_use]
    pub fn authority(&self) -> String {
        self.port
            .map_or_else(|| self.name.clone(), |port| format!("{}:{port}", self.name))
    }

    /// Return the single approved origin, `https://host[:port]`.
    #[must_use]
    pub fn https_origin(&self) -> String {
        format!("https://{}", self.authority())
    }
}

impl fmt::Display for GitLabHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.authority())
    }
}

/// A GitLab `origin` remote: its host and its project path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabRemote {
    host: GitLabHost,
    project: GitLabProjectPath,
}

impl GitLabRemote {
    /// Parse an SSH (`git@host:group/project.git`, `ssh://...`) or HTTPS remote URL.
    ///
    /// An SSH port belongs to the SSH daemon, not the API, so it is dropped.
    ///
    /// # Errors
    /// Refuses `http`, unknown transports, and malformed hosts or project paths.
    pub fn parse(url: &str) -> Result<Self, GitLabHostError> {
        let url = url.trim();
        let (host, path) = if let Some(rest) = url.strip_prefix("https://") {
            let (authority, path) = split_authority(rest)?;
            let authority = strip_user(authority);
            (GitLabHost::parse(authority)?, path)
        } else if let Some(rest) = url.strip_prefix("ssh://") {
            let (authority, path) = split_authority(rest)?;
            let authority = strip_user(authority);
            let name = authority
                .rsplit_once(':')
                .map_or(authority, |(name, _ssh_port)| name);
            (GitLabHost::from_parts(name, None)?, path)
        } else if url.starts_with("http://") {
            return Err(GitLabHostError::InsecureScheme);
        } else if url.contains("://") {
            return Err(GitLabHostError::UnsupportedRemote);
        } else {
            let (authority, path) = url.split_once(':').ok_or(GitLabHostError::Invalid)?;
            (GitLabHost::from_parts(strip_user(authority), None)?, path)
        };
        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let project = GitLabProjectPath::parse(path).map_err(|_| GitLabHostError::Invalid)?;
        Ok(Self { host, project })
    }

    #[must_use]
    pub const fn host(&self) -> &GitLabHost {
        &self.host
    }

    #[must_use]
    pub const fn project(&self) -> &GitLabProjectPath {
        &self.project
    }
}

/// Select the GitLab host: the explicit setting first, else the `origin` remote's host.
///
/// `glab` with no host talks to gitlab.com, so larch always names the host.
///
/// # Errors
/// Returns [`GitLabHostError::Missing`] when neither source is supplied, or the
/// parse error of the source that was selected.
pub fn resolve_gitlab_host(
    explicit: Option<&str>,
    origin_url: Option<&str>,
) -> Result<GitLabHost, GitLabHostError> {
    if let Some(explicit) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        return GitLabHost::parse(explicit);
    }
    origin_url
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map_or(Err(GitLabHostError::Missing), |url| {
            GitLabRemote::parse(url).map(|remote| remote.host)
        })
}

fn split_authority(rest: &str) -> Result<(&str, &str), GitLabHostError> {
    rest.split_once('/').ok_or(GitLabHostError::Invalid)
}

fn strip_user(authority: &str) -> &str {
    authority
        .rsplit_once('@')
        .map_or(authority, |(_user, host)| host)
}

fn parse_port(port: &str) -> Result<u16, GitLabHostError> {
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(GitLabHostError::Invalid);
    }
    port.parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or(GitLabHostError::Invalid)
}

fn valid_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_HOST_BYTES
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_hosts_parse_and_normalize() {
        let host = GitLabHost::parse("GitLab.Example.com").expect("host");
        assert_eq!(host.name(), "gitlab.example.com");
        assert_eq!(host.port(), None);
        assert_eq!(host.https_port(), 443);
        assert_eq!(host.https_origin(), "https://gitlab.example.com");

        let host = GitLabHost::parse("gitlab.example.com:8443").expect("port");
        assert_eq!(host.authority(), "gitlab.example.com:8443");
        assert_eq!(host.to_string(), "gitlab.example.com:8443");
        assert_eq!(host.https_port(), 8443);
        assert_eq!(
            GitLabHost::parse("gitlab.example.com:443")
                .expect("default port")
                .port(),
            None
        );

        for invalid in [
            "",
            "https://gitlab.com",
            "gitlab.com/group",
            "user@gitlab.com",
            "gitlab.com:0",
            "gitlab.com:70000",
            "gitlab.com:x",
            "-bad.example",
            "bad..example",
            "[::1]",
        ] {
            assert_eq!(
                GitLabHost::parse(invalid),
                Err(GitLabHostError::Invalid),
                "{invalid}"
            );
        }
    }

    #[test]
    fn origin_remotes_name_host_and_project() {
        let remote = GitLabRemote::parse("git@gitlab.example.com:group/sub/project.git")
            .expect("scp remote");
        assert_eq!(remote.host().authority(), "gitlab.example.com");
        assert_eq!(remote.project().as_str(), "group/sub/project");

        let remote = GitLabRemote::parse("ssh://git@gitlab.example.com:2222/group/project.git")
            .expect("ssh remote");
        assert_eq!(remote.host().authority(), "gitlab.example.com");
        assert_eq!(remote.project().as_str(), "group/project");

        let remote = GitLabRemote::parse("https://oauth2@gitlab.example.com:8443/group/project")
            .expect("https remote");
        assert_eq!(remote.host().authority(), "gitlab.example.com:8443");
        assert_eq!(remote.project().as_str(), "group/project");

        assert_eq!(
            GitLabRemote::parse("http://gitlab.example.com/group/project.git"),
            Err(GitLabHostError::InsecureScheme)
        );
        assert_eq!(
            GitLabRemote::parse("git://gitlab.example.com/group/project.git"),
            Err(GitLabHostError::UnsupportedRemote)
        );
        for invalid in [
            "gitlab.example.com",
            "https://gitlab.example.com",
            "git@gitlab.example.com:project.git",
            "https://gitlab.example.com/group/../x",
        ] {
            assert_eq!(
                GitLabRemote::parse(invalid),
                Err(GitLabHostError::Invalid),
                "{invalid}"
            );
        }
    }

    #[test]
    fn host_resolution_prefers_the_explicit_setting() {
        let origin = Some("git@gitlab.origin.example:group/project.git");
        assert_eq!(
            resolve_gitlab_host(Some("gitlab.explicit.example"), origin)
                .expect("explicit")
                .name(),
            "gitlab.explicit.example"
        );
        assert_eq!(
            resolve_gitlab_host(Some("  "), origin)
                .expect("origin")
                .name(),
            "gitlab.origin.example"
        );
        assert_eq!(
            resolve_gitlab_host(None, None),
            Err(GitLabHostError::Missing)
        );
        assert_eq!(
            resolve_gitlab_host(None, Some("http://gitlab.example/group/project")),
            Err(GitLabHostError::InsecureScheme)
        );
        for error in [
            GitLabHostError::Missing,
            GitLabHostError::Invalid,
            GitLabHostError::InsecureScheme,
            GitLabHostError::UnsupportedRemote,
        ] {
            assert_ne!(error.to_string(), "");
        }
        assert!(
            GitLabHostError::Missing
                .to_string()
                .contains("LARCH_GITLAB_HOST")
        );
    }
}
