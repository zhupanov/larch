//! Bind a run to its forge, and the clock its waits use.
//!
//! The epic's reference picks the forge: `group&iid` is a GitLab group epic,
//! anything else a GitHub issue. Every forge operation goes through
//! [`RunForge`]; tests inject an in-memory forge and a clock that never sleeps.

use crate::{
    github_service::with_github_service_policy,
    gitlab_service::{current_gitlab_origin, with_gitlab_client},
};
use larch_adapters::{github::GitHubRunForge, gitlab::GitLabRunForge};
use larch_core::{
    forge::{EpicRef, Forge},
    gitlab::GitLabLifecycleConfig,
    implement_epic::forge::RunForge,
};
use std::{
    env,
    sync::atomic::{AtomicI64, Ordering},
};

/// The clock a run's waits use.
#[derive(Debug, Default)]
pub struct Pace {
    fake: Option<AtomicI64>,
}

impl Pace {
    /// The wall clock, with real sleeps.
    #[must_use]
    pub const fn real() -> Self {
        Self { fake: None }
    }

    /// A clock that starts at `start` and advances only by its sleeps.
    #[cfg(test)]
    #[must_use]
    pub const fn fake(start: i64) -> Self {
        Self {
            fake: Some(AtomicI64::new(start)),
        }
    }

    /// Unix seconds now.
    #[must_use]
    pub fn now(&self) -> i64 {
        self.fake.as_ref().map_or_else(
            || jiff::Timestamp::now().as_second(),
            |clock| clock.load(Ordering::SeqCst),
        )
    }

    /// Sleep `seconds`, or advance the fake clock.
    pub async fn sleep(&self, seconds: u64) {
        match &self.fake {
            Some(clock) => {
                clock.fetch_add(i64::try_from(seconds).unwrap_or(i64::MAX), Ordering::SeqCst);
            }
            None => tokio::time::sleep(std::time::Duration::from_secs(seconds)).await,
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_FORGE: std::cell::RefCell<Option<std::sync::Arc<dyn RunForge>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run every forge call of this thread against `forge` with a fake clock.
#[cfg(test)]
pub fn set_test_forge(forge: Option<std::sync::Arc<dyn RunForge>>) {
    TEST_FORGE.with(|slot| *slot.borrow_mut() = forge);
}

/// Whether a reference names a GitLab epic or change.
#[must_use]
pub fn is_gitlab(reference: &str) -> bool {
    reference.contains('&') || reference.contains('!')
}

/// Run one operation against the epic's forge.
///
/// # Errors
/// Returns the setup failure or the operation's own error.
pub fn with_forge<T>(
    epic: &str,
    operation: impl AsyncFnOnce(&dyn RunForge, &Pace) -> Result<T, String>,
) -> Result<T, String> {
    #[cfg(test)]
    if let Some(forge) = TEST_FORGE.with(|slot| slot.borrow().clone()) {
        let runtime =
            larch_adapters::runtime::LarchRuntime::new().map_err(|error| error.to_string())?;
        let pace = Pace::fake(1_000_000);
        return runtime.block_on(async { operation(forge.as_ref(), &pace).await });
    }
    if is_gitlab(epic) {
        let origin = current_gitlab_origin()
            .ok_or_else(|| "a GitLab epic needs a GitLab origin".to_owned())?;
        let config = GitLabLifecycleConfig::from_lookup(|name| env::var(name).ok())
            .map_err(|error| error.to_string())?;
        with_gitlab_client(&origin, async |client, cancellation| {
            let forge = GitLabRunForge::new(client, config, cancellation);
            operation(&forge, &Pace::real()).await
        })
        .map_err(crate::github_service::ServiceFailure::into_detail)
    } else {
        with_github_service_policy(
            larch_core::GitHubTransportPolicy::epic(),
            async |service, cancellation| {
                let forge = GitHubRunForge::new(service, cancellation);
                operation(&forge, &Pace::real()).await
            },
        )
        .map_err(crate::github_service::ServiceFailure::into_detail)
    }
}

/// The issue number of a bare epic argument, `<n>` or `#<n>`.
fn bare_epic_number(text: &str) -> Option<&str> {
    let number = text.strip_prefix('#').unwrap_or(text);
    (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())).then_some(number)
}

/// Normalize an epic argument: `owner/repo#n`, `<n>` or `#<n>` in the current
/// GitHub repository, `group&iid`, or a URL of either.
///
/// # Errors
/// Refuses anything else.
pub fn normalize_epic(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.starts_with("https://") || text.starts_with("http://") {
        let forge = if text.contains("/-/") {
            let origin = current_gitlab_origin().ok_or("a GitLab URL needs a GitLab origin")?;
            Forge::GitLab(origin.host)
        } else {
            Forge::GitHub
        };
        return EpicRef::parse_web_url(text, &forge)
            .map(|epic| epic.to_string())
            .map_err(|error| error.to_string());
    }
    if let Some(number) = bare_epic_number(text) {
        let repo = crate::github_repository_resolution::ambient_repo()
            .ok_or("cannot resolve the origin repository for a bare epic number")?;
        return Ok(format!("{repo}#{number}"));
    }
    let gitlab = larch_core::gitlab::GitLabReference::parse(text).is_ok() && text.contains('&');
    let github = larch_core::implement_epic::table::is_issue_ref(text);
    if gitlab || github {
        Ok(text.to_owned())
    } else {
        Err(format!("`{text}` is not an epic reference"))
    }
}

#[cfg(test)]
mod tests {
    use super::bare_epic_number;

    #[test]
    fn a_bare_epic_number_may_lead_with_one_hash() {
        assert_eq!(bare_epic_number("42"), Some("42"));
        assert_eq!(bare_epic_number("#42"), Some("42"));
        assert_eq!(bare_epic_number("#"), None);
        assert_eq!(bare_epic_number(""), None);
        assert_eq!(bare_epic_number("##42"), None);
        assert_eq!(bare_epic_number("#4x"), None);
        assert_eq!(bare_epic_number("o/r#42"), None);
    }
}
