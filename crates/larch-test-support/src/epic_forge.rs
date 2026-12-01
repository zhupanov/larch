//! An in-memory [`EpicForge`] and the shared epic scenario suite.
//!
//! [`FakeEpicForge`] keeps each forge's semantics: on GitHub a child also
//! blocks its epic, on GitLab it does not. [`run_epic_forge_scenarios`] runs
//! the same scenarios against any implementation seeded from an
//! [`EpicScenarioWorld`], so a suite written once covers both forges.

use larch_core::{
    GitHubRepositoryRef, ProcessCancellation,
    epic_forge::{
        Epic, EpicCapabilities, EpicChildren, EpicForge, EpicForgeError, EpicForgeErrorKind,
        EpicForgeFuture, EpicLeaf, EpicMutation, ForgeProject, ItemCloser, ItemState, LinkedItem,
        require_closable, wrong_forge,
    },
    forge::{EpicChildRef, EpicRef, Forge, epic_identity_prefix},
    gitlab::{GitLabHost, GitLabNamespacePath, GitLabProjectPath},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

use crate::NeverCancelled;

/// The references and seeded facts every scenario relies on.
///
/// The epic has two open leaves, one closed leaf, and no blockers. A detached
/// open issue belongs to no epic. A second epic holds a nested epic and one
/// open leaf, so it shows nested-epic detection and a child owned elsewhere.
#[derive(Clone, Debug)]
pub struct EpicScenarioWorld {
    pub forge: Forge,
    pub project: ForgeProject,
    pub epic: EpicRef,
    /// The epic's title without its identity prefix.
    pub epic_title: String,
    pub open_leaf: EpicChildRef,
    pub other_open_leaf: EpicChildRef,
    pub closed_leaf: EpicChildRef,
    pub closed_leaf_closer: ItemCloser,
    pub detached: EpicChildRef,
    pub nesting_epic: EpicRef,
    pub nested_epic: EpicRef,
    pub adopted_leaf: EpicChildRef,
    /// GitHub only: an issue in another repository, which larch refuses as a
    /// child or blocker there. GitLab links across projects.
    pub foreign_item: Option<EpicChildRef>,
    /// GitHub only: the nested epic named as a child. A GitLab child
    /// reference names a project issue, so it cannot name an epic.
    pub epic_as_child: Option<EpicChildRef>,
}

impl EpicScenarioWorld {
    /// The world on GitHub repository `o/r`: epic `#1`, leaves `#2`-`#4`,
    /// detached `#5`, nesting epic `#6`, nested epic `#7`, adopted leaf `#8`.
    ///
    /// # Panics
    /// Never: the fixed repository is valid.
    #[must_use]
    pub fn github() -> Self {
        let repository = GitHubRepositoryRef::new("o", "r").expect("fixed repository");
        let child = |number| EpicChildRef::GitHub {
            repository: repository.clone(),
            number,
        };
        let epic = |number| EpicRef::GitHub {
            repository: repository.clone(),
            number,
        };
        Self {
            forge: Forge::GitHub,
            project: ForgeProject::GitHub(repository.clone()),
            epic: epic(1),
            epic_title: "Ship epics".to_owned(),
            open_leaf: child(2),
            other_open_leaf: child(3),
            closed_leaf: child(4),
            closed_leaf_closer: ItemCloser::ChangeRequest {
                reference: "https://github.com/o/r/pull/9".to_owned(),
            },
            detached: child(5),
            nesting_epic: epic(6),
            nested_epic: epic(7),
            adopted_leaf: child(8),
            foreign_item: Some(EpicChildRef::GitHub {
                repository: GitHubRepositoryRef::new("o", "other").expect("fixed repository"),
                number: 3,
            }),
            epic_as_child: Some(child(7)),
        }
    }

    /// The world on GitLab project `g/p` in group `g`: epic `g&1`, leaves
    /// `g/p#2`-`g/p#4`, detached `g/p#5`, nesting epic `g&6`, nested epic
    /// `g&7`, adopted leaf `g/p#8`.
    ///
    /// # Panics
    /// Never: the fixed paths are valid.
    #[must_use]
    pub fn gitlab() -> Self {
        let project = GitLabProjectPath::parse("g/p").expect("fixed project");
        let group = GitLabNamespacePath::parse("g").expect("fixed group");
        let child = |iid| EpicChildRef::GitLab {
            project: project.clone(),
            iid,
        };
        let epic = |iid| EpicRef::GitLab {
            group: group.clone(),
            iid,
        };
        Self {
            forge: Forge::GitLab(GitLabHost::parse("gitlab.example.com").expect("fixed host")),
            project: ForgeProject::GitLab(project.clone()),
            epic: epic(1),
            epic_title: "Ship epics".to_owned(),
            open_leaf: child(2),
            other_open_leaf: child(3),
            closed_leaf: child(4),
            closed_leaf_closer: ItemCloser::ChangeRequest {
                reference: "gid://gitlab/MergeRequest/9".to_owned(),
            },
            detached: child(5),
            nesting_epic: epic(6),
            nested_epic: epic(7),
            adopted_leaf: child(8),
            foreign_item: None,
            epic_as_child: None,
        }
    }

    /// The epic's title as the forge stores it.
    #[must_use]
    pub fn stored_title(&self, bare: &str) -> String {
        format!("{}{bare}", epic_identity_prefix(&self.forge))
    }
}

#[derive(Clone, Debug)]
struct FakeEpic {
    reference: EpicRef,
    title: String,
    body: String,
    state: ItemState,
    children: Vec<String>,
    nested: Vec<EpicRef>,
    /// GitHub only: the children that block the epic.
    blocked_by: BTreeSet<String>,
}

#[derive(Clone, Debug)]
struct FakeItem {
    reference: EpicChildRef,
    state: ItemState,
    parent: Option<String>,
    blockers: Vec<String>,
    closer: Option<ItemCloser>,
}

#[derive(Default)]
struct FakeState {
    epics: BTreeMap<String, FakeEpic>,
    items: BTreeMap<String, FakeItem>,
    next_number: u64,
}

/// An in-memory epic forge with the semantics of one forge.
pub struct FakeEpicForge {
    forge: Forge,
    capabilities: EpicCapabilities,
    personal_projects: BTreeSet<String>,
    /// GitLab: the group epics live in instead of each project's own group.
    epic_group: Option<GitLabNamespacePath>,
    state: Mutex<FakeState>,
}

impl FakeEpicForge {
    /// An empty forge that offers epics and blocking links.
    #[must_use]
    pub fn new(forge: Forge) -> Self {
        Self {
            forge,
            capabilities: EpicCapabilities {
                epics: true,
                blocking_links: true,
            },
            personal_projects: BTreeSet::new(),
            epic_group: None,
            state: Mutex::new(FakeState {
                next_number: 100,
                ..FakeState::default()
            }),
        }
    }

    /// A forge seeded with every fact of `world`.
    #[must_use]
    pub fn seeded(world: &EpicScenarioWorld) -> Self {
        let fake = Self::new(world.forge.clone());
        fake.insert_epic(&world.epic, &world.stored_title(&world.epic_title));
        for leaf in [&world.open_leaf, &world.other_open_leaf, &world.detached] {
            fake.insert_item(leaf, ItemState::Open, None);
        }
        fake.insert_item(
            &world.closed_leaf,
            ItemState::Closed,
            Some(world.closed_leaf_closer.clone()),
        );
        for leaf in [&world.open_leaf, &world.other_open_leaf, &world.closed_leaf] {
            fake.attach(&world.epic, leaf);
        }
        fake.insert_epic(&world.nesting_epic, &world.stored_title("Parent"));
        fake.insert_epic(&world.nested_epic, &world.stored_title("Nested"));
        fake.insert_item(&world.adopted_leaf, ItemState::Open, None);
        fake.attach(&world.nesting_epic, &world.adopted_leaf);
        fake.with_state(|state| {
            if let Some(epic) = state.epics.get_mut(&world.nesting_epic.to_string()) {
                epic.nested.push(world.nested_epic.clone());
            }
        });
        fake
    }

    /// Answer capability probes with `capabilities`.
    #[must_use]
    pub const fn with_capabilities(mut self, capabilities: EpicCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Treat a GitLab project as one in a personal namespace.
    #[must_use]
    pub fn with_personal_project(mut self, project: &GitLabProjectPath) -> Self {
        self.personal_projects.insert(project.to_string());
        self
    }

    /// GitLab: create epics in `group`, as `GitLabEpicForge::in_group` does,
    /// so a project in a personal namespace is no obstacle.
    #[must_use]
    pub fn with_epic_group(mut self, group: GitLabNamespacePath) -> Self {
        self.epic_group = Some(group);
        self
    }

    /// Add an open issue that belongs to no epic.
    pub fn add_issue(&self, reference: &EpicChildRef) {
        self.insert_item(reference, ItemState::Open, None);
    }

    /// Return an epic's stored description, or `None` for an unknown epic.
    ///
    /// # Panics
    /// When the state lock is poisoned.
    #[must_use]
    pub fn epic_body(&self, epic: &EpicRef) -> Option<String> {
        self.with_state(|state| {
            state
                .epics
                .get(&epic.to_string())
                .map(|epic| epic.body.clone())
        })
    }

    /// Replace an epic's stored description, as an edit through the
    /// issue-mutation owner would.
    ///
    /// # Panics
    /// When the state lock is poisoned.
    pub fn set_epic_body(&self, epic: &EpicRef, body: &str) {
        self.with_state(|state| {
            if let Some(epic) = state.epics.get_mut(&epic.to_string()) {
                body.clone_into(&mut epic.body);
            }
        });
    }

    /// Return the items that block an epic. Only GitHub records any.
    ///
    /// # Panics
    /// When the state lock is poisoned.
    #[must_use]
    pub fn epic_blocked_by(&self, epic: &EpicRef) -> Vec<String> {
        self.with_state(|state| {
            state
                .epics
                .get(&epic.to_string())
                .map_or_else(Vec::new, |epic| epic.blocked_by.iter().cloned().collect())
        })
    }

    /// Drop `item` from the items that block an epic, as a person editing
    /// the epic's dependencies by hand would.
    ///
    /// # Panics
    /// When the state lock is poisoned.
    pub fn drop_epic_blocker(&self, epic: &EpicRef, item: &EpicChildRef) {
        self.with_state(|state| {
            if let Some(epic) = state.epics.get_mut(&epic.to_string()) {
                epic.blocked_by.remove(&item.to_string());
            }
        });
    }

    fn with_state<T>(&self, action: impl FnOnce(&mut FakeState) -> T) -> T {
        action(&mut self.state.lock().expect("fake epic forge state lock"))
    }

    fn insert_epic(&self, reference: &EpicRef, title: &str) {
        self.with_state(|state| {
            state.epics.insert(
                reference.to_string(),
                FakeEpic {
                    reference: reference.clone(),
                    title: title.to_owned(),
                    body: String::new(),
                    state: ItemState::Open,
                    children: Vec::new(),
                    nested: Vec::new(),
                    blocked_by: BTreeSet::new(),
                },
            );
        });
    }

    fn insert_item(&self, reference: &EpicChildRef, state: ItemState, closer: Option<ItemCloser>) {
        self.with_state(|fake| {
            fake.items.insert(
                reference.to_string(),
                FakeItem {
                    reference: reference.clone(),
                    state,
                    parent: None,
                    blockers: Vec::new(),
                    closer,
                },
            );
        });
    }

    fn attach(&self, epic: &EpicRef, child: &EpicChildRef) {
        let github = self.forge == Forge::GitHub;
        self.with_state(|state| {
            let key = child.to_string();
            if let Some(item) = state.items.get_mut(&key) {
                item.parent = Some(epic.to_string());
            }
            if let Some(epic) = state.epics.get_mut(&epic.to_string()) {
                epic.children.push(key.clone());
                if github {
                    epic.blocked_by.insert(key);
                }
            }
        });
    }

    const fn on_forge_epic(&self, epic: &EpicRef) -> bool {
        matches!(
            (&self.forge, epic),
            (Forge::GitHub, EpicRef::GitHub { .. }) | (Forge::GitLab(_), EpicRef::GitLab { .. })
        )
    }

    const fn on_forge_child(&self, child: &EpicChildRef) -> bool {
        matches!(
            (&self.forge, child),
            (Forge::GitHub, EpicChildRef::GitHub { .. })
                | (Forge::GitLab(_), EpicChildRef::GitLab { .. })
        )
    }

    fn check_epic(&self, epic: &EpicRef) -> Result<(), EpicForgeError> {
        if !self.on_forge_epic(epic) {
            return Err(wrong_forge(epic));
        }
        self.with_state(|state| {
            if state.epics.contains_key(&epic.to_string()) {
                Ok(())
            } else if state.items.contains_key(&epic.to_string()) {
                Err(EpicForgeError::new(
                    EpicForgeErrorKind::NotAnEpic,
                    epic.to_string(),
                ))
            } else {
                Err(not_found(epic))
            }
        })
    }

    fn check_item(&self, item: &EpicChildRef) -> Result<(), EpicForgeError> {
        if !self.on_forge_child(item) {
            return Err(wrong_forge(item));
        }
        self.with_state(|state| {
            if state.items.contains_key(&item.to_string()) {
                Ok(())
            } else {
                Err(not_found(item))
            }
        })
    }

    fn children(&self, epic: &EpicRef) -> Result<EpicChildren, EpicForgeError> {
        self.check_epic(epic)?;
        Ok(self.with_state(|state| {
            let fake = &state.epics[&epic.to_string()];
            let leaves = fake
                .children
                .iter()
                .map(|key| {
                    let item = &state.items[key];
                    EpicLeaf {
                        reference: item.reference.clone(),
                        state: item.state,
                        blockers: item
                            .blockers
                            .iter()
                            .map(|blocker| LinkedItem {
                                reference: state.items[blocker].reference.clone(),
                                state: state.items[blocker].state,
                            })
                            .collect(),
                    }
                })
                .collect();
            EpicChildren {
                leaves,
                nested_epics: fake.nested.clone(),
            }
        }))
    }

    fn create(
        &self,
        project: &ForgeProject,
        title: &str,
        body: &str,
    ) -> Result<Epic, EpicForgeError> {
        let reference = match (&self.forge, project) {
            (Forge::GitHub, ForgeProject::GitHub(repository)) => EpicRef::GitHub {
                repository: repository.clone(),
                number: self.with_state(|state| next(&mut state.next_number)),
            },
            (Forge::GitLab(_), ForgeProject::GitLab(path)) => {
                let group = if let Some(group) = &self.epic_group {
                    group.clone()
                } else if self.personal_projects.contains(&path.to_string()) {
                    return Err(EpicForgeError::new(
                        EpicForgeErrorKind::PersonalNamespace,
                        path.to_string(),
                    ));
                } else {
                    path.as_str()
                        .rsplit_once('/')
                        .and_then(|(group, _)| GitLabNamespacePath::parse(group).ok())
                        .ok_or_else(|| wrong_forge(project))?
                };
                EpicRef::GitLab {
                    group,
                    iid: self.with_state(|state| next(&mut state.next_number)),
                }
            }
            _ => return Err(wrong_forge(project)),
        };
        if !self.capabilities.epics {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::Unavailable,
                project.to_string(),
            ));
        }
        let stored = format!("{}{title}", epic_identity_prefix(&self.forge));
        self.insert_epic(&reference, &stored);
        self.with_state(|state| {
            if let Some(epic) = state.epics.get_mut(&reference.to_string()) {
                body.clone_into(&mut epic.body);
            }
        });
        self.read(&reference)
    }

    fn read(&self, epic: &EpicRef) -> Result<Epic, EpicForgeError> {
        self.check_epic(epic)?;
        Ok(self.with_state(|state| {
            let fake = &state.epics[&epic.to_string()];
            Epic {
                reference: fake.reference.clone(),
                title: fake.title.clone(),
                body: fake.body.clone(),
                state: fake.state,
            }
        }))
    }

    fn add_child_now(
        &self,
        epic: &EpicRef,
        child: &EpicChildRef,
    ) -> Result<EpicMutation, EpicForgeError> {
        self.check_epic(epic)?;
        if let (
            EpicRef::GitHub { repository, .. },
            EpicChildRef::GitHub {
                repository: other, ..
            },
        ) = (epic, child)
            && repository != other
        {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::InvalidInput,
                format!("{child} is not in the repository of {epic}"),
            ));
        }
        if self.with_state(|state| state.epics.contains_key(&child.to_string())) {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::NestedEpic,
                format!("{child} is an epic"),
            ));
        }
        self.check_item(child)?;
        let key = epic.to_string();
        let parent = self.with_state(|state| state.items[&child.to_string()].parent.clone());
        match parent {
            // GitHub re-adds a missing child-blocks-epic edge, as
            // `GitHubEpicForge` does on every attach.
            Some(parent) if parent == key => Ok(self.with_state(|state| {
                let epic = state.epics.get_mut(&key).expect("checked epic");
                if self.forge == Forge::GitHub && epic.blocked_by.insert(child.to_string()) {
                    EpicMutation::Applied
                } else {
                    EpicMutation::AlreadyInDesiredState
                }
            })),
            Some(parent) => Err(EpicForgeError::new(
                EpicForgeErrorKind::ChildOfAnotherEpic,
                format!("{child} belongs to {parent}"),
            )),
            None => {
                self.attach(epic, child);
                Ok(EpicMutation::Applied)
            }
        }
    }

    fn set_blocker(
        &self,
        leaf: &EpicChildRef,
        blocker: &EpicChildRef,
        present: bool,
    ) -> Result<EpicMutation, EpicForgeError> {
        self.check_item(leaf)?;
        if let (
            EpicChildRef::GitHub { repository, .. },
            EpicChildRef::GitHub {
                repository: other, ..
            },
        ) = (leaf, blocker)
            && repository != other
        {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::InvalidInput,
                format!("{blocker} is not in the repository of {leaf}"),
            ));
        }
        self.check_item(blocker)?;
        if present && !self.capabilities.blocking_links {
            // GitHub reports its dependency API as unavailable; GitLab rejects
            // the linked items mutation with a payload error.
            let kind = if self.forge == Forge::GitHub {
                EpicForgeErrorKind::Unavailable
            } else {
                EpicForgeErrorKind::Rejected
            };
            return Err(EpicForgeError::new(kind, leaf.to_string()));
        }
        let blocker = blocker.to_string();
        Ok(self.with_state(|state| {
            let blockers = &mut state
                .items
                .get_mut(&leaf.to_string())
                .expect("checked leaf")
                .blockers;
            if blockers.contains(&blocker) == present {
                EpicMutation::AlreadyInDesiredState
            } else {
                if present {
                    blockers.push(blocker);
                } else {
                    blockers.retain(|existing| existing != &blocker);
                }
                EpicMutation::Applied
            }
        }))
    }

    fn close(&self, epic: &EpicRef) -> Result<EpicMutation, EpicForgeError> {
        if self.read(epic)?.state == ItemState::Closed {
            return Ok(EpicMutation::AlreadyInDesiredState);
        }
        require_closable(&self.children(epic)?)?;
        self.with_state(|state| {
            if let Some(epic) = state.epics.get_mut(&epic.to_string()) {
                epic.state = ItemState::Closed;
            }
        });
        Ok(EpicMutation::Applied)
    }

    fn closer(&self, item: &EpicChildRef) -> Result<Option<ItemCloser>, EpicForgeError> {
        self.check_item(item)?;
        Ok(self.with_state(|state| {
            let item = &state.items[&item.to_string()];
            match item.state {
                ItemState::Open => None,
                ItemState::Closed => Some(item.closer.clone().unwrap_or(ItemCloser::Other)),
            }
        }))
    }
}

const fn next(counter: &mut u64) -> u64 {
    *counter += 1;
    *counter
}

fn not_found(what: &impl std::fmt::Display) -> EpicForgeError {
    EpicForgeError::new(EpicForgeErrorKind::NotFound, what.to_string())
}

impl EpicForge for FakeEpicForge {
    fn capabilities<'a>(
        &'a self,
        project: &'a ForgeProject,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicCapabilities> {
        Box::pin(async move {
            match (&self.forge, project) {
                (Forge::GitHub, ForgeProject::GitHub(_)) => Ok(self.capabilities),
                (Forge::GitLab(_), ForgeProject::GitLab(path)) => {
                    if self.epic_group.is_none()
                        && self.personal_projects.contains(&path.to_string())
                    {
                        Err(EpicForgeError::new(
                            EpicForgeErrorKind::PersonalNamespace,
                            path.to_string(),
                        ))
                    } else {
                        Ok(self.capabilities)
                    }
                }
                _ => Err(wrong_forge(project)),
            }
        })
    }

    fn read_epic<'a>(
        &'a self,
        epic: &'a EpicRef,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, Epic> {
        Box::pin(async move { self.read(epic) })
    }

    fn list_children<'a>(
        &'a self,
        epic: &'a EpicRef,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicChildren> {
        Box::pin(async move { self.children(epic) })
    }

    fn create_epic<'a>(
        &'a self,
        project: &'a ForgeProject,
        title: &'a str,
        body: &'a str,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, Epic> {
        Box::pin(async move { self.create(project, title, body) })
    }

    fn add_child<'a>(
        &'a self,
        epic: &'a EpicRef,
        child: &'a EpicChildRef,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation> {
        Box::pin(async move { self.add_child_now(epic, child) })
    }

    fn add_leaf_blocker<'a>(
        &'a self,
        leaf: &'a EpicChildRef,
        blocker: &'a EpicChildRef,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation> {
        Box::pin(async move { self.set_blocker(leaf, blocker, true) })
    }

    fn remove_leaf_blocker<'a>(
        &'a self,
        leaf: &'a EpicChildRef,
        blocker: &'a EpicChildRef,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation> {
        Box::pin(async move { self.set_blocker(leaf, blocker, false) })
    }

    fn close_epic<'a>(
        &'a self,
        epic: &'a EpicRef,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, EpicMutation> {
        Box::pin(async move { self.close(epic) })
    }

    fn closed_by<'a>(
        &'a self,
        item: &'a EpicChildRef,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> EpicForgeFuture<'a, Option<ItemCloser>> {
        Box::pin(async move { self.closer(item) })
    }
}

fn kind<T: std::fmt::Debug>(result: Result<T, EpicForgeError>) -> EpicForgeErrorKind {
    result.expect_err("the epic operation must fail").kind()
}

/// Run the shared scenario suite against `forge`, which must be seeded with
/// exactly the facts of `world`. The suite changes that state.
///
/// # Panics
/// When any scenario's expectation fails.
pub async fn run_epic_forge_scenarios(forge: &dyn EpicForge, world: &EpicScenarioWorld) {
    read_scenarios(forge, world).await;
    blocker_scenarios(forge, world).await;
    child_scenarios(forge, world).await;
    create_and_close_scenarios(forge, world).await;
    wrong_forge_scenarios(forge, world).await;
}

async fn read_scenarios(forge: &dyn EpicForge, world: &EpicScenarioWorld) {
    let cancel = &NeverCancelled;
    let capabilities = forge
        .capabilities(&world.project, cancel)
        .await
        .expect("capabilities");
    assert!(capabilities.epics && capabilities.blocking_links);
    let epic = forge.read_epic(&world.epic, cancel).await.expect("epic");
    assert_eq!(epic.reference, world.epic);
    assert_eq!(epic.title, world.stored_title(&world.epic_title));
    assert_eq!(epic.state, ItemState::Open);
    let children = forge
        .list_children(&world.epic, cancel)
        .await
        .expect("children");
    assert_eq!(children.nested_epics, []);
    let leaves: Vec<_> = children
        .leaves
        .iter()
        .map(|leaf| (leaf.reference.clone(), leaf.state, leaf.blockers.len()))
        .collect();
    assert_eq!(
        leaves,
        [
            (world.open_leaf.clone(), ItemState::Open, 0),
            (world.other_open_leaf.clone(), ItemState::Open, 0),
            (world.closed_leaf.clone(), ItemState::Closed, 0),
        ]
    );
    let nesting = forge
        .list_children(&world.nesting_epic, cancel)
        .await
        .expect("nesting children");
    assert_eq!(
        nesting.nested_epics,
        std::slice::from_ref(&world.nested_epic)
    );
    assert_eq!(
        kind(forge.close_epic(&world.nesting_epic, cancel).await),
        EpicForgeErrorKind::NestedEpic
    );
    assert_eq!(
        forge
            .closed_by(&world.closed_leaf, cancel)
            .await
            .expect("closer"),
        Some(world.closed_leaf_closer.clone())
    );
    assert_eq!(
        forge
            .closed_by(&world.open_leaf, cancel)
            .await
            .expect("open item"),
        None
    );
}

async fn blocker_scenarios(forge: &dyn EpicForge, world: &EpicScenarioWorld) {
    let cancel = &NeverCancelled;
    let (leaf, blocker) = (&world.open_leaf, &world.other_open_leaf);
    for expected in [EpicMutation::Applied, EpicMutation::AlreadyInDesiredState] {
        assert_eq!(
            forge
                .add_leaf_blocker(leaf, blocker, cancel)
                .await
                .expect("add blocker"),
            expected
        );
    }
    let children = forge
        .list_children(&world.epic, cancel)
        .await
        .expect("children");
    assert_eq!(
        children.leaves[0].blockers,
        [LinkedItem {
            reference: blocker.clone(),
            state: ItemState::Open,
        }]
    );
    for expected in [EpicMutation::Applied, EpicMutation::AlreadyInDesiredState] {
        assert_eq!(
            forge
                .remove_leaf_blocker(leaf, blocker, cancel)
                .await
                .expect("remove blocker"),
            expected
        );
    }
    let children = forge
        .list_children(&world.epic, cancel)
        .await
        .expect("children");
    assert_eq!(children.leaves[0].blockers, []);
}

async fn child_scenarios(forge: &dyn EpicForge, world: &EpicScenarioWorld) {
    let cancel = &NeverCancelled;
    for expected in [EpicMutation::Applied, EpicMutation::AlreadyInDesiredState] {
        assert_eq!(
            forge
                .add_child(&world.epic, &world.detached, cancel)
                .await
                .expect("add child"),
            expected
        );
    }
    let children = forge
        .list_children(&world.epic, cancel)
        .await
        .expect("children");
    assert!(
        children
            .leaves
            .iter()
            .any(|leaf| leaf.reference == world.detached && leaf.state == ItemState::Open)
    );
    assert_eq!(
        kind(
            forge
                .add_child(&world.epic, &world.adopted_leaf, cancel)
                .await
        ),
        EpicForgeErrorKind::ChildOfAnotherEpic
    );
    if let Some(foreign) = &world.foreign_item {
        assert_eq!(
            kind(forge.add_child(&world.epic, foreign, cancel).await),
            EpicForgeErrorKind::InvalidInput
        );
        assert_eq!(
            kind(
                forge
                    .add_leaf_blocker(&world.open_leaf, foreign, cancel)
                    .await
            ),
            EpicForgeErrorKind::InvalidInput
        );
    }
    if let Some(epic) = &world.epic_as_child {
        assert_eq!(
            kind(forge.add_child(&world.epic, epic, cancel).await),
            EpicForgeErrorKind::NestedEpic
        );
    }
    assert_eq!(
        kind(forge.close_epic(&world.epic, cancel).await),
        EpicForgeErrorKind::OpenChildren
    );
    assert_eq!(
        forge
            .read_epic(&world.epic, cancel)
            .await
            .expect("epic")
            .state,
        ItemState::Open
    );
}

async fn create_and_close_scenarios(forge: &dyn EpicForge, world: &EpicScenarioWorld) {
    let cancel = &NeverCancelled;
    let created = forge
        .create_epic(&world.project, "New epic", "Body text", cancel)
        .await
        .expect("create epic");
    assert_eq!(created.title, world.stored_title("New epic"));
    assert_eq!(created.body, "Body text");
    assert_eq!(created.state, ItemState::Open);
    let read = forge
        .read_epic(&created.reference, cancel)
        .await
        .expect("read created epic");
    assert_eq!(read, created);
    assert_eq!(
        forge
            .list_children(&created.reference, cancel)
            .await
            .expect("no children"),
        EpicChildren::default()
    );
    for expected in [EpicMutation::Applied, EpicMutation::AlreadyInDesiredState] {
        assert_eq!(
            forge
                .close_epic(&created.reference, cancel)
                .await
                .expect("close"),
            expected
        );
    }
    assert_eq!(
        forge
            .read_epic(&created.reference, cancel)
            .await
            .expect("closed epic")
            .state,
        ItemState::Closed
    );
}

async fn wrong_forge_scenarios(forge: &dyn EpicForge, world: &EpicScenarioWorld) {
    let cancel = &NeverCancelled;
    let other = match world.forge {
        Forge::GitHub => EpicScenarioWorld::gitlab(),
        Forge::GitLab(_) => EpicScenarioWorld::github(),
    };
    assert_eq!(
        kind(forge.read_epic(&other.epic, cancel).await),
        EpicForgeErrorKind::InvalidInput
    );
    assert_eq!(
        kind(forge.add_child(&world.epic, &other.detached, cancel).await),
        EpicForgeErrorKind::InvalidInput
    );
    assert_eq!(
        kind(
            forge
                .add_leaf_blocker(&world.open_leaf, &other.open_leaf, cancel)
                .await
        ),
        EpicForgeErrorKind::InvalidInput
    );
    assert_eq!(
        kind(forge.closed_by(&other.closed_leaf, cancel).await),
        EpicForgeErrorKind::InvalidInput
    );
    assert_eq!(
        kind(forge.capabilities(&other.project, cancel).await),
        EpicForgeErrorKind::InvalidInput
    );
    assert_eq!(
        kind(forge.create_epic(&other.project, "x", "", cancel).await),
        EpicForgeErrorKind::InvalidInput
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    #[test]
    fn the_fake_passes_the_shared_scenarios_on_both_forges() {
        for world in [EpicScenarioWorld::github(), EpicScenarioWorld::gitlab()] {
            let fake = FakeEpicForge::seeded(&world);
            block_on(run_epic_forge_scenarios(&fake, &world));
        }
    }

    #[test]
    fn only_github_children_block_their_epic() {
        let github = EpicScenarioWorld::github();
        let fake = FakeEpicForge::seeded(&github);
        assert_eq!(
            fake.epic_blocked_by(&github.epic),
            ["o/r#2", "o/r#3", "o/r#4"]
        );
        let gitlab = EpicScenarioWorld::gitlab();
        let fake = FakeEpicForge::seeded(&gitlab);
        block_on(fake.add_child(&gitlab.epic, &gitlab.detached, &NeverCancelled))
            .expect("add child");
        assert_eq!(fake.epic_blocked_by(&gitlab.epic), Vec::<String>::new());
    }

    #[test]
    fn the_fake_reports_unavailable_features_and_personal_namespaces() {
        let world = EpicScenarioWorld::gitlab();
        let ForgeProject::GitLab(project) = &world.project else {
            unreachable!("gitlab world");
        };
        let cancel = &NeverCancelled;
        let fake = FakeEpicForge::seeded(&world).with_personal_project(project);
        assert_eq!(
            kind(block_on(fake.capabilities(&world.project, cancel))),
            EpicForgeErrorKind::PersonalNamespace
        );
        assert_eq!(
            kind(block_on(fake.create_epic(&world.project, "t", "", cancel))),
            EpicForgeErrorKind::PersonalNamespace
        );
        let fake = FakeEpicForge::seeded(&world).with_capabilities(EpicCapabilities {
            epics: false,
            blocking_links: false,
        });
        assert_eq!(
            kind(block_on(fake.create_epic(&world.project, "t", "", cancel))),
            EpicForgeErrorKind::Unavailable
        );
        assert_eq!(
            kind(block_on(fake.add_leaf_blocker(
                &world.open_leaf,
                &world.other_open_leaf,
                cancel
            ))),
            EpicForgeErrorKind::Rejected
        );
        let github = EpicScenarioWorld::github();
        let fake = FakeEpicForge::seeded(&github).with_capabilities(EpicCapabilities {
            epics: true,
            blocking_links: false,
        });
        assert_eq!(
            kind(block_on(fake.add_leaf_blocker(
                &github.open_leaf,
                &github.other_open_leaf,
                cancel
            ))),
            EpicForgeErrorKind::Unavailable
        );
        let fake = FakeEpicForge::seeded(&world);
        let missing = EpicRef::GitLab {
            group: GitLabNamespacePath::parse("g").expect("group"),
            iid: 99,
        };
        assert_eq!(
            kind(block_on(fake.read_epic(&missing, cancel))),
            EpicForgeErrorKind::NotFound
        );
        let missing = EpicChildRef::GitLab {
            project: project.clone(),
            iid: 99,
        };
        assert_eq!(
            kind(block_on(fake.closed_by(&missing, cancel))),
            EpicForgeErrorKind::NotFound
        );
    }
}
