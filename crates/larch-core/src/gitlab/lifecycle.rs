//! Lifecycle state on GitLab, which carries no title prefixes.
//!
//! GitHub records a larch run's lifecycle in the issue title (`[IMPLEMENTING] `
//! and `[DONE] `). GitLab records it in the work item status where the item
//! has the status widget, and in labels where it does not. Groups can replace
//! the default statuses, so every status and label name comes from
//! configuration, never from a fixed constant.

use super::model::GitLabWorkItem;
use crate::config::env;
use std::{collections::BTreeSet, error::Error, fmt};

const DEFAULT_OPEN_STATUS: &str = "To do";
const DEFAULT_IMPLEMENTING_STATUS: &str = "In progress";
const DEFAULT_DONE_STATUS: &str = "Done";
const DEFAULT_IMPLEMENTING_LABEL: &str = "larch::implementing";
const DEFAULT_DONE_LABEL: &str = "larch::done";

/// A lifecycle state larch records on a GitLab issue or epic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabLifecycle {
    /// No larch run owns the item.
    Open,
    /// A larch run is implementing the item (GitHub's `[IMPLEMENTING] `).
    Implementing,
    /// A larch run finished the item (GitHub's `[DONE] `).
    Done,
}

impl GitLabLifecycle {
    /// Return whether a larch run owns the item, so only that run's lease may
    /// change its body.
    #[must_use]
    pub const fn is_managed(self) -> bool {
        matches!(self, Self::Implementing | Self::Done)
    }
}

/// Why the lifecycle configuration or an item's lifecycle cannot be used.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabLifecycleError {
    /// A setting is malformed or collides with another one.
    InvalidSetting(&'static str),
    /// An item without the status widget carries both lifecycle labels.
    ConflictingLabels,
}

impl fmt::Display for GitLabLifecycleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSetting(name) => write!(
                formatter,
                "{name} must be a non-empty name, distinct from the other GitLab lifecycle names, \
                 and a label must contain no comma"
            ),
            Self::ConflictingLabels => formatter
                .write_str("the GitLab item carries both the implementing and the done label"),
        }
    }
}

impl Error for GitLabLifecycleError {}

/// The status and label names that express each lifecycle state on GitLab.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabLifecycleConfig {
    open_status: String,
    implementing_status: String,
    done_status: String,
    implementing_label: String,
    done_label: String,
}

impl Default for GitLabLifecycleConfig {
    /// GitLab's default statuses and larch's scoped lifecycle labels.
    fn default() -> Self {
        Self {
            open_status: DEFAULT_OPEN_STATUS.to_owned(),
            implementing_status: DEFAULT_IMPLEMENTING_STATUS.to_owned(),
            done_status: DEFAULT_DONE_STATUS.to_owned(),
            implementing_label: DEFAULT_IMPLEMENTING_LABEL.to_owned(),
            done_label: DEFAULT_DONE_LABEL.to_owned(),
        }
    }
}

impl GitLabLifecycleConfig {
    /// Read the `LARCH_GITLAB_STATUS_*` and `LARCH_GITLAB_LABEL_*` settings
    /// through `lookup`. An unset or blank setting keeps its default.
    ///
    /// # Errors
    /// Refuses a label with a comma and two states that share a name.
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, GitLabLifecycleError> {
        let setting = |name: &str, default: &str| {
            lookup(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };
        let config = Self {
            open_status: setting(env::LARCH_GITLAB_STATUS_OPEN, DEFAULT_OPEN_STATUS),
            implementing_status: setting(
                env::LARCH_GITLAB_STATUS_IMPLEMENTING,
                DEFAULT_IMPLEMENTING_STATUS,
            ),
            done_status: setting(env::LARCH_GITLAB_STATUS_DONE, DEFAULT_DONE_STATUS),
            implementing_label: setting(
                env::LARCH_GITLAB_LABEL_IMPLEMENTING,
                DEFAULT_IMPLEMENTING_LABEL,
            ),
            done_label: setting(env::LARCH_GITLAB_LABEL_DONE, DEFAULT_DONE_LABEL),
        };
        for (name, label) in [
            (
                env::LARCH_GITLAB_LABEL_IMPLEMENTING,
                &config.implementing_label,
            ),
            (env::LARCH_GITLAB_LABEL_DONE, &config.done_label),
        ] {
            if label.contains(',') {
                return Err(GitLabLifecycleError::InvalidSetting(name));
            }
        }
        if config
            .implementing_label
            .eq_ignore_ascii_case(&config.done_label)
        {
            return Err(GitLabLifecycleError::InvalidSetting(
                env::LARCH_GITLAB_LABEL_DONE,
            ));
        }
        if config
            .implementing_status
            .eq_ignore_ascii_case(&config.open_status)
        {
            return Err(GitLabLifecycleError::InvalidSetting(
                env::LARCH_GITLAB_STATUS_IMPLEMENTING,
            ));
        }
        if config.done_status.eq_ignore_ascii_case(&config.open_status)
            || config
                .done_status
                .eq_ignore_ascii_case(&config.implementing_status)
        {
            return Err(GitLabLifecycleError::InvalidSetting(
                env::LARCH_GITLAB_STATUS_DONE,
            ));
        }
        Ok(config)
    }

    /// Return the configured status name for `state`.
    #[must_use]
    pub fn status(&self, state: GitLabLifecycle) -> &str {
        match state {
            GitLabLifecycle::Open => &self.open_status,
            GitLabLifecycle::Implementing => &self.implementing_status,
            GitLabLifecycle::Done => &self.done_status,
        }
    }

    /// Return the configured label for `state`. `Open` has no label.
    #[must_use]
    pub fn label(&self, state: GitLabLifecycle) -> Option<&str> {
        match state {
            GitLabLifecycle::Open => None,
            GitLabLifecycle::Implementing => Some(&self.implementing_label),
            GitLabLifecycle::Done => Some(&self.done_label),
        }
    }

    /// Read an item's lifecycle: its status when it has the status widget,
    /// otherwise its labels. A status or label set that names no larch state
    /// is `Open`; status names match without regard to case.
    ///
    /// # Errors
    /// Refuses a labels-only item that carries both lifecycle labels.
    pub fn lifecycle_of(
        &self,
        item: &GitLabWorkItem,
    ) -> Result<GitLabLifecycle, GitLabLifecycleError> {
        if item.has_status_widget {
            let name = item.status.as_ref().map_or("", |status| status.name.trim());
            return Ok(if name.eq_ignore_ascii_case(&self.implementing_status) {
                GitLabLifecycle::Implementing
            } else if name.eq_ignore_ascii_case(&self.done_status) {
                GitLabLifecycle::Done
            } else {
                GitLabLifecycle::Open
            });
        }
        let labels: BTreeSet<&str> = item
            .labels
            .iter()
            .flatten()
            .map(|label| label.title.as_str())
            .collect();
        match (
            labels.contains(self.implementing_label.as_str()),
            labels.contains(self.done_label.as_str()),
        ) {
            (true, true) => Err(GitLabLifecycleError::ConflictingLabels),
            (true, false) => Ok(GitLabLifecycle::Implementing),
            (false, true) => Ok(GitLabLifecycle::Done),
            (false, false) => Ok(GitLabLifecycle::Open),
        }
    }

    /// Return the lifecycle labels to add and to remove so a labels-only item
    /// with `current` labels reads as `target`. Every other label stays.
    #[must_use]
    pub fn label_changes(
        &self,
        current: &BTreeSet<String>,
        target: GitLabLifecycle,
    ) -> (Vec<String>, Vec<String>) {
        let wanted = self.label(target);
        let add = wanted
            .filter(|label| !current.contains(*label))
            .map(str::to_owned)
            .into_iter()
            .collect();
        let remove = [&self.implementing_label, &self.done_label]
            .into_iter()
            .filter(|label| Some(label.as_str()) != wanted && current.contains(*label))
            .cloned()
            .collect();
        (add, remove)
    }
}

#[cfg(test)]
mod tests {
    use super::{GitLabLifecycle, GitLabLifecycleConfig, GitLabLifecycleError};
    use crate::config::env;
    use crate::gitlab::{
        GitLabLabel, GitLabLabelId, GitLabStatus, GitLabStatusId, GitLabWorkItem, GitLabWorkItemId,
        GitLabWorkItemState, GitLabWorkItemType,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn item(widget: bool, status: Option<&str>, labels: &[&str]) -> GitLabWorkItem {
        GitLabWorkItem {
            id: GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id"),
            iid: 1,
            title: String::from("Item"),
            state: GitLabWorkItemState::Open,
            updated_at: String::from("2026-12-01T00:00:00Z"),
            closed_at: None,
            confidential: false,
            work_item_type: GitLabWorkItemType::Issue,
            reference: None,
            description: Some(String::new()),
            has_status_widget: widget,
            status: status.map(|name| GitLabStatus {
                id: GitLabStatusId::parse("gid://gitlab/Status/1").expect("status id"),
                name: name.to_owned(),
            }),
            has_hierarchy_widget: false,
            parent: None,
            labels: Some(
                labels
                    .iter()
                    .map(|title| GitLabLabel {
                        id: GitLabLabelId::parse("gid://gitlab/ProjectLabel/1").expect("label id"),
                        title: (*title).to_owned(),
                    })
                    .collect(),
            ),
            evidence_gap: None,
        }
    }

    fn config(settings: &[(&str, &str)]) -> Result<GitLabLifecycleConfig, GitLabLifecycleError> {
        let settings: BTreeMap<String, String> = settings
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        GitLabLifecycleConfig::from_lookup(|name| settings.get(name).cloned())
    }

    #[test]
    fn an_item_with_the_status_widget_reads_its_status_and_ignores_labels() {
        let config = config(&[]).expect("defaults");
        assert_eq!(config, GitLabLifecycleConfig::default());
        for (status, expected) in [
            (Some("In progress"), GitLabLifecycle::Implementing),
            (Some("in PROGRESS"), GitLabLifecycle::Implementing),
            (Some("Done"), GitLabLifecycle::Done),
            (Some("To do"), GitLabLifecycle::Open),
            (Some("Won't do"), GitLabLifecycle::Open),
            (None, GitLabLifecycle::Open),
        ] {
            let item = item(true, status, &["larch::done", "larch::implementing"]);
            assert_eq!(config.lifecycle_of(&item), Ok(expected), "{status:?}");
        }
        assert!(GitLabLifecycle::Implementing.is_managed());
        assert!(GitLabLifecycle::Done.is_managed());
        assert!(!GitLabLifecycle::Open.is_managed());
    }

    #[test]
    fn an_item_without_the_status_widget_reads_its_labels() {
        let config = GitLabLifecycleConfig::default();
        assert_eq!(
            config.lifecycle_of(&item(false, None, &["bug", "larch::implementing"])),
            Ok(GitLabLifecycle::Implementing)
        );
        assert_eq!(
            config.lifecycle_of(&item(false, None, &["larch::done"])),
            Ok(GitLabLifecycle::Done)
        );
        assert_eq!(
            config.lifecycle_of(&item(false, None, &["bug"])),
            Ok(GitLabLifecycle::Open)
        );
        assert_eq!(
            config.lifecycle_of(&item(false, None, &["larch::done", "larch::implementing"])),
            Err(GitLabLifecycleError::ConflictingLabels)
        );
        let mut no_widget = item(false, None, &[]);
        no_widget.labels = None;
        assert_eq!(config.lifecycle_of(&no_widget), Ok(GitLabLifecycle::Open));

        let current: BTreeSet<String> = ["bug", "larch::implementing"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            config.label_changes(&current, GitLabLifecycle::Done),
            (
                vec![String::from("larch::done")],
                vec![String::from("larch::implementing")]
            )
        );
        assert_eq!(
            config.label_changes(&current, GitLabLifecycle::Implementing),
            (Vec::new(), Vec::new())
        );
        assert_eq!(
            config.label_changes(&current, GitLabLifecycle::Open),
            (Vec::new(), vec![String::from("larch::implementing")])
        );
    }

    #[test]
    fn a_custom_status_set_and_custom_labels_come_from_configuration() {
        let config = config(&[
            (env::LARCH_GITLAB_STATUS_OPEN, " Backlog "),
            (env::LARCH_GITLAB_STATUS_IMPLEMENTING, "Building"),
            (env::LARCH_GITLAB_STATUS_DONE, "Shipped"),
            (env::LARCH_GITLAB_LABEL_IMPLEMENTING, "wip"),
            (env::LARCH_GITLAB_LABEL_DONE, ""),
        ])
        .expect("custom set");
        assert_eq!(config.status(GitLabLifecycle::Open), "Backlog");
        assert_eq!(config.status(GitLabLifecycle::Implementing), "Building");
        assert_eq!(config.status(GitLabLifecycle::Done), "Shipped");
        assert_eq!(config.label(GitLabLifecycle::Implementing), Some("wip"));
        assert_eq!(config.label(GitLabLifecycle::Done), Some("larch::done"));
        assert_eq!(config.label(GitLabLifecycle::Open), None);
        assert_eq!(
            config.lifecycle_of(&item(true, Some("Shipped"), &[])),
            Ok(GitLabLifecycle::Done)
        );
        assert_eq!(
            config.lifecycle_of(&item(true, Some("In progress"), &[])),
            Ok(GitLabLifecycle::Open)
        );
        assert_eq!(
            config.lifecycle_of(&item(false, None, &["wip"])),
            Ok(GitLabLifecycle::Implementing)
        );
    }

    #[test]
    fn colliding_or_malformed_settings_are_refused() {
        for (settings, refused) in [
            (
                vec![(env::LARCH_GITLAB_LABEL_IMPLEMENTING, "a,b")],
                env::LARCH_GITLAB_LABEL_IMPLEMENTING,
            ),
            (
                vec![(env::LARCH_GITLAB_LABEL_DONE, "LARCH::IMPLEMENTING")],
                env::LARCH_GITLAB_LABEL_DONE,
            ),
            (
                vec![(env::LARCH_GITLAB_STATUS_IMPLEMENTING, "to do")],
                env::LARCH_GITLAB_STATUS_IMPLEMENTING,
            ),
            (
                vec![(env::LARCH_GITLAB_STATUS_DONE, "In Progress")],
                env::LARCH_GITLAB_STATUS_DONE,
            ),
        ] {
            let error = config(&settings).expect_err("collision");
            assert_eq!(error, GitLabLifecycleError::InvalidSetting(refused));
            assert!(error.to_string().starts_with(refused));
        }
        assert!(
            GitLabLifecycleError::ConflictingLabels
                .to_string()
                .contains("both")
        );
    }
}
