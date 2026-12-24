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
    EPIC_GROUP_URL_FIELD, EPICS_TABLE, EpicGroup, EpicHomes, GitHubRepositoryRef,
    STORAGE_CONFIG_RELPATH,
    forge::{EpicRef, Forge, ForgeReferenceError},
    gitlab::{GitLabHost, GitLabLifecycleConfig},
    implement_epic::{
        forge::RunForge,
        lift::{lift_settings, live::LiftWatch},
    },
    read_epic_homes,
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

    /// Unix milliseconds now; the fake clock's seconds as whole ones.
    #[must_use]
    pub fn now_millis(&self) -> i64 {
        self.fake.as_ref().map_or_else(
            || jiff::Timestamp::now().as_millisecond(),
            |clock| clock.load(Ordering::SeqCst).saturating_mul(1000),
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
    static TEST_GITHUB: std::cell::RefCell<Option<std::sync::Arc<dyn RunForge>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run every forge call of this thread against `forge` with a fake clock.
#[cfg(test)]
pub fn set_test_forge(forge: Option<std::sync::Arc<dyn RunForge>>) {
    TEST_FORGE.with(|slot| *slot.borrow_mut() = forge);
}

/// What [`with_github_forge`] reads on this thread. While a test forge is set
/// and this is not, GitHub can't be read.
#[cfg(test)]
pub fn set_test_github(forge: Option<std::sync::Arc<dyn RunForge>>) {
    TEST_GITHUB.with(|slot| *slot.borrow_mut() = forge);
}

/// Whether a reference names a GitLab epic or change.
#[must_use]
pub fn is_gitlab(reference: &str) -> bool {
    reference.contains('&') || reference.contains('!')
}

/// The host the epic's forge binding talks to: `github.com`, or the GitLab
/// origin's host.
///
/// # Errors
/// Fails for a GitLab epic outside a GitLab checkout.
pub fn epic_host(epic: &str) -> Result<String, String> {
    #[cfg(test)]
    if TEST_FORGE.with(|slot| slot.borrow().is_some()) {
        return Ok("forge.test".to_owned());
    }
    if is_gitlab(epic) {
        current_gitlab_origin()
            .map(|origin| origin.host.to_string())
            .ok_or_else(|| "a GitLab epic needs a GitLab origin".to_owned())
    } else {
        Ok("github.com".to_owned())
    }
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
        return on_test_forge(forge.as_ref(), operation);
    }
    if is_gitlab(epic) {
        let origin = current_gitlab_origin()
            .ok_or_else(|| "a GitLab epic needs a GitLab origin".to_owned())?;
        let config = GitLabLifecycleConfig::from_lookup(|name| env::var(name).ok())
            .map_err(|error| error.to_string())?;
        let watch = lift_watch()?;
        with_gitlab_client(&origin, async |client, cancellation| {
            let forge = GitLabRunForge::new(client, config, cancellation)
                .with_lift_watch(watch)
                .with_trees(super::same::first_same);
            operation(&forge, &Pace::real()).await
        })
        .map_err(crate::github_service::ServiceFailure::into_detail)
    } else {
        on_github(operation)
    }
}

#[cfg(test)]
fn on_test_forge<T>(
    forge: &dyn RunForge,
    operation: impl AsyncFnOnce(&dyn RunForge, &Pace) -> Result<T, String>,
) -> Result<T, String> {
    // One thread, not a worker for each core: a whole run calls hundreds of
    // verbs (#9491).
    let runtime = larch_adapters::runtime::LarchRuntime::current_thread()
        .map_err(|error| error.to_string())?;
    let pace = Pace::fake(1_000_000);
    runtime.block_on(async { operation(forge, &pace).await })
}

fn on_github<T>(
    operation: impl AsyncFnOnce(&dyn RunForge, &Pace) -> Result<T, String>,
) -> Result<T, String> {
    with_github_service_policy(
        larch_core::GitHubTransportPolicy::epic(),
        async |service, cancellation| {
            let forge =
                GitHubRunForge::new(service, cancellation).with_trees(super::same::first_same);
            operation(&forge, &Pace::real()).await
        },
    )
    .map_err(crate::github_service::ServiceFailure::into_detail)
}

/// Run one operation against GitHub, whatever forge the checkout or the epic
/// is on.
///
/// # Errors
/// Returns the setup failure or the operation's own error.
pub fn with_github_forge<T>(
    operation: impl AsyncFnOnce(&dyn RunForge, &Pace) -> Result<T, String>,
) -> Result<T, String> {
    #[cfg(test)]
    if let Some(forge) = TEST_GITHUB.with(|slot| slot.borrow().clone()) {
        return on_test_forge(forge.as_ref(), operation);
    } else if TEST_FORGE.with(|slot| slot.borrow().is_some()) {
        return Err("no GitHub in this test".to_owned());
    }
    on_github(operation)
}

/// A reference that picks this checkout's forge for [`with_forge`] when a
/// verb names a project and no epic: GitLab in a GitLab checkout, else
/// GitHub.
#[must_use]
pub fn checkout_reference() -> String {
    #[cfg(test)]
    if TEST_FORGE.with(|slot| slot.borrow().is_some()) {
        return String::new();
    }
    if current_gitlab_origin().is_some() {
        "&checkout".to_owned()
    } else {
        String::new()
    }
}

/// Where a GitLab approval read looks for a live or left lift (#9198,
/// rule 14): the lift's state directory.
///
/// # Errors
/// A malformed lift setting.
pub(super) fn lift_watch() -> Result<LiftWatch, String> {
    Ok(LiftWatch {
        dir: lift_settings(|name| env::var(name).ok())?.state_dir,
        alive: larch_core::implement_epic::lift::alive,
    })
}

/// The issue number of a bare epic argument, `<n>` or `#<n>`, in the loose
/// form accepted before `[larch-epics]` existed (a leading zero allowed).
fn bare_epic_number(text: &str) -> Option<&str> {
    let number = text.strip_prefix('#').unwrap_or(text);
    (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())).then_some(number)
}

/// A bare epic argument: `<n>`, `#<n>` or `&<n>`, `<n>` positive with no
/// sign and no leading zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Bare<'a> {
    Plain(&'a str),
    Hash(&'a str),
    Amp(&'a str),
}

impl<'a> Bare<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let (number, form): (&str, fn(&'a str) -> Self) = match text.as_bytes().first() {
            Some(b'#') => (&text[1..], Self::Hash),
            Some(b'&') => (&text[1..], Self::Amp),
            _ => (text, Self::Plain),
        };
        let strict = number
            .as_bytes()
            .first()
            .is_some_and(|first| *first != b'0')
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && number.parse::<u64>().is_ok();
        strict.then(|| form(number))
    }
}

#[cfg(test)]
thread_local! {
    static TEST_CHECKOUT: std::cell::RefCell<Option<(std::path::PathBuf, Option<String>)>> =
        const { std::cell::RefCell::new(None) };
}

/// Normalize this thread's epic arguments as if run from a checkout at
/// `root` whose GitHub origin repository is `origin`.
#[cfg(test)]
pub fn set_test_checkout(checkout: Option<(std::path::PathBuf, Option<String>)>) {
    TEST_CHECKOUT.with(|slot| *slot.borrow_mut() = checkout);
}

/// Normalize an epic argument: `owner/repo#n`, `group&iid`, a URL of either,
/// or a bare `<n>`, `#<n>` or `&<n>`, which resolves by the checkout's
/// `[larch-epics]` table and otherwise in the current GitHub repository.
///
/// The table is read and validated first, before any forge call, whatever
/// the argument.
///
/// # Errors
/// Refuses an invalid table, and any argument the rules refuse.
pub fn normalize_epic(text: &str) -> Result<String, String> {
    resolve_epic_argument(text)
        .map(|(epic, _)| epic)
        .map_err(EpicRefusal::into_message)
}

/// Why an epic argument was refused.
#[derive(Debug, Eq, PartialEq)]
pub enum EpicRefusal {
    /// The text has none of the forms of an epic reference.
    NotAReference(String),
    /// The text has one, and the table or the checkout refuses it.
    Rule(String),
}

impl EpicRefusal {
    fn into_message(self) -> String {
        match self {
            Self::NotAReference(why) | Self::Rule(why) => why,
        }
    }
}

/// [`normalize_epic`], with the `[larch-epics]` keys it resolved by.
///
/// # Errors
/// Refuses what [`normalize_epic`] refuses, saying whether the text is an
/// epic reference at all.
pub fn resolve_epic_argument(text: &str) -> Result<(String, EpicHomes), EpicRefusal> {
    let gitlab_host = || current_gitlab_origin().map(|origin| origin.host);
    #[cfg(test)]
    if let Some((root, origin)) = TEST_CHECKOUT.with(|slot| slot.borrow().clone()) {
        let homes = read_epic_homes(&root).map_err(|error| EpicRefusal::Rule(error.to_string()))?;
        let epic = resolve_epic(text, &homes, || origin, gitlab_host)?;
        return Ok((epic, homes));
    }
    let homes = crate::implement_commit_route_commands::repo_root_toplevel()
        .map(|root| read_epic_homes(&root))
        .transpose()
        .map_err(|error| EpicRefusal::Rule(error.to_string()))?
        .unwrap_or_default();
    let epic = resolve_epic(
        text,
        &homes,
        crate::github_repository_resolution::ambient_repo,
        gitlab_host,
    )?;
    Ok((epic, homes))
}

/// Resolve an epic argument against validated `[larch-epics]` keys, the
/// checkout's GitHub origin repository and its GitLab origin host.
fn resolve_epic(
    text: &str,
    homes: &EpicHomes,
    origin_repo: impl FnOnce() -> Option<String>,
    gitlab_host: impl Fn() -> Option<GitLabHost>,
) -> Result<String, EpicRefusal> {
    let text = text.trim();
    if text.starts_with("https://") || text.starts_with("http://") {
        let forge = if text.contains("/-/") {
            let host = gitlab_host().ok_or_else(|| {
                EpicRefusal::Rule("a GitLab URL needs a GitLab origin".to_owned())
            })?;
            Forge::GitLab(host)
        } else {
            Forge::GitHub
        };
        return EpicRef::parse_web_url(text, &forge)
            .map(|epic| epic.to_string())
            .map_err(|error| match (&forge, &error) {
                // An epic's URL on a GitLab the checkout isn't on.
                (Forge::GitLab(_), ForgeReferenceError::ForeignHost) => {
                    EpicRefusal::Rule(error.to_string())
                }
                _ => EpicRefusal::NotAReference(error.to_string()),
            });
    }
    let in_origin = |number: &str| {
        origin_repo()
            .map(|repo| format!("{repo}#{number}"))
            .ok_or_else(|| {
                EpicRefusal::Rule(
                    "cannot resolve the origin repository for a bare epic number".to_owned(),
                )
            })
    };
    let in_repo = |repo: &GitHubRepositoryRef, number: &str| {
        format!("{}/{}#{number}", repo.owner(), repo.name())
    };
    let in_group = |group: &EpicGroup, number: &str| -> Result<String, EpicRefusal> {
        let origin = gitlab_host()
            .ok_or_else(|| EpicRefusal::Rule("a GitLab epic needs a GitLab origin".to_owned()))?;
        if origin != group.host {
            return Err(EpicRefusal::Rule(format!(
                "`{text}` resolves to a GitLab group on {}, but the checkout's GitLab origin is on {origin}",
                group.host
            )));
        }
        Ok(format!("{}&{number}", group.group))
    };
    if let Some(bare) = Bare::parse(text) {
        return match (bare, &homes.repo, &homes.group) {
            (Bare::Hash(number), Some(repo), _) | (Bare::Plain(number), Some(repo), None) => {
                Ok(in_repo(repo, number))
            }
            (Bare::Hash(number), None, _) | (Bare::Plain(number), None, None) => in_origin(number),
            (Bare::Amp(number), _, Some(group)) | (Bare::Plain(number), None, Some(group)) => {
                in_group(group, number)
            }
            (Bare::Amp(number), _, None) => Err(EpicRefusal::Rule(format!(
                "`&{number}` needs {EPIC_GROUP_URL_FIELD} under [{EPICS_TABLE}] in {STORAGE_CONFIG_RELPATH}"
            ))),
            (Bare::Plain(number), Some(repo), Some(group)) => Err(EpicRefusal::Rule(format!(
                "`{number}` is ambiguous with both keys of [{EPICS_TABLE}] set: write `#{number}` \
                 for {}/{} or `&{number}` for {}",
                repo.owner(),
                repo.name(),
                group.group
            ))),
        };
    }
    if let Some(number) = bare_epic_number(text) {
        if homes.repo.is_some() || homes.group.is_some() {
            return Err(EpicRefusal::Rule(format!(
                "`{text}` is not an epic reference: a bare epic number is positive with no leading zero"
            )));
        }
        return in_origin(number);
    }
    if larch_core::gitlab::GitLabReference::parse(text).is_ok() && text.contains('&') {
        return Ok(text.to_owned());
    }
    EpicRef::parse(text, &Forge::GitHub)
        .map(|epic| epic.to_string())
        .map_err(|_| EpicRefusal::NotAReference(format!("`{text}` is not an epic reference")))
}

#[cfg(test)]
mod tests {
    use super::{Bare, EpicRefusal, bare_epic_number, resolve_epic};
    use larch_core::{EpicHomes, GitHubRepositoryRef, gitlab::GitLabHost};

    const EXAMPLE: &str = "gitlab.example.com";

    fn homes(repo: bool, group: bool) -> EpicHomes {
        EpicHomes {
            repo: repo.then(|| GitHubRepositoryRef::new("acme", "planning").expect("repo")),
            group: group.then(|| {
                larch_core::parse_epic_group_url("https://gitlab.example.com/groups/acme/tools/")
                    .expect("group")
            }),
        }
    }

    fn resolve_on(text: &str, homes: &EpicHomes, gitlab: Option<&str>) -> Result<String, String> {
        resolve_epic(
            text,
            homes,
            || Some("acme/widgets".to_owned()),
            || gitlab.map(|host| GitLabHost::parse(host).expect("host")),
        )
        .map_err(EpicRefusal::into_message)
    }

    fn resolve(text: &str, homes: &EpicHomes) -> Result<String, String> {
        resolve_on(text, homes, Some(EXAMPLE))
    }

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

    #[test]
    fn bare_forms_are_positive_with_no_sign_and_no_leading_zero() {
        assert_eq!(Bare::parse("42"), Some(Bare::Plain("42")));
        assert_eq!(Bare::parse("#42"), Some(Bare::Hash("42")));
        assert_eq!(Bare::parse("&7"), Some(Bare::Amp("7")));
        for text in [
            "0", "042", "#0", "&07", "+4", "-4", "&", "#", "", "o/r#4", "g&4", "4&",
        ] {
            assert_eq!(Bare::parse(text), None, "{text}");
        }
    }

    #[test]
    fn with_no_table_every_argument_resolves_as_before() {
        let none = EpicHomes::default();
        assert_eq!(resolve("42", &none).as_deref(), Ok("acme/widgets#42"));
        assert_eq!(resolve("#42", &none).as_deref(), Ok("acme/widgets#42"));
        assert_eq!(resolve("042", &none).as_deref(), Ok("acme/widgets#042"));
        assert_eq!(resolve(" 42 ", &none).as_deref(), Ok("acme/widgets#42"));
        assert!(resolve("nope", &none).is_err());
    }

    #[test]
    fn epic_repo_takes_bare_numbers_to_github() {
        let repo = homes(true, false);
        assert_eq!(resolve("42", &repo).as_deref(), Ok("acme/planning#42"));
        assert_eq!(resolve("#42", &repo).as_deref(), Ok("acme/planning#42"));
        let error = resolve("&7", &repo).expect_err("no group");
        assert!(
            error.contains("`&7` needs epic_group_url under [larch-epics] in tools-config.toml"),
            "{error}"
        );
        assert!(
            resolve("042", &repo)
                .expect_err("loose")
                .contains("no leading zero")
        );
    }

    #[test]
    fn epic_group_url_takes_bare_numbers_to_gitlab() {
        let group = homes(false, true);
        assert_eq!(resolve("7", &group).as_deref(), Ok("acme/tools&7"));
        assert_eq!(resolve("&7", &group).as_deref(), Ok("acme/tools&7"));
        assert_eq!(resolve("#7", &group).as_deref(), Ok("acme/widgets#7"));
    }

    #[test]
    fn both_keys_refuse_a_plain_number_and_keep_the_marked_forms() {
        let both = homes(true, true);
        let error = resolve("7", &both).expect_err("ambiguous");
        assert_eq!(
            error,
            "`7` is ambiguous with both keys of [larch-epics] set: write `#7` for acme/planning or `&7` for acme/tools"
        );
        assert_eq!(resolve("#7", &both).as_deref(), Ok("acme/planning#7"));
        assert_eq!(resolve("&7", &both).as_deref(), Ok("acme/tools&7"));
    }

    #[test]
    fn a_group_on_another_host_or_with_no_gitlab_origin_is_refused() {
        let group = homes(false, true);
        let error = resolve_on("7", &group, Some("gitlab.other.com")).expect_err("host");
        assert!(
            error.contains(EXAMPLE) && error.contains("gitlab.other.com"),
            "{error}"
        );
        let error = resolve_on("&7", &group, None).expect_err("no origin");
        assert_eq!(error, "a GitLab epic needs a GitLab origin");
    }

    #[test]
    fn a_github_reference_is_read_by_githubs_grammar() {
        let none = EpicHomes::default();
        for (text, epic) in [
            ("acme/.github#12", "acme/.github#12"),
            (
                "https://github.com/acme/.github/issues/12",
                "acme/.github#12",
            ),
            ("acme/widgets#012", "acme/widgets#12"),
        ] {
            assert_eq!(resolve(text, &none).as_deref(), Ok(epic), "{text}");
        }
        for text in ["acme/widgets#+12", "acme/widgets/extra#12", "acme/..#12"] {
            assert_eq!(
                resolve(text, &none),
                Err(format!("`{text}` is not an epic reference"))
            );
        }
    }

    #[test]
    fn full_references_ignore_the_table() {
        for table in [
            EpicHomes::default(),
            homes(true, false),
            homes(false, true),
            homes(true, true),
        ] {
            assert_eq!(
                resolve("acme/widgets#5", &table).as_deref(),
                Ok("acme/widgets#5")
            );
            assert_eq!(
                resolve("acme/tools&3", &table).as_deref(),
                Ok("acme/tools&3")
            );
            assert_eq!(
                resolve("https://github.com/acme/widgets/issues/5", &table).as_deref(),
                Ok("acme/widgets#5")
            );
            assert_eq!(
                resolve(
                    "https://gitlab.example.com/groups/acme/tools/-/epics/3",
                    &table
                )
                .as_deref(),
                Ok("acme/tools&3")
            );
        }
    }
}
