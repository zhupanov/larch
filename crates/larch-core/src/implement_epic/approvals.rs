//! What a PR owes before it may merge (#9197): the pure decision over what
//! a forge binding read of the PR's own base branch.
//!
//! A binding reads every fact below, each up to [`TRIES`] times, and leaves a
//! fact that never read as `None`. The decision then answers
//! [`Requirement::None`], [`Requirement::Lift`] or [`Requirement::Kept`] with
//! the first reason found. A fact it needs that is `None` keeps the PR as
//! `unreadable: <which>`, never as satisfied: a wrong guess merges
//! unreviewed code.
//!
//! The order is the same on both forges. The keep file comes first. Then the
//! PR's own state, the gates that belong to other people (a queue or train,
//! requested changes, threads, required CI, and on GitHub every other branch
//! rule a merge must meet), and conflict. Then whether an approval is still
//! owed at all (the waiting list's `approval_owed`): not owed is `none`. Then
//! what a lift itself needs: the run's right, the cases a lift would spread
//! beyond this branch, and at least one item that owes the approval. Last, a
//! stale base, told only of a PR that nothing else keeps.

use super::ci::{Check, CheckState, RequiredCheck};
use super::forge::{AccessTier, Kept, MergeMethod, Owed, Requirement};

/// How many times a binding tries a read before it counts as unreadable.
pub const TRIES: u32 = 5;

/// How long a binding waits between two tries of a read: the landing's
/// settling poll.
pub const POLL_SECONDS: u64 = 10;

/// `read`, tried up to [`TRIES`] times with `pause` between two tries:
/// `None` when no try read.
pub async fn tried<T, E, R, P>(read: impl FnMut() -> R, pause: impl FnMut() -> P) -> Fact<T>
where
    R: Future<Output = Result<T, E>>,
    P: Future<Output = ()>,
{
    settled(read, pause, |_| Some(()))
        .await
        .map(|(value, _)| value)
}

/// `read`, tried up to [`TRIES`] times, read again while `settle` finds the
/// answer still being worked out.
///
/// `pause` runs between two tries. The answer is the last one read, with
/// what `settle` found in it (`None` when it never settled); `None` when
/// no try read.
pub async fn settled<T, S, E, R, P>(
    mut read: impl FnMut() -> R,
    mut pause: impl FnMut() -> P,
    settle: impl Fn(&T) -> Option<S>,
) -> Option<(T, Fact<S>)>
where
    R: Future<Output = Result<T, E>>,
    P: Future<Output = ()>,
{
    let mut last = None;
    for attempt in 0..TRIES {
        if attempt > 0 {
            pause().await;
        }
        if let Ok(value) = read().await {
            if let Some(found) = settle(&value) {
                return Some((value, Some(found)));
            }
            last = Some(value);
        }
    }
    last.map(|value| (value, None))
}

/// The keep file at the top of a base branch.
pub const KEEP_FILE: &str = ".larch-keep-approvals";

/// GitLab's Maintainer access level, the lowest that may change approval
/// settings.
pub const GITLAB_MAINTAINER: u32 = 40;

/// GitLab's access level for a tier: Reporter 20, Developer 30,
/// Maintainer 40, Owner 50.
#[must_use]
pub const fn gitlab_level(tier: AccessTier) -> u32 {
    match tier {
        AccessTier::None => 0,
        AccessTier::Read => 20,
        AccessTier::Write => 30,
        AccessTier::Maintain => 40,
        AccessTier::Admin => 50,
    }
}

/// A fact as read: `None` when it never read.
pub type Fact<T> = Option<T>;

/// The keep file's reason: its lines with blanks and `#` comments taken out,
/// each trimmed, joined by a space, control characters dropped.
#[must_use]
pub fn keep_reason(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let words: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.chars().filter(|c| !c.is_control()).collect())
        .collect();
    words.join(" ")
}

/// A PR's merge status as the forge worked it out, apart from the gates
/// read on their own (approvals, reviews, threads, CI, a draft).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeStatus {
    /// No conflict, not behind, and no other gate named.
    Clear,
    Conflict,
    /// Behind where the base branch requires it up to date.
    Behind,
    /// Another gate the forge's status names: the status as the forge
    /// spells it.
    Other(String),
}

/// A PR's own state, as read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PrState {
    pub open: bool,
    pub draft: bool,
    pub head: String,
    /// `None` when the forge was still working it out after every try.
    pub merge: Fact<MergeStatus>,
}

/// What kind of GitLab approval rule it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleKind {
    Regular,
    AnyApprover,
    /// Any other type (code owner or report rules), never an item here.
    Other,
}

impl RuleKind {
    /// Parse GitLab's `rule_type`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "regular" => Self::Regular,
            "any_approver" => Self::AnyApprover,
            _ => Self::Other,
        }
    }

    const fn counts(self) -> bool {
        matches!(self, Self::Regular | Self::AnyApprover)
    }
}

/// A GitLab project approval rule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectRule {
    pub name: String,
    pub kind: RuleKind,
    pub required: u32,
    /// The protected branch names it is scoped to, `*` a wildcard; empty
    /// for every branch unless `all_protected`.
    pub branches: Vec<String>,
    pub all_protected: bool,
    pub hidden_groups: bool,
}

impl ProjectRule {
    /// Whether the rule applies to `branch`, as GitLab decides it: a rule
    /// over all protected branches when `branch` is protected; else one
    /// naming no branch everywhere; else one naming a protected branch name
    /// that matches `branch`.
    pub(crate) fn applies(&self, branch: &str, protected: bool) -> bool {
        let scoped = if self.all_protected {
            protected
        } else {
            self.branches.is_empty()
                || self
                    .branches
                    .iter()
                    .any(|name| branch_matches(name, branch))
        };
        self.kind.counts() && self.required > 0 && scoped
    }
}

/// Whether a protected branch name, `*` matching any run of characters,
/// covers `branch`.
#[must_use]
pub fn branch_matches(pattern: &str, branch: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = branch.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// A GitLab protection that matches the base branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Protection {
    pub name: String,
    pub wildcard: bool,
    /// Set on the group, not the project.
    pub inherited: bool,
    pub code_owners: bool,
}

/// A rule of a GitLab MR's approval state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MrRule {
    pub name: String,
    pub kind: RuleKind,
    pub required: u32,
    pub approved: bool,
    pub hidden_groups: bool,
    /// The security policy's report type, for a policy's rule.
    pub policy: Option<String>,
}

/// What a GitLab binding read of a base branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabBranch {
    pub branch: String,
    /// The keep file's reason, `None` inside for no file.
    pub keep: Fact<Option<String>>,
    /// The run's account's access level on the project, inherited counted.
    pub access: Fact<u32>,
    pub protected: Fact<bool>,
    pub rules: Fact<Vec<ProjectRule>>,
    pub protections: Fact<Vec<Protection>>,
    /// A `CODEOWNERS` file at the top, in `docs/` or in `.gitlab/`.
    pub codeowners: Fact<bool>,
    pub approvals_before_merge: Fact<u32>,
    pub merge_trains: Fact<bool>,
}

/// What a GitLab binding read of an MR.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabChange {
    pub pr: PrState,
    /// `approval_rules_overwritten`; `None` is read as set.
    pub overwritten: Option<bool>,
    pub mr_rules: Fact<Vec<MrRule>>,
    pub changes_requested: Fact<bool>,
    pub blocking_threads: Fact<bool>,
    /// The required pipeline's status when it has not succeeded, `missing`
    /// with none, `unresolved` when whose it is cannot be told; `None`
    /// inside when none is required or it succeeded.
    pub pipeline: Fact<Option<String>>,
    /// The waiting list's `approval_owed`.
    pub approval_owed: Fact<bool>,
}

/// GitHub classic branch protection, as read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one of the protection's own settings"
)]
pub struct ClassicProtection {
    pub reviews: u32,
    pub last_push: bool,
    pub code_owners: bool,
    pub enforce_admins: bool,
    /// The run's account is in the protection's bypass list.
    pub bypass: bool,
    pub conversations: bool,
    pub checks: Vec<RequiredCheck>,
    /// A PR must be up to date with the branch before it merges.
    pub strict: bool,
    /// Its other settings a merge must meet (`required_signatures`,
    /// `lock_branch`, `required_linear_history`, `required_deployments`),
    /// each by its API name.
    pub gates: Vec<String>,
}

/// A GitHub ruleset that applies to the base branch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one of the ruleset's own rules"
)]
pub struct Ruleset {
    pub name: String,
    /// It has a `pull_request` rule.
    pub pull_request: bool,
    pub reviews: u32,
    pub code_owners: bool,
    pub conversations: bool,
    pub merge_queue: bool,
    /// The current user may bypass it `always` or for `pull_requests_only`.
    pub can_bypass: bool,
    pub checks: Vec<RequiredCheck>,
    /// Its `required_status_checks` rule wants the PR up to date.
    pub strict: bool,
    /// Its other rules that may gate a merge, each by its type.
    pub gates: Vec<String>,
    /// Its `pull_request` rule's `allowed_merge_methods`: `None` when the
    /// rule names none, so every method is allowed.
    pub merge_methods: Option<Vec<MergeMethod>>,
}

/// What a GitHub binding read of a base branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitHubBranch {
    pub branch: String,
    pub keep: Fact<Option<String>>,
    /// The run's account is an admin of the repository.
    pub admin: Fact<bool>,
    /// `None` inside when the branch has no classic protection.
    pub protection: Fact<Option<ClassicProtection>>,
    pub rulesets: Fact<Vec<Ruleset>>,
    /// The branch has a merge queue, however it is required.
    pub queue: Fact<bool>,
    /// The merge methods a lift's admin merge could use, as the caller
    /// gives them: not a read.
    pub methods: Vec<MergeMethod>,
}

/// What a GitHub binding read of a PR.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitHubChange {
    pub pr: PrState,
    pub changes_requested: Fact<bool>,
    pub open_threads: Fact<bool>,
    pub checks: Fact<Vec<Check>>,
    /// The PR's head is behind its base branch, by the compare. Read only
    /// where the base branch requires a PR up to date.
    pub behind: Fact<bool>,
    pub approval_owed: Fact<bool>,
}

fn got<'a, T>(fact: Option<&'a T>, which: &str) -> Result<&'a T, Kept> {
    fact.ok_or_else(|| Kept::Unreadable(which.to_owned()))
}

fn keep(fact: Option<&Option<String>>) -> Result<(), Kept> {
    got(fact, "keep file")?
        .as_ref()
        .map_or(Ok(()), |reason| Err(Kept::KeepFile(reason.clone())))
}

fn pr_open(pr: &PrState, head: &str) -> Result<(), Kept> {
    if !pr.open {
        return Err(Kept::NotOpen);
    }
    if pr.draft {
        return Err(Kept::Draft);
    }
    if pr.head != head {
        return Err(Kept::HeadMoved(pr.head.clone()));
    }
    Ok(())
}

fn pr_merges(pr: &PrState) -> Result<(), Kept> {
    match got(pr.merge.as_ref(), "merge status")? {
        MergeStatus::Clear | MergeStatus::Behind => Ok(()),
        MergeStatus::Conflict => Err(Kept::Conflict),
        MergeStatus::Other(status) => Err(Kept::MergeStatus(status.clone())),
    }
}

/// A PR behind its base is told last: `kept behind its base` says that nothing
/// else keeps the PR, so an authorized landing may bring the base in.
fn unless_behind(requirement: Requirement, behind: Result<(), Kept>) -> Requirement {
    match (requirement, behind) {
        (Requirement::Lift(_) | Requirement::None, Err(kept)) => Requirement::Kept(kept),
        (requirement, _) => requirement,
    }
}

const fn status_behind(pr: &PrState) -> Result<(), Kept> {
    match pr.merge {
        Some(MergeStatus::Behind) => Err(Kept::Behind),
        _ => Ok(()),
    }
}

fn flag(fact: Fact<bool>, which: &str, kept: Kept) -> Result<(), Kept> {
    if *got(fact.as_ref(), which)? {
        return Err(kept);
    }
    Ok(())
}

fn owed_items(items: Vec<Owed>) -> Result<Requirement, Kept> {
    if items.is_empty() {
        return Err(Kept::Unreadable("what owes the approval".to_owned()));
    }
    Ok(Requirement::Lift(items))
}

/// GitLab's requirement: of `branch` alone, or of the MR `change` at `head`.
#[must_use]
pub fn gitlab(branch: &GitLabBranch, change: Option<(&GitLabChange, &str)>) -> Requirement {
    let behind = change.map_or(Ok(()), |(change, _)| status_behind(&change.pr));
    unless_behind(
        gitlab_decide(branch, change).unwrap_or_else(Requirement::Kept),
        behind,
    )
}

fn gitlab_decide(
    branch: &GitLabBranch,
    change: Option<(&GitLabChange, &str)>,
) -> Result<Requirement, Kept> {
    keep(branch.keep.as_ref())?;
    if let Some((change, head)) = change {
        pr_open(&change.pr, head)?;
    }
    flag(branch.merge_trains, "merge trains", Kept::MergeTrains)?;
    if let Some((change, _)) = change {
        flag(
            change.changes_requested,
            "changes requested",
            Kept::ChangesRequested,
        )?;
        flag(change.blocking_threads, "threads", Kept::UnresolvedThreads)?;
        if let Some(status) = got(change.pipeline.as_ref(), "pipeline")? {
            return Err(Kept::RequiredPipeline(status.clone()));
        }
        pr_merges(&change.pr)?;
    }
    let mr_rules = match change {
        Some((change, _)) => {
            if !*got(change.approval_owed.as_ref(), "approvals")? {
                return Ok(Requirement::None);
            }
            let rules = got(change.mr_rules.as_ref(), "MR approval state")?;
            if let Some(rule) = rules
                .iter()
                .find(|rule| rule.policy.is_some() && rule.required > 0 && !rule.approved)
            {
                return Err(Kept::SecurityPolicy {
                    name: rule.name.clone(),
                    kind: rule.policy.clone().unwrap_or_default(),
                });
            }
            change.overwritten.unwrap_or(true).then_some(rules)
        }
        None => None,
    };
    let items = gitlab_owed(branch, mr_rules)?;
    if change.is_none() && items.is_empty() {
        return Ok(Requirement::None);
    }
    let access = *got(branch.access.as_ref(), "access")?;
    if access < GITLAB_MAINTAINER {
        return Err(Kept::BelowMaintain(access));
    }
    owed_items(items)
}

/// What owes the approval on GitLab, in rule 4's order; the MR's own rules
/// stand in for the project's when `mr_rules` is given.
fn gitlab_owed(branch: &GitLabBranch, mr_rules: Option<&Vec<MrRule>>) -> Result<Vec<Owed>, Kept> {
    let mut items = Vec::new();
    let rules = got(branch.rules.as_ref(), "approval rules")?;
    if mr_rules.is_none() {
        let protected = *got(branch.protected.as_ref(), "protected branches")?;
        for rule in rules
            .iter()
            .filter(|rule| rule.applies(&branch.branch, protected))
        {
            if rule.hidden_groups {
                return Err(Kept::HiddenGroups(rule.name.clone()));
            }
            items.push(Owed::Rule {
                name: rule.name.clone(),
                required: rule.required,
            });
        }
    }
    let protections = got(branch.protections.as_ref(), "protected branches")?;
    let owners: Vec<&Protection> = protections
        .iter()
        .filter(|protection| protection.code_owners)
        .collect();
    if !owners.is_empty() && *got(branch.codeowners.as_ref(), "code owners")? {
        for protection in &owners {
            if protection.wildcard {
                return Err(Kept::WildcardCodeOwners(protection.name.clone()));
            }
            if protection.inherited {
                return Err(Kept::GroupCodeOwners(protection.name.clone()));
            }
        }
        items.push(Owed::CodeOwners {
            branch: branch.branch.clone(),
        });
    }
    match mr_rules {
        None => {
            if !rules.iter().any(|rule| rule.kind == RuleKind::AnyApprover) {
                let required = *got(
                    branch.approvals_before_merge.as_ref(),
                    "approvals before merge",
                )?;
                if required > 0 {
                    items.push(Owed::ApprovalsBeforeMerge(required));
                }
            }
        }
        Some(mr_rules) => {
            for rule in mr_rules.iter().filter(|rule| {
                rule.kind.counts() && rule.policy.is_none() && rule.required > 0 && !rule.approved
            }) {
                if rule.hidden_groups {
                    return Err(Kept::HiddenGroupsMr(rule.name.clone()));
                }
                items.push(Owed::MrRule {
                    name: rule.name.clone(),
                    required: rule.required,
                });
            }
        }
    }
    Ok(items)
}

/// GitHub's requirement: of `branch` alone, or of the PR `change` at `head`.
#[must_use]
pub fn github(branch: &GitHubBranch, change: Option<(&GitHubChange, &str)>) -> Requirement {
    let behind = change.map_or(Ok(()), |(change, _)| github_behind(branch, change));
    unless_behind(
        github_decide(branch, change).unwrap_or_else(Requirement::Kept),
        behind,
    )
}

fn github_decide(
    branch: &GitHubBranch,
    change: Option<(&GitHubChange, &str)>,
) -> Result<Requirement, Kept> {
    keep(branch.keep.as_ref())?;
    if let Some((change, head)) = change {
        pr_open(&change.pr, head)?;
    }
    let protection = got(branch.protection.as_ref(), "branch protection")?.as_ref();
    let rulesets = got(branch.rulesets.as_ref(), "rulesets")?;
    if rulesets.iter().any(|ruleset| ruleset.merge_queue) {
        return Err(Kept::MergeQueue);
    }
    flag(branch.queue, "merge queue", Kept::MergeQueue)?;
    github_rules(branch, protection, rulesets)?;
    if let Some((change, _)) = change {
        github_gates(protection, rulesets, change)?;
        if !*got(change.approval_owed.as_ref(), "approvals")? {
            return Ok(Requirement::None);
        }
    }
    let items = github_owed(&branch.branch, protection, rulesets);
    if change.is_none() && items.is_empty() {
        return Ok(Requirement::None);
    }
    let admin = *got(branch.admin.as_ref(), "permission")?;
    if let Some(protection) = protection
        && !protection.bypass
        && (!admin || protection.enforce_admins)
    {
        let why = if admin {
            "admins enforced"
        } else {
            "not an admin"
        };
        return Err(Kept::NoBypass(why.to_owned()));
    }
    if let Some(ruleset) = rulesets.iter().find(|ruleset| !ruleset.can_bypass) {
        return Err(Kept::NoBypass(format!(
            "ruleset {} allows no bypass",
            ruleset.name
        )));
    }
    owed_items(items)
}

/// GitHub's linear history rule, by its name in protection and rulesets.
pub const LINEAR_HISTORY: &str = "required_linear_history";

/// A ruleset's limit on merge methods, by its parameter's name.
pub const ALLOWED_MERGE_METHODS: &str = "allowed_merge_methods";

/// The base branch's rules GitHub enforces at a merge that nothing else
/// reads: a lift's admin merge would carry the PR past them. Linear history
/// counts only where the admin merge could use a merge commit, and a
/// ruleset's allowed merge methods only where it could use a method they
/// leave out.
fn github_rules(
    branch: &GitHubBranch,
    protection: Option<&ClassicProtection>,
    rulesets: &[Ruleset],
) -> Result<(), Kept> {
    let protected = protection.into_iter().flat_map(|protection| {
        protection.gates.iter().map(|rule| {
            let kept = Kept::ProtectionRule {
                branch: branch.branch.clone(),
                rule: rule.clone(),
            };
            (rule, kept)
        })
    });
    let ruled = rulesets.iter().flat_map(|ruleset| {
        ruleset.gates.iter().map(|rule| {
            let kept = Kept::RulesetRule {
                name: ruleset.name.clone(),
                rule: rule.clone(),
            };
            (rule, kept)
        })
    });
    for (rule, kept) in protected.chain(ruled) {
        if rule != LINEAR_HISTORY || branch.methods.contains(&MergeMethod::Merge) {
            return Err(kept);
        }
    }
    let limited = rulesets.iter().find(|ruleset| {
        ruleset.merge_methods.as_ref().is_some_and(|allowed| {
            branch
                .methods
                .iter()
                .any(|method| !allowed.contains(method))
        })
    });
    if let Some(ruleset) = limited {
        return Err(Kept::RulesetRule {
            name: ruleset.name.clone(),
            rule: ALLOWED_MERGE_METHODS.to_owned(),
        });
    }
    Ok(())
}

/// The gates of a GitHub PR that belong to other people.
fn github_gates(
    protection: Option<&ClassicProtection>,
    rulesets: &[Ruleset],
    change: &GitHubChange,
) -> Result<(), Kept> {
    flag(
        change.changes_requested,
        "review decision",
        Kept::ChangesRequested,
    )?;
    let conversations = protection.is_some_and(|protection| protection.conversations)
        || rulesets.iter().any(|ruleset| ruleset.conversations);
    if conversations {
        flag(
            change.open_threads,
            "threads",
            Kept::UnresolvedConversations,
        )?;
    }
    let required: Vec<&RequiredCheck> = protection
        .map_or(&[][..], |protection| protection.checks.as_slice())
        .iter()
        .chain(rulesets.iter().flat_map(|ruleset| &ruleset.checks))
        .collect();
    if !required.is_empty() {
        let checks = got(change.checks.as_ref(), "checks")?;
        for rule in required {
            let state = required_state(checks, rule);
            if state != "success" {
                return Err(Kept::RequiredCheck {
                    name: rule.to_string(),
                    state: state.to_owned(),
                });
            }
        }
    }
    pr_merges(&change.pr)
}

/// Whether the PR is behind a base branch that requires it up to date.
fn github_behind(branch: &GitHubBranch, change: &GitHubChange) -> Result<(), Kept> {
    let strict = branch
        .protection
        .iter()
        .flatten()
        .any(|protection| protection.strict)
        || branch
            .rulesets
            .iter()
            .flatten()
            .any(|ruleset| ruleset.strict);
    if strict {
        flag(change.behind, "compare", Kept::Behind)?;
    }
    status_behind(&change.pr)
}

/// A required check's state at the head: `success`, `pending`, `failed`,
/// or `missing`. Any failed run of it from a producer it takes fails it.
fn required_state(checks: &[Check], rule: &RequiredCheck) -> &'static str {
    let mut runs = checks.iter().filter(|check| rule.takes(check)).peekable();
    if runs.peek().is_none() {
        return "missing";
    }
    let mut state = "success";
    for run in runs {
        match run.state {
            CheckState::Done(conclusion) if conclusion.passed() => {}
            CheckState::Done(_) => return "failed",
            _ => state = "pending",
        }
    }
    state
}

/// What owes the approval on GitHub, in rule 7's order.
fn github_owed(
    branch: &str,
    protection: Option<&ClassicProtection>,
    rulesets: &[Ruleset],
) -> Vec<Owed> {
    let mut items = Vec::new();
    if let Some(protection) = protection {
        if protection.reviews > 0 {
            items.push(Owed::Protection {
                branch: branch.to_owned(),
                reviews: protection.reviews,
                last_push: protection.last_push,
            });
        }
        if protection.code_owners {
            items.push(Owed::CodeOwners {
                branch: branch.to_owned(),
            });
        }
    }
    for ruleset in rulesets.iter().filter(|ruleset| ruleset.pull_request) {
        if ruleset.reviews > 0 {
            items.push(Owed::RulesetReviews {
                name: ruleset.name.clone(),
                reviews: ruleset.reviews,
            });
        }
        if ruleset.code_owners {
            items.push(Owed::RulesetCodeOwners {
                name: ruleset.name.clone(),
            });
        }
    }
    items
}

#[cfg(test)]
mod tests;
