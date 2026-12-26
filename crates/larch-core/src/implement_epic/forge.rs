//! The forge-neutral interface `/implement-epic` runs through.
//!
//! Every forge operation of a run (issues, epics, comments, PRs, CI, merges)
//! goes through [`RunForge`], never through `gh` or `glab`. The CLI binds it
//! to GitHub or GitLab from the epic's reference; tests bind it to a fake with
//! either forge's semantics. References are text: `owner/repo#n` for a GitHub
//! issue or PR, `group/project#iid` for a GitLab issue, `group/project!iid`
//! for a GitLab merge request, `group&iid` for a GitLab epic.

pub use super::ci::{ChangedFile, Check};
pub use super::landing::Change;
pub use super::ops::ChildStatus;
pub use super::settings::MergeMethod;
use super::{
    ci_absence::{Evidence, Unshown},
    identity::ObjectSource,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    future::Future,
    pin::Pin,
    sync::OnceLock,
};

/// Which forge's semantics apply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ForgeKind {
    GitHub,
    GitLab,
}

impl ForgeKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
        }
    }
}

/// Why a forge operation failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureKind {
    /// The run lacks a right it needs: the run stops with `denied`.
    Denied,
    NotFound,
    /// The item is there, and something it names, such as a PR's target
    /// branch, is not found: no evidence that the item is gone (#9788).
    RelatedNotFound,
    /// The forge refused the change as it stands.
    Rejected,
    /// The item changed since it was read.
    Conflict,
    /// The request may need asking again.
    Timeout,
    /// The forge refused to add a child because the epic is at its limit of
    /// children (GitHub's 100 sub-issues). GitLab never returns it.
    ChildLimit,
    /// The forge refused to add a child because the issue already has
    /// another parent (GitHub's one parent per sub-issue). GitLab never
    /// returns it.
    OtherParent,
    /// The forge refused to retry a job because the run that holds it is
    /// still going (GitHub's 403 "already running"): ask again once the run
    /// has finished. GitLab never returns it.
    StillRunning,
    Other,
}

/// A secret-free forge failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Failure {
    pub kind: FailureKind,
    pub detail: String,
}

impl Failure {
    #[must_use]
    pub fn new(kind: FailureKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: crate::redact(&detail.into()).text().to_owned(),
        }
    }

    /// The failure of a read made for an item that was itself read.
    #[must_use]
    pub fn of_related(self) -> Self {
        let kind = match self.kind {
            FailureKind::NotFound => FailureKind::RelatedNotFound,
            kind => kind,
        };
        Self { kind, ..self }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            FailureKind::Denied => "denied",
            FailureKind::NotFound | FailureKind::RelatedNotFound => "not found",
            FailureKind::Rejected => "rejected",
            FailureKind::Conflict => "conflict",
            FailureKind::Timeout => "timeout",
            FailureKind::ChildLimit => "child limit",
            FailureKind::OtherParent => "another parent",
            FailureKind::StillRunning => "still running",
            FailureKind::Other => "failed",
        };
        write!(
            formatter,
            "{kind}: {}",
            self.detail.replace(['\r', '\n'], " ")
        )
    }
}

impl std::error::Error for Failure {}

/// A boxed forge future.
pub type RunFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Failure>> + Send + 'a>>;

/// An epic as read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpicView {
    pub reference: String,
    pub title: String,
    pub body: String,
    pub open: bool,
    pub url: String,
}

/// A forge account: its stable id and its login (GitLab's username).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Account {
    pub id: String,
    pub login: String,
}

/// Whether `text` can be a GitHub login in a request's path. A comment whose
/// account is gone has none.
#[must_use]
pub fn is_github_login(text: &str) -> bool {
    !text.is_empty() && !text.contains(['/', '?', '#', '%'])
}

/// An item of a filing destination, such as an earlier audit: a repository's
/// issue on GitHub, a group's epic on GitLab.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuditItem {
    pub reference: String,
    pub title: String,
    pub open: bool,
    pub url: String,
    pub body: String,
    /// `None` for a deleted account.
    pub author: Option<Account>,
}

/// One page of a destination's items.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AuditPage {
    pub items: Vec<AuditItem>,
    /// Where the next page starts; `None` after the last page. It is set by
    /// the forge's page, before any item was dropped from it.
    pub next: Option<String>,
}

/// A user's access tier on a project, ordered from none to admin.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum AccessTier {
    None,
    Read,
    Write,
    Maintain,
    Admin,
}

/// A PR's size in lines.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChangeSize {
    pub additions: u64,
    pub deletions: u64,
}

/// What an issue came to, as the forge reports it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resolution {
    /// Closed as completed, or open with a Done status.
    Completed,
    /// Closed as won't-do.
    NotPlanned,
    Duplicate,
    /// Closed with any other status.
    Other,
}

/// An issue as read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Issue {
    pub reference: String,
    pub title: String,
    pub body: String,
    pub open: bool,
    /// To do or In progress while open; `None` for any other open status.
    pub status: Option<ChildStatus>,
    pub labels: Vec<String>,
    pub url: String,
    /// The author as the forge names it; `None` for a deleted account.
    pub author: Option<Account>,
    /// How a closed issue was closed, or `Completed` for an open one with a
    /// Done status; `None` for any other open issue, and for a closed one
    /// whose close the forge does not describe.
    pub resolution: Option<Resolution>,
}

/// Whose child an issue is, asked of one epic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Parent {
    /// It has no parent.
    None,
    /// The epic asked about.
    This,
    /// Another one.
    Other,
}

/// Who last edited an issue's body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LastEditor {
    /// The forge says the body was never edited.
    Never,
    Account(Account),
    /// It was edited, and the forge names no account.
    Unnamed,
}

/// An issue's body with who stands behind it, all from one answer, so the
/// editor is the editor of exactly this text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssueText {
    pub body: String,
    /// `None` for a deleted account.
    pub author: Option<Account>,
    pub editor: LastEditor,
}

/// A comment as read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comment {
    pub id: String,
    pub author: String,
    /// The author's stable id ([`Account::id`]), since a login can change
    /// hands; empty where the forge names no account.
    pub author_id: String,
    /// Whether the author is known to have write access. The GitLab binding
    /// reads it: Developer access on a project, the run's own account on an
    /// epic. The GitHub binding says false for every comment, since an
    /// author's association is no proof of write access:
    /// [`super::authority::check_writers`] reads it for those that count.
    pub trusted: bool,
    pub body: String,
    /// When it was written, as the forge gives it; empty where it gives none
    /// (a GitLab epic's note).
    pub created_at: String,
    /// The forge's own note of an event, not a person's comment (GitLab's
    /// `system`). The bindings leave these out of `comments`; a reader of a
    /// comment list skips any that carries it.
    pub system: bool,
}

/// A PR's or MR's state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChangeState {
    Open,
    Merged,
    Closed,
}

/// What kind of review a change still owes. Only [`ReviewKind::Approval`]
/// can ever be settled by an approval; a thread or requested changes are the
/// change's own business.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReviewKind {
    /// An approval is owed.
    Approval,
    /// A review thread or discussion is unresolved.
    Thread,
    /// A reviewer requested changes.
    Changes,
    /// Any other blocking rule.
    Other,
}

/// The review a change still owes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Review {
    pub kind: ReviewKind,
    /// The printed reason, the same text protocol 1 prints.
    pub why: String,
    /// GitLab's `approvals_left`, where the forge gives it.
    pub approvals_left: Option<u32>,
}

impl Review {
    #[must_use]
    pub fn new(kind: ReviewKind, why: impl Into<String>) -> Self {
        Self {
            kind,
            why: why.into(),
            approvals_left: None,
        }
    }
}

/// Whether the forge would merge a change now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Mergeability {
    Clean,
    /// The head does not contain the base tip.
    Behind,
    Conflict,
    /// Branch protection or rules want a review, a code owner, or resolved
    /// conversations, or changes were requested.
    ReviewRequired(Review),
    /// Still computing, or CI not finished.
    Pending,
}

/// A PR or MR as read.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // mirrors the forge's change flags
pub struct ChangeRequest {
    pub reference: String,
    pub state: ChangeState,
    pub head: String,
    /// The source branch, in `source_project`.
    pub branch: String,
    pub base: String,
    /// The base commit the forge recorded for the change's diff.
    pub base_commit: Option<String>,
    pub draft: bool,
    pub merge_commit: Option<String>,
    /// The commit a GitLab squash made; `None` with no squash and on GitHub.
    pub squash_commit: Option<String>,
    pub url: String,
    /// The forge's global id of the change, the form that names it as an
    /// issue's closer: GitLab's `gid://gitlab/MergeRequest/<id>`; `None` on
    /// GitHub, whose closer is the change's `url`.
    pub global_id: Option<String>,
    pub mergeable: Mergeability,
    /// The head lacks the target's tip and the forge does not insist on it: it
    /// would merge the result untested (section 6, The landing's course, stale base). A
    /// `Behind` the forge reports itself, as GitLab's `need_rebase`, leaves
    /// it false. An owed approval does not hide it.
    pub stale_base: bool,
    /// The open change's head lacks the target's tip, whatever `mergeable`
    /// says first: an owed approval hides no stale base. A comparison that
    /// can't be read fails the change's read.
    pub behind: bool,
    /// The base branch merges through a GitHub merge queue. Always false on
    /// GitLab: larch reads no merge train there and never enqueues. It brings
    /// the target in itself, waits for CI on that head and merges it directly.
    pub queue: bool,
    /// The merge base of the head and its target, when the forge reports it.
    pub merge_base: Option<String>,
    /// The head the forge reported `merge_base` for: GitHub's compare of
    /// the target with `head`, GitLab's `diff_refs.head_sha`, which can lag a
    /// push. A merge base for another head than `head` is not this head's.
    pub merge_base_head: Option<String>,
    /// The title, as written.
    pub title: String,
    /// The description, as written; empty for none.
    pub description: String,
    /// The change's own squash flag (GitLab `squash`); `None` on GitHub.
    pub squash: Option<bool>,
    /// Whether the forge would squash it on merge (GitLab
    /// `squash_on_merge`, where the version gives it); `None` on GitHub.
    pub squash_on_merge: Option<bool>,
    /// The forge is still working out the merge status (GitLab `checking`,
    /// `unchecked`, `preparing`, `approvals_syncing`), or is carrying out a
    /// merge (a `locked` MR).
    pub checking: bool,
    /// The forge's merge status still says it is a draft (GitLab
    /// `draft_status`), which can lag a mark-ready.
    pub not_ready: bool,
    /// The path of the project the branch lives in (`owner/repo` or
    /// `group/subgroup/project`); `None` when the forge cannot name it, as
    /// for a deleted fork.
    pub source_project: Option<String>,
}

/// What a merge or enqueue did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeResult {
    /// Merged as `commit`; `squash_commit` when the forge squashed it.
    Merged {
        commit: String,
        squash_commit: Option<String>,
    },
    /// Merged, but at this other head: the caller reports it.
    MergedElsewhere(String),
    /// The answer leaves open whether the forge took the request.
    /// [`super::landing::settle_merge`] reads the change again; what is left
    /// after it is never sent again at once.
    Unknown(String),
    /// Refused for certain, with no conflict or owed review shown: read the
    /// change again and retry.
    Refused(String),
    /// The method is not allowed: try the next one.
    MethodNotAllowed,
    /// The head moved before the merge.
    HeadMoved,
    ReviewRequired(Review),
    Conflict(String),
    /// The PR joined the merge queue; the caller waits for its merge.
    Queued,
    /// The queue removed the PR: its checks failed.
    QueueRed(String),
}

/// What a non-rewriting branch update did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateResult {
    Updated(String),
    /// The forge offers no non-rewriting update here.
    Unavailable,
    /// The forge asked to try again.
    Timeout,
    Conflict,
    /// Refused: the change's branch is not at the head given but at this one,
    /// read from the branch's own ref. The change's record may lag behind it.
    HeadMoved(String),
    /// Refused for a reason that ends the landing.
    Refused(String),
}

/// What a GitLab rebase did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RebaseResult {
    /// The head already contains the target's tip; nothing was sent.
    Current(String),
    /// The rebase moved the head here.
    Rebased(String),
    /// GitLab reported this merge error.
    Failed(String),
    /// The wait ran out; the text says how.
    Timeout(String),
    /// The forge offers no rebase.
    Unavailable,
}

/// How a rebase is waited for: a read every `poll_seconds`, up to
/// `limit_seconds`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RebaseWait {
    pub poll_seconds: u64,
    pub limit_seconds: u64,
}

impl RebaseWait {
    /// Protocol 1's wait: 5 s, 24 times.
    pub const PROTOCOL_1: Self = Self {
        poll_seconds: 5,
        limit_seconds: 120,
    };
    /// Protocol 2's wait: 10 s, up to 300 s.
    pub const PROTOCOL_2: Self = Self {
        poll_seconds: 10,
        limit_seconds: 300,
    };

    /// The number of reads: at least one; a zero poll reads `limit` times.
    #[must_use]
    pub fn polls(self) -> u64 {
        self.limit_seconds
            .checked_div(self.poll_seconds)
            .unwrap_or(self.limit_seconds)
            .max(1)
    }
}

/// A change's approvals, where the forge gives them. GitLab's approvals
/// endpoint is a paid feature: without it, both are `None`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Approvals {
    pub left: Option<u32>,
    pub approved: Option<bool>,
}

/// One thing that owes a PR an approval on its base branch: an item of a
/// `lift` line (#9197).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Owed {
    /// A GitLab project approval rule: `rule <name> (<n>)`.
    Rule { name: String, required: u32 },
    /// Code owners on the base branch: `code owners on <branch>`.
    CodeOwners { branch: String },
    /// GitLab's legacy `approvals_before_merge`: `approvals before merge (<n>)`.
    ApprovalsBeforeMerge(u32),
    /// A GitLab MR's own rule: `MR rule <name> (<n>)`.
    MrRule { name: String, required: u32 },
    /// GitHub classic protection's reviews:
    /// `protection on <branch>: <n> approving review(s)`.
    Protection {
        branch: String,
        reviews: u32,
        last_push: bool,
    },
    /// A GitHub ruleset's reviews: `ruleset <name>: <n> approving review(s)`.
    RulesetReviews { name: String, reviews: u32 },
    /// A GitHub ruleset's code owners: `ruleset <name>: code owners`.
    RulesetCodeOwners { name: String },
}

impl fmt::Display for Owed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rule { name, required } => write!(formatter, "rule {name} ({required})"),
            Self::CodeOwners { branch } => write!(formatter, "code owners on {branch}"),
            Self::ApprovalsBeforeMerge(required) => {
                write!(formatter, "approvals before merge ({required})")
            }
            Self::MrRule { name, required } => write!(formatter, "MR rule {name} ({required})"),
            Self::Protection {
                branch,
                reviews,
                last_push,
            } => {
                write!(
                    formatter,
                    "protection on {branch}: {reviews} approving review(s)"
                )?;
                if *last_push {
                    formatter.write_str(", last push approval")?;
                }
                Ok(())
            }
            Self::RulesetReviews { name, reviews } => {
                write!(formatter, "ruleset {name}: {reviews} approving review(s)")
            }
            Self::RulesetCodeOwners { name } => write!(formatter, "ruleset {name}: code owners"),
        }
    }
}

/// Why a PR must wait for a person: the reason of a `kept` line (#9197).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Kept {
    /// The base branch's `.larch-keep-approvals`, with its reason.
    KeepFile(String),
    /// The PR is merged or closed.
    NotOpen,
    /// The PR is not marked ready.
    Draft,
    /// The PR's head is not the one asked about; the head it has.
    HeadMoved(String),
    Conflict,
    /// The PR is behind where its base branch requires it up to date.
    Behind,
    /// The forge's merge status names another gate: the status.
    MergeStatus(String),
    /// The run's GitLab account is below the Maintain tier.
    BelowMaintain(u32),
    /// A GitLab security policy's MR rule is still owed: its name and type.
    SecurityPolicy {
        name: String,
        kind: String,
    },
    HiddenGroups(String),
    HiddenGroupsMr(String),
    WildcardCodeOwners(String),
    GroupCodeOwners(String),
    MergeTrains,
    MergeQueue,
    /// The run's GitHub account can't bypass what the lift needs.
    NoBypass(String),
    /// A GitHub classic protection setting a merge must meet that nothing
    /// else reads: the branch and the setting's API name.
    ProtectionRule {
        branch: String,
        rule: String,
    },
    /// A GitHub ruleset's rule a merge must meet that nothing else reads:
    /// the ruleset's name and the rule's type.
    RulesetRule {
        name: String,
        rule: String,
    },
    ChangesRequested,
    /// GitLab's unresolved threads.
    UnresolvedThreads,
    /// GitHub's unresolved conversations.
    UnresolvedConversations,
    /// GitLab's required pipeline, not succeeded: its status, `missing` with
    /// none, or `unresolved` when whose it is cannot be told.
    RequiredPipeline(String),
    /// A GitHub required check at the head: its name and state.
    RequiredCheck {
        name: String,
        state: String,
    },
    /// A read that failed its tries, or answered nothing usable.
    Unreadable(String),
    /// A GitLab approval lift's state file not marked restored that no live
    /// lift holds (#9198): its path.
    LeftLifted(String),
}

impl fmt::Display for Kept {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeepFile(reason) => write!(formatter, ".larch-keep-approvals: {reason}"),
            Self::NotOpen => formatter.write_str("not open"),
            Self::Draft => formatter.write_str("not ready"),
            Self::HeadMoved(head) => write!(formatter, "head moved to {head}"),
            Self::Conflict => formatter.write_str("conflict"),
            Self::Behind => formatter.write_str("behind its base"),
            Self::MergeStatus(status) => write!(formatter, "merge status {status}"),
            Self::BelowMaintain(access) => {
                write!(formatter, "below the Maintain tier (access {access})")
            }
            Self::SecurityPolicy { name, kind } => {
                write!(formatter, "a security policy's rule: {name} ({kind})")
            }
            Self::HiddenGroups(name) => write!(formatter, "hidden groups in rule {name}"),
            Self::HiddenGroupsMr(name) => write!(formatter, "hidden groups in MR rule {name}"),
            Self::WildcardCodeOwners(name) => {
                write!(formatter, "code owners on a wildcard protection: {name}")
            }
            Self::GroupCodeOwners(name) => write!(
                formatter,
                "code owners on a protection inherited from the group: {name}"
            ),
            Self::MergeTrains => formatter.write_str("merge trains"),
            Self::MergeQueue => formatter.write_str("merge queue required"),
            Self::NoBypass(why) => write!(formatter, "no bypass right: {why}"),
            Self::ProtectionRule { branch, rule } => {
                write!(formatter, "protection on {branch}: {rule}")
            }
            Self::RulesetRule { name, rule } => write!(formatter, "ruleset {name}: {rule}"),
            Self::ChangesRequested => formatter.write_str("changes requested"),
            Self::UnresolvedThreads => formatter.write_str("unresolved threads"),
            Self::UnresolvedConversations => formatter.write_str("unresolved conversations"),
            Self::RequiredPipeline(status) => write!(formatter, "required pipeline {status}"),
            Self::RequiredCheck { name, state } => {
                write!(formatter, "required check {name} {state}")
            }
            Self::Unreadable(which) => write!(formatter, "unreadable: {which}"),
            Self::LeftLifted(file) => write!(formatter, "left lifted by an earlier run: {file}"),
        }
    }
}

/// What an approval requirement is read of (#9197).
///
/// `methods` are the merge methods a lift's admin merge could use for it
/// ([`super::landing::admin_merge_method`]): on GitHub they decide whether
/// linear history and a ruleset's allowed merge methods keep the PR, since
/// a lift's admin merge passes both. GitLab does not read them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalTarget<'a> {
    /// A PR, at the head it must have.
    Change {
        change: &'a str,
        head: &'a str,
        methods: &'a [MergeMethod],
    },
    /// A project's branch with no PR yet: only the branch's reads are made.
    Branch {
        project: &'a str,
        branch: &'a str,
        methods: &'a [MergeMethod],
    },
}

/// What a PR, or a branch with no PR yet, owes before it may merge (#9197):
/// nothing; an approval alone, with what owes it; or a person's wait.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Requirement {
    None,
    /// An approval is the single thing left: what owes it, never empty.
    Lift(Vec<Owed>),
    Kept(Kept),
}

impl fmt::Display for Requirement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => formatter.write_str("none"),
            Self::Lift(owed) => {
                formatter.write_str("lift ")?;
                for (index, item) in owed.iter().enumerate() {
                    if index > 0 {
                        formatter.write_str("; ")?;
                    }
                    write!(formatter, "{item}")?;
                }
                Ok(())
            }
            Self::Kept(why) => write!(formatter, "kept {why}"),
        }
    }
}

/// One GitLab approval setting a lift may change (#9198), read whole.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalSetting {
    /// As the notes and report lines name it, and as a `lift` item names
    /// it: `rule <name>`, `code owners on <branch>`, `approvals before
    /// merge`, `MR rule <name>`.
    pub name: String,
    /// The one field a lift writes: approvals required, or whether code
    /// owners must approve (`true`, `false`).
    pub value: String,
    /// The value that lifts it: `0` or `false`.
    pub lifted: String,
    /// The setting's other fields, read whole, so a restore sees what a
    /// person changed meanwhile (`differs`).
    pub rest: String,
    /// The protected branches it covers; empty covers every branch.
    pub branches: Vec<String>,
    /// One of the MR's own rules, read only with the MR.
    pub mr_rule: bool,
    /// An MR rule the MR has already satisfied: never written.
    pub satisfied: bool,
}

/// One GitLab MR of a project, with its auto-merge (#9198).
#[derive(Clone, Debug, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors GitLab's merge request flags"
)]
pub struct AutoMerge {
    pub iid: u64,
    pub state: ChangeState,
    /// Its target branch.
    pub target: String,
    pub head: String,
    /// Whether auto-merge is set (`merge_when_pipeline_succeeds`).
    pub set: bool,
    /// Who set it.
    pub merge_user: String,
    /// GitLab's `merge_after` strategy, as GitLab spells it.
    pub strategy: String,
    pub squash: bool,
    pub should_remove_source_branch: bool,
    pub force_remove_source_branch: bool,
}

/// One write of an approval setting's field.
#[derive(Clone, Copy)]
pub struct ApprovalWrite<'a> {
    /// The setting's name ([`ApprovalSetting::name`]).
    pub name: &'a str,
    pub value: &'a str,
    /// Whether a stop signal has come. It is asked just before the write is
    /// sent, after any read the write needs: once it says so, nothing is sent
    /// and the write fails.
    pub stopped: &'a (dyn Fn() -> bool + Sync),
}

/// The GitLab-only primitives behind an approval lift (#9198).
///
/// A refused call's [`FailureKind`] is [`FailureKind::Denied`] for a 401 or 403 and
/// [`FailureKind::Rejected`] for a 405 or 406; any other kind is an unclear
/// answer.
pub trait ApprovalLift: Send + Sync {
    /// The host and GitLab's numeric id of the change's project.
    fn project_key<'a>(&'a self, change: &'a str) -> RunFuture<'a, (String, u64)>;
    /// Every approval setting of the change's project, and the change's own
    /// rules, each read whole.
    fn approval_settings<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<ApprovalSetting>>;
    /// Write one setting's field, sending that one field.
    fn write_approval<'a>(&'a self, change: &'a str, write: ApprovalWrite<'a>)
    -> RunFuture<'a, ()>;
    /// The project's open MRs set to auto-merge, the change itself left out.
    fn auto_merging<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<AutoMerge>>;
    /// One MR of the change's project, by iid.
    fn read_auto_merge<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, AutoMerge>;
    fn cancel_auto_merge<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, ()>;
    /// Set auto-merge again as the run's account, at the recorded head with
    /// the recorded options; GitLab merges an MR that is already due.
    fn set_auto_merge<'a>(&'a self, change: &'a str, paused: &'a AutoMerge) -> RunFuture<'a, ()>;
    /// Save an MR's own title unchanged, which posts no note, so GitLab
    /// computes its merge status again.
    fn save_title<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, ()>;
    /// The iids of the project's MRs merged from `from` to `to`, Unix
    /// seconds, the change itself left out.
    fn merged_between<'a>(&'a self, change: &'a str, from: u64, to: u64)
    -> RunFuture<'a, Vec<u64>>;
}

/// What authorizes a lift (#9198, #9199), as its first note names it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiftKind {
    /// The operator's answer `lift` to a question.
    Answer,
    /// The operator's standing grant.
    Grant,
}

impl LiftKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Grant => "grant",
        }
    }
}

/// The authorization of one lift.
///
/// Only `kind` and `reference` are ever published; `words`, such as a standing grant's text, stay in the run's
/// own records, since a grant may name other, private projects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Authorization {
    pub kind: LiftKind,
    /// The question id for an answer (`q3`), the grant's id for a grant (`g1`).
    pub reference: String,
    /// The operator's own words, never published.
    pub words: String,
}

impl Authorization {
    /// What the first note says authorized the lift.
    #[must_use]
    pub fn text(&self) -> String {
        let reference = &self.reference;
        match self.kind {
            LiftKind::Answer => format!("the operator's answer \"lift\" to {reference}"),
            LiftKind::Grant => format!("the operator's standing grant {reference}"),
        }
    }
}

/// The landing's own merge choice for a lift.
///
/// The one method the lift is checked for and sends, and its squash flag. A
/// refusal of that method ends the lift.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiftMerge {
    pub method: MergeMethod,
    pub squash: Option<bool>,
}

/// The caller's check that a lift is still authorized: `Ok` while it is,
/// else why not (a hold, an ended grant).
pub type StillAuthorized<'a> =
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> + Send + Sync + 'a;

/// One call of [`RunForge::merge_lifting_approval`].
///
/// The PR at its agreed head, what authorizes the lift, the check made again
/// just before the privileged call, the landing's merge choice, and the lift
/// settings.
#[derive(Clone, Copy)]
pub struct LiftRequest<'a> {
    pub change: &'a str,
    pub head: &'a str,
    pub authorization: &'a Authorization,
    pub still_authorized: &'a StillAuthorized<'a>,
    pub merge: &'a LiftMerge,
    pub settings: &'a super::lift::LiftSettings,
}

/// What a landing's recovery of its project's earlier lifts found (#9774).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Recovery {
    /// Nothing is outstanding now: the restores' report lines.
    Clear(Vec<String>),
    /// The restore of the lift of `change` didn't finish.
    Left { change: String, report: LiftReport },
    /// The project isn't known to be clean: why, and the report lines of the
    /// restores that finished before that.
    Unknown { lines: Vec<String>, why: String },
}

/// What a lift did (#9198, #9199).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiftReport {
    /// The merge's answer, as the landing reads any merge's answer. A lift
    /// that sent no merge is `ReviewRequired`, its why the `lifted none`
    /// reason.
    pub result: MergeResult,
    /// The report lines, tab-separated: `bypassed\t<what>\t<PR URL>` or
    /// `lifted none\t<why>` on GitHub.
    pub lines: Vec<String>,
    /// Whether anything was left lifted (GitLab). GitHub changes no setting.
    pub left_lifted: bool,
    /// The merge call's failure once a lift had started (GitLab), when it
    /// says for certain that nothing merged: the report still carries the
    /// restore's lines, and `result` is `ReviewRequired` with that failure as
    /// its why. A failure that leaves the outcome open is `Unknown` there.
    pub merge_failure: Option<Failure>,
    /// No merge was sent because the change, or what it owes, is no longer
    /// what the lift was asked for: the landing reads it again.
    pub again: bool,
}

impl LiftReport {
    /// A lift that lifted nothing, for `why`.
    #[must_use]
    pub fn none(why: impl Into<String>) -> Self {
        let why = why.into();
        Self {
            lines: vec![format!("lifted none\t{why}")],
            result: MergeResult::ReviewRequired(Review::new(ReviewKind::Approval, why)),
            left_lifted: false,
            merge_failure: None,
            again: false,
        }
    }
}

/// Where a change's branch lives: its source project's clone URL (the fork,
/// for a fork PR) and that project's default branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceClone {
    pub clone_url: String,
    pub default_branch: String,
}

/// A repository's squash policy (GitLab `squash_option`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SquashPolicy {
    /// Every merge is squashed.
    Always,
    /// Squash is on unless a change turns it off.
    DefaultOn,
    /// Squash is off unless a change turns it on.
    DefaultOff,
    /// No merge is squashed.
    Never,
}

/// A repository's merge settings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepoSettings {
    pub default_branch: String,
    /// The methods the repository allows. On GitLab the project's merge
    /// method decides, so it lists that one method and `MERGE_METHOD` is ignored.
    pub methods: Vec<MergeMethod>,
    /// The repository allows merging without checks.
    pub merge_without_checks: bool,
    /// The forge's clone URL.
    pub clone_url: String,
    pub squash: SquashPolicy,
}

/// The default branch's own CI of a commit (protocol 2's `post-merge`,
/// rule 2).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DefaultCi {
    /// The pipeline's id (GitLab), which the wait follows after a retry;
    /// empty on GitHub.
    pub pipeline: String,
    /// The pipeline's own status, such as `failed` (GitLab); empty on GitHub.
    pub status: String,
    /// The pipeline's page (GitLab); empty on GitHub.
    pub url: String,
    /// Its jobs and statuses, each failed job's `infra` set only when the
    /// default-branch rule lets it be retried, else its failure reason in
    /// `cause`, and every bridge (GitLab) mapped as a job: one failed and
    /// not allowed to fail has no `infra` and is never retried.
    pub checks: Vec<Check>,
    /// Each job label's retries the forge already lists.
    pub retries: BTreeMap<String, u32>,
    /// The jobs a newer push of the same workflow cancelled (GitHub), kept
    /// out of `checks`, each `url` its workflow run's page.
    pub superseded: Vec<Check>,
    /// The ids of the `checks` whose workflow run a newer push replaced
    /// (GitHub): a rerun could cancel the newer run, so none is retried.
    pub no_rerun: BTreeSet<String>,
    /// The id of the workflow run each of the `checks` that is a job belongs
    /// to, by job id (GitHub).
    pub runs: BTreeMap<String, String>,
    /// The ids of the workflow runs a newer run of the same commit replaced
    /// (GitHub), whose jobs `checks` no longer lists.
    pub replaced: BTreeSet<String>,
    /// The files of the workflows that have a run at the commit (GitHub).
    pub workflows: BTreeSet<String>,
}

/// A commit as read by a possibly short id: its full id and its parents,
/// first parent first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
}

/// A commit of a branch's own history (`first_parent_commits`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchCommit {
    pub sha: String,
    /// The committer time, in Unix seconds.
    pub time: i64,
    /// First parent first.
    pub parents: Vec<String>,
    pub message: String,
}

/// A commit with the paths it changed against its first parent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommitRead {
    pub commit: BranchCommit,
    /// A renamed file's old path too.
    pub files: Vec<String>,
    /// Whether `files` is every path: a forge lists only so many.
    pub whole: bool,
}

/// Whether an issue is open, and when and as what it was closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IssueClosure {
    pub open: bool,
    /// In Unix seconds; `None` for an open issue, or where the forge gives
    /// no time.
    pub closed_at: Option<i64>,
    /// What the forge itself records: GitHub's `state_reason`, GitLab's
    /// status. `None` for an open issue and for any value but completed, not
    /// planned and duplicate; unlike [`Issue::resolution`], nothing stands in
    /// for a reason the forge doesn't give.
    pub closed_as: Option<Resolution>,
}

/// A branch as read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Branch {
    /// The commit at its tip.
    pub head: String,
    pub protected: bool,
    pub default: bool,
}

/// Every open change that needs a branch, as references.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OpenChanges {
    /// Those from the branch, whatever project they target.
    pub from: Vec<String>,
    /// Those of the branch's project that target it.
    pub onto: Vec<String>,
    /// Whether the lists found the branch itself; `None` when the forge's
    /// lists don't tell.
    pub exists: Option<bool>,
}

/// What closed an issue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Closer {
    /// A merged PR or MR.
    Change(String),
    /// A person or a direct push, with the closer's login when the forge
    /// gives one.
    Other(Option<String>),
}

/// The CI that gates a change's head (protocol 2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Gate {
    /// The gating CI is the head's.
    Ours {
        checks: Vec<Check>,
        /// The gating CI's page; `None` when the PR's page stands in.
        url: Option<String>,
        /// The pipeline's own duration in whole seconds; `None` when the
        /// forge gives none.
        seconds: Option<u64>,
        /// The project the checks run in, where a retry of one is sent; `None`
        /// for the change's own project.
        project: Option<String>,
        /// What the verdict leaves out or could not read, one line each: a
        /// downstream pipeline no bridge waits for, or one a running bridge
        /// waits for that could not be followed.
        notes: Vec<String>,
        /// What this read of the target's requirements could not show
        /// (GitHub).
        unshown: Unshown,
    },
    /// A gating pipeline is there, but it is another commit's, or whose it is
    /// cannot yet be told.
    NotYet,
    /// The change was read with no head, so nothing tells whose its CI is.
    NoHead,
    /// No gating pipeline at all on the change, and what this read of the
    /// target's requirements could not show (GitHub).
    Absent(Unshown),
}

/// What a request to start a change's CI did (protocol 2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StartResult {
    Started {
        id: String,
        url: String,
    },
    /// The forge refused with a message of its own; asking again is useless.
    Refused(String),
    /// The forge has no call that starts a change's CI.
    Unsupported,
}

/// One CI pipeline of a change, as the forge lists it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pipeline {
    pub id: String,
    pub sha: String,
    pub git_ref: String,
    /// Unix seconds.
    pub created: Option<i64>,
    pub url: String,
}

/// A head that lacks the base tip is behind even when the forge would merge
/// it: the merged result was never tested (section 6, The landing's course, stale base).
#[must_use]
pub fn with_stale_base(mergeable: Mergeability, stale: bool) -> Mergeability {
    match mergeable {
        Mergeability::Clean if stale => Mergeability::Behind,
        other => other,
    }
}

/// The account in `cache`, read through `read` and kept on the first call.
///
/// # Errors
/// The failure of `read`; nothing is cached then.
pub async fn cached_account(
    cache: &OnceLock<Account>,
    read: impl Future<Output = Result<Account, Failure>>,
) -> Result<Account, Failure> {
    if let Some(account) = cache.get() {
        return Ok(account.clone());
    }
    let read = read.await?;
    Ok(cache.get_or_init(|| read).clone())
}

/// The body-only write of an epic whose description still equals `before`.
///
/// # Errors
/// A conflict when the description changed since it was read.
pub fn body_write<P: Clone>(
    snapshot: &crate::IssueMutationSnapshot<P>,
    before: &str,
    after: &str,
) -> Result<crate::IssueMutationRequest<P>, Failure> {
    if snapshot.body != before {
        return Err(Failure::new(
            FailureKind::Conflict,
            "the epic description changed since it was read",
        ));
    }
    Ok(crate::IssueMutationRequest::replace_body(
        snapshot,
        after.to_owned(),
    ))
}

/// How a body write's refusal from the issue-mutation owner is reported.
///
/// A checkpoint can then tell a lost answer from a refusal: a refusal of the run's
/// rights is `Denied`, an epic that moved under the write is `Conflict`, a
/// write that never reached the forge is `Timeout`, a write whose answer was
/// lost or could not be verified is `Other`, and a refusal of the change as
/// it stands stays `Rejected`.
#[must_use]
pub fn body_write_failure(error: crate::IssueMutationError) -> Failure {
    let reason = error.reason();
    let kind = if error.is_denied() || reason.starts_with("unauthorized-mutation:") {
        FailureKind::Denied
    } else if reason == "stale-identity" {
        FailureKind::Conflict
    } else if error.is_unreachable() {
        FailureKind::Timeout
    } else if matches!(
        reason,
        "write-failed"
            | "read-failed"
            | "invalid-read-back"
            | "non-fresh-read-back"
            | "postcondition-failed"
    ) {
        FailureKind::Other
    } else {
        FailureKind::Rejected
    };
    Failure::new(kind, error.to_string())
}

/// The outcome of a body write the issue-mutation owner applies, its refusal
/// reported through [`body_write_failure`].
///
/// # Errors
/// The owner's refusal, as [`body_write_failure`] reports it.
pub async fn body_write_outcome<T>(
    write: impl Future<Output = Result<T, crate::IssueMutationError>>,
) -> Result<(), Failure> {
    write.await.map(|_| ()).map_err(body_write_failure)
}

impl From<crate::epic_forge::ItemCloser> for Closer {
    fn from(closer: crate::epic_forge::ItemCloser) -> Self {
        match closer {
            crate::epic_forge::ItemCloser::ChangeRequest { reference } => Self::Change(reference),
            crate::epic_forge::ItemCloser::Commit { .. } | crate::epic_forge::ItemCloser::Other => {
                Self::Other(None)
            }
        }
    }
}

/// Decode a forge's base64 file content, which may carry line breaks.
#[must_use]
pub fn base64_content(content: &str) -> Option<Vec<u8>> {
    let compact: String = content
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return Some(Vec::new());
    }
    crate::debate::prompt::base64_decode(&compact)
}

/// The run's forge.
pub trait RunForge: Send + Sync {
    fn kind(&self) -> ForgeKind;
    fn read_epic<'a>(&'a self, epic: &'a str) -> RunFuture<'a, EpicView>;
    /// Write the epic body if it still equals `before`.
    fn write_epic_body<'a>(
        &'a self,
        epic: &'a str,
        before: &'a str,
        after: &'a str,
    ) -> RunFuture<'a, ()>;
    fn epic_children<'a>(&'a self, epic: &'a str) -> RunFuture<'a, Vec<Issue>>;
    /// Make `issue` a child of `epic`; a refusal names why, and one for the
    /// epic's limit of children is [`FailureKind::ChildLimit`].
    fn add_child<'a>(&'a self, epic: &'a str, issue: &'a str) -> RunFuture<'a, ()>;
    /// Stop `issue` being a child of `epic`.
    fn remove_child<'a>(&'a self, epic: &'a str, issue: &'a str) -> RunFuture<'a, ()>;
    fn close_epic<'a>(&'a self, epic: &'a str) -> RunFuture<'a, ()>;
    fn read_issue<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Issue>;
    /// Move a child to To do, In progress, or closed (reopening it if needed).
    fn set_status<'a>(&'a self, issue: &'a str, status: ChildStatus) -> RunFuture<'a, ()>;
    /// What closed `issue`; `None` while it is open.
    fn closed_by<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Option<Closer>>;
    fn create_issue<'a>(
        &'a self,
        project: &'a str,
        title: &'a str,
        body: &'a str,
        labels: &'a [String],
    ) -> RunFuture<'a, String>;
    fn find_open_issue<'a>(
        &'a self,
        project: &'a str,
        title: &'a str,
    ) -> RunFuture<'a, Option<String>>;
    /// Every open issue of `project`, each once, with its body. `status` and
    /// `resolution` may be `None` unread. A list the forge or a page limit
    /// cuts, or that can't be read whole, is a failure, never a shorter list.
    fn open_issues<'a>(&'a self, project: &'a str) -> RunFuture<'a, Vec<Issue>>;
    /// Whether `issue` is a child of `epic`, of another parent, or of none.
    fn parent_of<'a>(&'a self, issue: &'a str, epic: &'a str) -> RunFuture<'a, Parent>;
    /// Comments of an epic, issue, or change, oldest first.
    fn comments<'a>(&'a self, target: &'a str) -> RunFuture<'a, Vec<Comment>>;
    /// The comments of an issue or a change, with no read about their
    /// authors: [`Comment::trusted`] is always false. For a caller that reads
    /// [`RunForge::access_level`] of the authors it needs.
    fn unjudged_comments<'a>(&'a self, target: &'a str) -> RunFuture<'a, Vec<Comment>>;
    /// Post a comment: its id. A failure of kind [`FailureKind::Timeout`] or
    /// [`FailureKind::Other`] does not say whether it is there; one of any other
    /// kind says that it is not.
    fn post_comment<'a>(&'a self, target: &'a str, body: &'a str) -> RunFuture<'a, String>;
    fn edit_comment<'a>(&'a self, target: &'a str, id: &'a str, body: &'a str)
    -> RunFuture<'a, ()>;
    /// One comment of the epic `target` by its decimal id, with its author;
    /// `None` when the epic has no such comment. GitHub reads the issue
    /// comment in the epic's repository, GitLab the group epic's note.
    fn read_comment<'a>(&'a self, target: &'a str, id: &'a str) -> RunFuture<'a, Option<Comment>>;
    /// Delete one comment of the epic `target`: on GitHub the issue comment,
    /// on GitLab the group epic's note (by global or decimal id).
    fn delete_comment<'a>(&'a self, target: &'a str, id: &'a str) -> RunFuture<'a, ()>;
    fn read_change<'a>(&'a self, change: &'a str) -> RunFuture<'a, ChangeRequest>;
    /// The open change from `branch`, if any.
    fn find_change<'a>(
        &'a self,
        project: &'a str,
        branch: &'a str,
    ) -> RunFuture<'a, Option<ChangeRequest>>;
    /// The references of `project`'s open changes from `branch`, every page,
    /// of which [`RunForge::find_change`] takes the first; a list a page limit
    /// cuts fails the call. It never asks for those that target the branch.
    fn changes_from<'a>(&'a self, project: &'a str, branch: &'a str) -> RunFuture<'a, Vec<String>>;
    #[allow(clippy::too_many_arguments)] // one change request's fields
    fn create_change<'a>(
        &'a self,
        project: &'a str,
        branch: &'a str,
        title: &'a str,
        body: &'a str,
        draft: bool,
        labels: &'a [String],
    ) -> RunFuture<'a, ChangeRequest>;
    /// The diff of `head` against the merge base with `base`, by path.
    fn diff<'a>(&'a self, project: &'a str, base: &'a str, head: &'a str) -> RunFuture<'a, Change>;
    /// Compare `(reviewed, candidate)` pairs on complete trees read from
    /// `source`; callers use [`super::identity::first_same`].
    fn first_same<'a>(
        &'a self,
        source: &'a ObjectSource,
        pairs: &'a [(String, String)],
    ) -> RunFuture<'a, Option<usize>>;
    /// The merge base of two commits, if they have one.
    fn merge_base<'a>(
        &'a self,
        project: &'a str,
        left: &'a str,
        right: &'a str,
    ) -> RunFuture<'a, Option<String>>;
    /// Every check run and commit status on `sha`.
    fn checks<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Vec<Check>>;
    /// Retry a failed job: the retried job's new id when the forge's answer
    /// gives it (GitLab), else `None` (GitHub, whose rerun answers nothing).
    /// A refusal because the job's run is still going is
    /// [`FailureKind::StillRunning`].
    fn retry_job<'a>(&'a self, project: &'a str, job: &'a str) -> RunFuture<'a, Option<String>>;
    /// The default branch's own CI of `commit` (protocol 2's `post-merge`):
    /// on GitLab the pipeline on `branch`, no tag's or merge request's; on
    /// GitHub the check runs of the runs pushed to the repository's default
    /// branch, the newest of each workflow, and the commit's statuses.
    /// `None` when there is none.
    /// `pipeline`, the id an earlier read gave, reads that pipeline again by
    /// its id (GitLab, after a retry); GitHub has no such id and ignores it.
    fn default_ci<'a>(
        &'a self,
        project: &'a str,
        commit: &'a str,
        branch: &'a str,
        pipeline: Option<&'a str>,
    ) -> RunFuture<'a, Option<DefaultCi>>;
    /// The files the change that landed `commit` on `branch` changed
    /// (protocol 2's `post-merge`, rule 6): the merged change into `branch`
    /// whose merge, squash or head commit is `commit`, else the first such
    /// change, else the commit's own diff.
    fn landed_files<'a>(
        &'a self,
        project: &'a str,
        commit: &'a str,
        branch: &'a str,
    ) -> RunFuture<'a, Vec<ChangedFile>>;
    /// The repository-fetch error in a failed job's log (rule 6): GitLab's
    /// `get_sources` section, GitHub's checkout step, else any `fatal:`
    /// line; `None` when there is none, or when the forge refuses the log
    /// (not found, gone, or forbidden).
    fn checkout_error<'a>(
        &'a self,
        project: &'a str,
        job: &'a str,
    ) -> RunFuture<'a, Option<String>>;
    /// The CI that gates `head` of `change` (protocol 2): on GitLab the
    /// merge request's head pipeline, merged-results ones included, with its
    /// bridges and its own state; on
    /// GitHub the check runs and statuses on `head`.
    fn gating_ci<'a>(&'a self, change: &'a str, head: &'a str) -> RunFuture<'a, Gate>;
    /// What shows whether checks will come at the head of `change`, which has
    /// none (GitHub, #9771): what its target requires, the workflows that
    /// apply, and its earlier heads. It says which head it was read at.
    fn ci_evidence<'a>(&'a self, change: &'a str) -> RunFuture<'a, Evidence>;
    /// Whether `project` has a CI configuration at `sha` (GitLab: its
    /// `ci_config_path`, another project's or a URL counting as one, or Auto
    /// DevOps). On GitHub [`Self::ci_evidence`] decides instead.
    fn ci_configured<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, bool>;
    /// The change's CI pipelines (GitLab); none on GitHub.
    fn ci_pipelines<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<Pipeline>>;
    /// Start the change's CI once. An error means the start may or may not
    /// have happened.
    fn start_ci<'a>(&'a self, change: &'a str) -> RunFuture<'a, StartResult>;
    /// Job durations, by label, of the base branch's last successful run.
    fn base_durations<'a>(
        &'a self,
        project: &'a str,
        branch: &'a str,
    ) -> RunFuture<'a, BTreeMap<String, u64>>;
    fn settings<'a>(&'a self, project: &'a str) -> RunFuture<'a, RepoSettings>;
    /// Whether `project` requires checks: on GitHub its default branch does,
    /// on GitLab its merge setting. What a PR's own target requires is in
    /// [`Self::gating_ci`].
    fn requires_checks<'a>(&'a self, project: &'a str) -> RunFuture<'a, bool>;
    /// Bring the base in. On GitHub this merges the base in. On GitLab it uses
    /// the rebase API only when `may_rebase` (no kept commits and no stale
    /// base on a merge-commit project) and otherwise merges the base in.
    fn update_branch<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        may_rebase: bool,
    ) -> RunFuture<'a, UpdateResult>;
    fn mark_ready<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()>;
    /// Merge at `head`. `squash: None` sends what protocol 1 sends. GitLab
    /// sends a `Some` as `squash`; GitHub refuses a flag its method
    /// contradicts and otherwise lets the method decide.
    fn merge<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        method: MergeMethod,
        squash: Option<bool>,
    ) -> RunFuture<'a, MergeResult>;
    /// Turn a change's own squash flag on or off (GitLab); GitHub has none.
    fn set_squash<'a>(&'a self, change: &'a str, on: bool) -> RunFuture<'a, ()>;
    /// Rebase a GitLab change at `head` and wait for the result; GitHub
    /// answers `Unavailable`.
    fn rebase<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        wait: RebaseWait,
    ) -> RunFuture<'a, RebaseResult>;
    /// Ask the forge to recompute a change's merge status; the next read
    /// says what came of it.
    fn recheck_mergeability<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()>;
    /// A change's approvals left, where the forge gives them.
    fn approvals_state<'a>(&'a self, change: &'a str) -> RunFuture<'a, Approvals>;
    /// Whether a person's approval is still owed on a change: GitHub's
    /// review decision `REVIEW_REQUIRED` or `CHANGES_REQUESTED` (none or
    /// `APPROVED` is not owed); GitLab's `approvals_left` above 0, none
    /// owed where the paid approvals endpoint is missing. Any other read
    /// that fails is an error, never "not owed".
    fn approval_owed<'a>(&'a self, change: &'a str) -> RunFuture<'a, bool>;
    /// What `target` owes before it may merge, read from the PR's own base
    /// branch, never the default branch, and decided by
    /// [`super::approvals`]. Each read is tried up to
    /// [`super::approvals::TRIES`] times, a poll apart; one that never reads
    /// keeps the PR as `unreadable: <which>`. Whether an approval is still
    /// owed is [`RunForge::approval_owed`]'s answer, read no other way.
    fn approval_requirement<'a>(&'a self, target: ApprovalTarget<'a>)
    -> RunFuture<'a, Requirement>;
    /// Merge a PR that owes only an approval, at its agreed head, past
    /// that approval (#9198, #9199).
    ///
    /// The caller calls it only after `land
    /// --check` said `approval` for that PR at that head. GitHub sends one
    /// admin merge and changes no setting ([`super::lift::admin_merge`]).
    /// Anything that stops the lift before a merge is sent, a failed forge
    /// read included, is a report of `lifted none`, never an error.
    fn merge_lifting_approval<'a>(&'a self, request: LiftRequest<'a>) -> RunFuture<'a, LiftReport>;
    /// Restore what earlier lifts left in `change`'s project
    /// ([`super::lift::binding::recover`]), before a landing there. GitHub's
    /// lift changes no setting, so it leaves nothing to restore.
    ///
    /// Any failure means the project is not known to be clean.
    fn recover_approvals<'a>(
        &'a self,
        change: &'a str,
        settings: &'a super::lift::LiftSettings,
    ) -> RunFuture<'a, Recovery>;
    /// The clone URL and default branch of the project a change's branch
    /// lives in.
    fn source_clone<'a>(&'a self, change: &'a str) -> RunFuture<'a, SourceClone>;
    fn enqueue<'a>(&'a self, change: &'a str, head: &'a str) -> RunFuture<'a, MergeResult>;
    /// Whether the change is in the merge queue (GitHub) or set to
    /// auto-merge (GitLab).
    fn queued<'a>(&'a self, change: &'a str) -> RunFuture<'a, bool>;
    /// The pause between two tries of one read.
    fn read_pause(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    fn close_change<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()>;
    fn branch<'a>(&'a self, project: &'a str, name: &'a str) -> RunFuture<'a, Option<Branch>>;
    /// The open changes that need branch `name` of `project`, every page; a
    /// list the forge or a page limit cuts fails the call, and so does a branch
    /// that goes missing between two pages. A missing branch has none from it.
    fn open_changes<'a>(&'a self, project: &'a str, name: &'a str) -> RunFuture<'a, OpenChanges>;
    /// Delete a branch whose tip the caller just read as `tip`. GitHub deletes
    /// it only while it is there; GitLab has no such condition.
    fn delete_branch<'a>(
        &'a self,
        project: &'a str,
        name: &'a str,
        tip: &'a str,
    ) -> RunFuture<'a, ()>;
    fn commit_tags<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Vec<String>>;
    /// The PRs or MRs that contain a commit, as references, every page. An
    /// answer that is no list, or an entry with no number, fails the call.
    fn commit_changes<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Vec<String>>;
    /// A commit by a possibly short id: its full id and its parents. An
    /// answer that is not exactly one object, or has no id or no list of
    /// parents, fails the call; an empty list is a root commit's.
    fn commit<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Commit>;
    /// The ids of the commits between two refs: those of `to` not in its
    /// merge base with `from`, every page. An answer that is not exactly one
    /// object, has no commits list, or has an entry with no id, fails the call.
    fn commits_between<'a>(
        &'a self,
        project: &'a str,
        from: &'a str,
        to: &'a str,
    ) -> RunFuture<'a, Vec<String>>;
    /// The account the run is logged in as, read once per process. A failed
    /// read is an error, never an empty account.
    fn current_user(&self) -> RunFuture<'_, Account>;
    /// `account`'s tier on `project`. A non-member is `None`; a read that
    /// fails for any other reason is an error.
    fn access_level<'a>(
        &'a self,
        project: &'a str,
        account: &'a Account,
    ) -> RunFuture<'a, AccessTier>;
    /// Every distinct account that edited the body of an issue, or on GitLab
    /// of an epic, oldest edit first, the author not added. An edit by an account the forge does not
    /// name, or a page that cannot be read, is an error.
    fn issue_editors<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Vec<Account>>;
    /// An issue's body, its author and its last editor. An answer that does
    /// not say whether the body was edited is an error.
    fn issue_text<'a>(&'a self, issue: &'a str) -> RunFuture<'a, IssueText>;
    /// A page of the items of a filing destination (a repository on GitHub, a
    /// group on GitLab) whose title starts with `title_prefix`, open or
    /// closed, newest first: of the next `rows` items after `after`, a page's
    /// `next`. A pull request is no item.
    fn list_audit_items<'a>(
        &'a self,
        destination: &'a str,
        title_prefix: &'a str,
        after: Option<&'a str>,
        rows: usize,
    ) -> RunFuture<'a, AuditPage>;
    /// File a new item at a filing destination: an issue of the repository on
    /// GitHub, an epic of the group on GitLab. Its reference and its URL.
    fn create_audit_item<'a>(
        &'a self,
        destination: &'a str,
        title: &'a str,
        body: &'a str,
    ) -> RunFuture<'a, (String, String)>;
    /// The author of one comment of `item`, and every account that edited it.
    /// GitLab keeps only a note's last editor, so an edited note is an error,
    /// as is an account the forge does not name.
    fn comment_writers<'a>(
        &'a self,
        item: &'a str,
        comment: &'a str,
    ) -> RunFuture<'a, (Account, Vec<Account>)>;
    /// `account`'s tier at a filing destination, inherited membership
    /// included, as [`RunForge::access_level`] gives it for a project.
    fn destination_access<'a>(
        &'a self,
        destination: &'a str,
        account: &'a Account,
    ) -> RunFuture<'a, AccessTier>;
    /// The change's lines added and deleted; `None` when the forge gives no
    /// figure or the read fails.
    fn change_size<'a>(&'a self, change: &'a str) -> RunFuture<'a, Option<ChangeSize>>;
    /// Whether an issue is open, and how it was closed.
    fn issue_closure<'a>(&'a self, issue: &'a str) -> RunFuture<'a, IssueClosure>;
    /// Whether a repository or project is archived; `None` when the forge's
    /// answer doesn't say.
    fn repo_archived<'a>(&'a self, project: &'a str) -> RunFuture<'a, Option<bool>>;
    /// The commits of `branch`'s first-parent history whose committer time is
    /// from `since` to `until`, inclusive, in Unix seconds: oldest first.
    /// GitHub has no such listing, so its binding walks first parents from
    /// the branch's head through at most `page_limit` pages of 100 commits
    /// ([`FirstParents`](super::first_parents::FirstParents)); a walk that
    /// needs more fails as [`FailureKind::Rejected`]. GitLab filters itself,
    /// and `page_limit` doesn't apply. `branch` may be a commit's SHA instead,
    /// whose own first-parent history is then read.
    fn first_parent_commits<'a>(
        &'a self,
        project: &'a str,
        branch: &'a str,
        since: i64,
        until: i64,
        page_limit: usize,
    ) -> RunFuture<'a, Vec<BranchCommit>>;
    /// The commit a SHA or a branch names, with the paths it changed. One the
    /// project doesn't have is an error.
    fn read_commit<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, CommitRead>;
}

/// Implement [`RunForge`] by boxing a forge adapter's inherent async methods
/// of the same names; `$kind` is the forge's [`ForgeKind`], and its `trees`
/// field the comparison [`RunForge::first_same`] runs.
#[macro_export]
macro_rules! impl_run_forge {
    ($forge:ty, $kind:expr) => {
        impl $crate::implement_epic::forge::RunForge for $forge {
            fn kind(&self) -> $crate::implement_epic::forge::ForgeKind {
                $kind
            }

            fn read_epic<'a>(&'a self, epic: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::EpicView> {
                Box::pin(self.read_epic(epic))
            }

            fn write_epic_body<'a>(&'a self, epic: &'a str, before: &'a str, after: &'a str,) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.write_epic_body(epic, before, after))
            }

            fn epic_children<'a>(&'a self, epic: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::Issue>> {
                Box::pin(self.epic_children(epic))
            }

            fn add_child<'a>(&'a self, epic: &'a str, issue: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.add_child(epic, issue))
            }

            fn remove_child<'a>(&'a self, epic: &'a str, issue: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.remove_child(epic, issue))
            }

            fn close_epic<'a>(&'a self, epic: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.close_epic(epic))
            }

            fn read_issue<'a>(&'a self, issue: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Issue> {
                Box::pin(self.read_issue(issue))
            }

            fn set_status<'a>(&'a self, issue: &'a str, status: $crate::implement_epic::forge::ChildStatus) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.set_status(issue, status))
            }

            fn closed_by<'a>(&'a self, issue: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<$crate::implement_epic::forge::Closer>> {
                Box::pin(self.closed_by(issue))
            }

            fn create_issue<'a>(&'a self, project: &'a str, title: &'a str, body: &'a str, labels: &'a [String],) -> $crate::implement_epic::forge::RunFuture<'a, String> {
                Box::pin(self.create_issue(project, title, body, labels))
            }

            fn find_open_issue<'a>(&'a self, project: &'a str, title: &'a str,) -> $crate::implement_epic::forge::RunFuture<'a, Option<String>> {
                Box::pin(self.find_open_issue(project, title))
            }

            fn open_issues<'a>(&'a self, project: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::Issue>> {
                Box::pin(self.open_issues(project))
            }

            fn parent_of<'a>(&'a self, issue: &'a str, epic: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Parent> {
                Box::pin(self.parent_of(issue, epic))
            }

            fn comments<'a>(&'a self, target: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::Comment>> {
                Box::pin(self.comments(target))
            }

            fn unjudged_comments<'a>(&'a self, target: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::Comment>> {
                Box::pin(self.unjudged_comments(target))
            }

            fn post_comment<'a>(&'a self, target: &'a str, body: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, String> {
                Box::pin(self.post_comment(target, body))
            }

            fn edit_comment<'a>(&'a self, target: &'a str, id: &'a str, body: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.edit_comment(target, id, body))
            }

            fn read_comment<'a>(&'a self, target: &'a str, id: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<$crate::implement_epic::forge::Comment>> {
                Box::pin(self.read_comment(target, id))
            }

            fn delete_comment<'a>(&'a self, target: &'a str, id: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.delete_comment(target, id))
            }

            fn read_change<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::ChangeRequest> {
                Box::pin(self.read_change(change))
            }

            fn find_change<'a>(&'a self, project: &'a str, branch: &'a str,) -> $crate::implement_epic::forge::RunFuture<'a, Option<$crate::implement_epic::forge::ChangeRequest>> {
                Box::pin(self.find_change(project, branch))
            }

            fn changes_from<'a>(&'a self, project: &'a str, branch: &'a str,) -> $crate::implement_epic::forge::RunFuture<'a, Vec<String>> {
                Box::pin(self.changes_from(project, branch))
            }

            fn create_change<'a>(&'a self, project: &'a str, branch: &'a str, title: &'a str, body: &'a str, draft: bool, labels: &'a [String],) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::ChangeRequest> {
                Box::pin(self.create_change(project, branch, title, body, draft, labels))
            }

            fn diff<'a>(&'a self, project: &'a str, base: &'a str, head: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Change> {
                Box::pin(self.diff(project, base, head))
            }

            fn first_same<'a>(&'a self, source: &'a $crate::implement_epic::identity::ObjectSource, pairs: &'a [(String, String)]) -> $crate::implement_epic::forge::RunFuture<'a, Option<usize>> {
                Box::pin($crate::implement_epic::identity::judged(self.trees, source, pairs))
            }

            fn merge_base<'a>(&'a self, project: &'a str, left: &'a str, right: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<String>> {
                Box::pin(self.merge_base(project, left, right))
            }

            fn checks<'a>(&'a self, project: &'a str, sha: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::Check>> {
                Box::pin(self.checks(project, sha))
            }

            fn retry_job<'a>(&'a self, project: &'a str, job: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<String>> {
                Box::pin(self.retry_job(project, job))
            }

            fn default_ci<'a>(&'a self, project: &'a str, commit: &'a str, branch: &'a str, pipeline: Option<&'a str>) -> $crate::implement_epic::forge::RunFuture<'a, Option<$crate::implement_epic::forge::DefaultCi>> {
                Box::pin(self.default_ci(project, commit, branch, pipeline))
            }

            fn landed_files<'a>(&'a self, project: &'a str, commit: &'a str, branch: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::ChangedFile>> {
                Box::pin(self.landed_files(project, commit, branch))
            }

            fn checkout_error<'a>(&'a self, project: &'a str, job: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<String>> {
                Box::pin(self.checkout_error(project, job))
            }

            fn gating_ci<'a>(&'a self, change: &'a str, head: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Gate> {
                Box::pin(self.gating_ci(change, head))
            }

            fn ci_evidence<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::ci_absence::Evidence> {
                Box::pin(self.ci_evidence(change))
            }

            fn ci_configured<'a>(&'a self, project: &'a str, sha: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, bool> {
                Box::pin(self.ci_configured(project, sha))
            }

            fn ci_pipelines<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::Pipeline>> {
                Box::pin(self.ci_pipelines(change))
            }

            fn start_ci<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::StartResult> {
                Box::pin(self.start_ci(change))
            }

            fn base_durations<'a>(&'a self, project: &'a str, branch: &'a str,) -> $crate::implement_epic::forge::RunFuture<'a, ::std::collections::BTreeMap<String, u64>> {
                Box::pin(self.base_durations(project, branch))
            }

            fn settings<'a>(&'a self, project: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::RepoSettings> {
                Box::pin(self.settings(project))
            }

            fn requires_checks<'a>(&'a self, project: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, bool> {
                Box::pin(self.requires_checks(project))
            }

            fn update_branch<'a>(&'a self, change: &'a str, head: &'a str, may_rebase: bool,) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::UpdateResult> {
                Box::pin(self.update_branch(change, head, may_rebase))
            }

            fn mark_ready<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.mark_ready(change))
            }

            fn merge<'a>(&'a self, change: &'a str, head: &'a str, method: $crate::implement_epic::forge::MergeMethod, squash: Option<bool>,) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::MergeResult> {
                Box::pin(self.merge(change, head, method, squash))
            }

            fn set_squash<'a>(&'a self, change: &'a str, on: bool) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.set_squash(change, on))
            }

            fn rebase<'a>(&'a self, change: &'a str, head: &'a str, wait: $crate::implement_epic::forge::RebaseWait,) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::RebaseResult> {
                Box::pin(self.rebase(change, head, wait))
            }

            fn queued<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, bool> {
                Box::pin(self.queued(change))
            }

            fn read_pause(&self) -> ::std::pin::Pin<Box<dyn ::std::future::Future<Output = ()> + Send + '_>> {
                Box::pin(::tokio::time::sleep(self.read_poll))
            }

            fn recheck_mergeability<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.recheck_mergeability(change))
            }

            fn approvals_state<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Approvals> {
                Box::pin(self.approvals_state(change))
            }

            fn approval_owed<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, bool> {
                Box::pin(self.approval_owed(change))
            }
            fn approval_requirement<'a>(&'a self, target: $crate::implement_epic::forge::ApprovalTarget<'a>) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Requirement> {
                Box::pin(self.approval_requirement(target))
            }
            fn merge_lifting_approval<'a>(&'a self, request: $crate::implement_epic::forge::LiftRequest<'a>) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::LiftReport> {
                Box::pin(self.merge_lifting_approval(request))
            }
            fn recover_approvals<'a>(&'a self, change: &'a str, settings: &'a $crate::implement_epic::lift::LiftSettings) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Recovery> {
                Box::pin(self.recover_approvals(change, settings))
            }

            fn source_clone<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::SourceClone> {
                Box::pin(self.source_clone(change))
            }

            fn enqueue<'a>(&'a self, change: &'a str, head: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::MergeResult> {
                Box::pin(self.enqueue(change, head))
            }

            fn close_change<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.close_change(change))
            }

            fn branch<'a>(&'a self, project: &'a str, name: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<$crate::implement_epic::forge::Branch>> {
                Box::pin(self.branch(project, name))
            }

            fn open_changes<'a>(&'a self, project: &'a str, name: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::OpenChanges> {
                Box::pin(self.open_changes(project, name))
            }

            fn delete_branch<'a>(&'a self, project: &'a str, name: &'a str, tip: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ()> {
                Box::pin(self.delete_branch(project, name, tip))
            }

            fn commit_tags<'a>(&'a self, project: &'a str, sha: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<String>> {
                Box::pin(self.commit_tags(project, sha))
            }

            fn commit_changes<'a>(&'a self, project: &'a str, sha: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<String>> {
                Box::pin(self.commit_changes(project, sha))
            }

            fn commit<'a>(&'a self, project: &'a str, sha: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::Commit> {
                Box::pin(self.commit(project, sha))
            }

            fn commits_between<'a>(&'a self, project: &'a str, from: &'a str, to: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<String>> {
                Box::pin(self.commits_between(project, from, to))
            }

            fn current_user(&self) -> $crate::implement_epic::forge::RunFuture<'_, $crate::implement_epic::forge::Account> {
                Box::pin(self.current_user())
            }

            fn access_level<'a>(&'a self, project: &'a str, account: &'a $crate::implement_epic::forge::Account) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::AccessTier> {
                Box::pin(self.access_level(project, account))
            }

            fn issue_editors<'a>(&'a self, issue: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::Account>> {
                Box::pin(self.issue_editors(issue))
            }

            fn issue_text<'a>(&'a self, issue: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::IssueText> {
                Box::pin(self.issue_text(issue))
            }

            fn list_audit_items<'a>(&'a self, destination: &'a str, title_prefix: &'a str, after: Option<&'a str>, rows: usize) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::AuditPage> {
                Box::pin(self.list_audit_items(destination, title_prefix, after, rows))
            }

            fn create_audit_item<'a>(&'a self, destination: &'a str, title: &'a str, body: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, (String, String)> {
                Box::pin(self.create_audit_item(destination, title, body))
            }

            fn comment_writers<'a>(&'a self, item: &'a str, comment: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, ($crate::implement_epic::forge::Account, Vec<$crate::implement_epic::forge::Account>)> {
                Box::pin(self.comment_writers(item, comment))
            }

            fn destination_access<'a>(&'a self, destination: &'a str, account: &'a $crate::implement_epic::forge::Account) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::AccessTier> {
                Box::pin(self.destination_access(destination, account))
            }

            fn change_size<'a>(&'a self, change: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<$crate::implement_epic::forge::ChangeSize>> {
                Box::pin(self.change_size(change))
            }

            fn issue_closure<'a>(&'a self, issue: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::IssueClosure> {
                Box::pin(self.issue_closure(issue))
            }

            fn repo_archived<'a>(&'a self, project: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, Option<bool>> {
                Box::pin(self.repo_archived(project))
            }

            fn first_parent_commits<'a>(&'a self, project: &'a str, branch: &'a str, since: i64, until: i64, page_limit: usize) -> $crate::implement_epic::forge::RunFuture<'a, Vec<$crate::implement_epic::forge::BranchCommit>> {
                Box::pin(self.first_parent_commits(project, branch, since, until, page_limit))
            }

            fn read_commit<'a>(&'a self, project: &'a str, sha: &'a str) -> $crate::implement_epic::forge::RunFuture<'a, $crate::implement_epic::forge::CommitRead> {
                Box::pin(self.read_commit(project, sha))
            }
        }
    };
}

#[cfg(test)]
mod base64_tests {
    use super::base64_content;

    #[test]
    fn a_file_s_base64_content_may_carry_line_breaks() {
        assert_eq!(base64_content("YWI=\nYw=="), None);
        assert_eq!(base64_content("YWJj\nZA==").as_deref(), Some(&b"abcd"[..]));
        assert_eq!(base64_content("").as_deref(), Some(&b""[..]));
    }
}
