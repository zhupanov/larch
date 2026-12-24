//! Landing (section 6): the pure rules. The CLI runs the landing loop against
//! the forge; this module decides same-change, the merge method, the lock
//! line, and the landing's last line.

use super::forge::{
    Approvals, ChangeRequest, ForgeKind, Mergeability, RebaseResult, Review, ReviewKind,
    SquashPolicy,
};
use super::grants::{Grant, Granted, unconfirmed};
use super::operator_answers::{Answered, Lift};
use super::settings::MergeMethod;
use super::table::{StepKind, StepState, project_of};
use std::collections::BTreeMap;

/// One file of a diff against the target: its added and removed lines.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileChange {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// A diff against the target, by path.
pub type Change = BTreeMap<String, FileChange>;

/// Parse one file's patch: its hunks, as a forge's per-file diff gives them.
#[must_use]
pub fn parse_patch(patch: &str) -> FileChange {
    let mut file = FileChange::default();
    let mut in_hunk = false;
    for line in patch.lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if !in_hunk {
        } else if let Some(added) = line.strip_prefix('+') {
            file.added.push(added.to_owned());
        } else if let Some(removed) = line.strip_prefix('-') {
            file.removed.push(removed.to_owned());
        }
    }
    file
}

/// Parse `git diff` output: one `diff --git` section per file, named by its
/// `+++ b/` path (or `--- a/` for a deletion).
#[must_use]
pub fn parse_unified(diff: &str) -> Change {
    let mut change = Change::new();
    for section in diff
        .split("\ndiff --git ")
        .filter(|part| !part.trim().is_empty())
    {
        let hunks = section
            .find("\n@@")
            .map_or("", |start| &section[start + 1..]);
        let header = section
            .find("\n@@")
            .map_or(section, |start| &section[..start]);
        let mut path = None;
        for line in header.lines() {
            if let Some(rest) = line.strip_prefix("+++ b/") {
                path = Some(rest.to_owned());
            } else if let Some(rest) = line.strip_prefix("--- a/") {
                path.get_or_insert_with(|| rest.to_owned());
            }
        }
        if let Some(path) = path {
            change.insert(path, parse_patch(hunks));
        }
    }
    change
}

/// Whether two diffs make the same change: for each file, the multisets of
/// added and removed lines are identical, ignoring positions.
#[must_use]
pub fn same_change(left: &Change, right: &Change) -> bool {
    let normalize = |change: &Change| -> BTreeMap<String, (Vec<String>, Vec<String>)> {
        change
            .iter()
            .filter(|(_, file)| !file.added.is_empty() || !file.removed.is_empty())
            .map(|(path, file)| {
                let mut added = file.added.clone();
                let mut removed = file.removed.clone();
                added.sort();
                removed.sort();
                (path.clone(), (added, removed))
            })
            .collect()
    };
    normalize(left) == normalize(right)
}

/// The merge methods to try, in the setting's order, among those the repo
/// allows. Keeping commits allows only a merge commit.
///
/// # Errors
/// `blocked <why>` when no method fits.
pub fn merge_methods(
    order: &[MergeMethod],
    allowed: &[MergeMethod],
    keep_commits: bool,
) -> Result<Vec<MergeMethod>, String> {
    if keep_commits {
        return if allowed.contains(&MergeMethod::Merge) {
            Ok(vec![MergeMethod::Merge])
        } else {
            Err("blocked the repo allows no merge commit and the step keeps its commits".to_owned())
        };
    }
    let methods: Vec<MergeMethod> = order
        .iter()
        .copied()
        .filter(|method| allowed.contains(method))
        .collect();
    if methods.is_empty() {
        Err("blocked no allowed merge method".to_owned())
    } else {
        Ok(methods)
    }
}

/// The merge method a lift's admin merge would use, for a step that keeps
/// its commits or not. `None` when no method fits, as the landing then blocks.
///
/// That is the first method the landing would try, since it tries a later
/// one only after a "not allowed" answer, and linear history and a
/// ruleset's allowed merge methods give an admin merge none.
#[must_use]
pub fn admin_merge_method(
    forge: ForgeKind,
    order: &[MergeMethod],
    allowed: &[MergeMethod],
    keep_commits: bool,
) -> Option<MergeMethod> {
    let methods = if keep_commits {
        kept_commit_methods(forge, order, allowed)
    } else {
        merge_methods(order, allowed, false)
    };
    methods.ok()?.first().copied()
}

/// The merge methods to try when a step keeps its commits.
///
/// GitLab keeps the project's own method (merge commit, semi-linear, or fast-forward), since
/// squash is a separate flag there; GitHub keeps only a merge commit, since a
/// rebase merge rewrites the commits and a squash merge makes one.
///
/// # Errors
/// `blocked <why>` when no method fits.
pub fn kept_commit_methods(
    forge: ForgeKind,
    order: &[MergeMethod],
    allowed: &[MergeMethod],
) -> Result<Vec<MergeMethod>, String> {
    match forge {
        ForgeKind::GitHub => merge_methods(order, allowed, true),
        ForgeKind::GitLab if allowed.is_empty() => {
            Err("blocked no allowed merge method".to_owned())
        }
        ForgeKind::GitLab => Ok(allowed.to_vec()),
    }
}

/// The `squash` a merge that keeps its commits sends: `false` on GitLab,
/// which applies the parameter only when it is true, so the MR's own flag
/// must be off too; nothing on GitHub, where the method decides.
#[must_use]
pub const fn kept_commit_squash(forge: ForgeKind) -> Option<bool> {
    match forge {
        ForgeKind::GitHub => None,
        ForgeKind::GitLab => Some(false),
    }
}

/// Refuse a project that squashes every merge; the landing says it once
/// per project.
///
/// # Errors
/// The refusal line when the policy is `Always`.
pub fn kept_commit_project(pr: &str, policy: SquashPolicy) -> Result<(), String> {
    if policy == SquashPolicy::Always {
        return Err(format!(
            "{pr}: its project squashes every merge (squash_option always), so its commits can't be kept: not merged"
        ));
    }
    Ok(())
}

/// What a change that keeps its commits needs before its merge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeptSquash {
    /// Nothing would squash it: merge.
    Merge,
    /// Its own squash is on: turn it off once and read it again.
    TurnOff,
    /// GitLab would still squash it: not merged.
    Refuse(String),
}

/// Decide, at the reviewed head, whether a change that keeps its commits may
/// merge.
///
/// Its own `squash` is turned off once, and one GitLab would still
/// squash (`squash_on_merge`, or `squash` where the version gives no
/// `squash_on_merge`) is refused.
#[must_use]
pub fn kept_commit_squash_step(pr: &str, change: &ChangeRequest, turned_off: bool) -> KeptSquash {
    if change.squash == Some(true) && !turned_off {
        return KeptSquash::TurnOff;
    }
    if change.squash_on_merge.or(change.squash).unwrap_or(false) {
        return KeptSquash::Refuse(format!(
            "{pr} would still be squashed after its squash was turned off, so its commits can't be kept: not merged"
        ));
    }
    KeptSquash::Merge
}

/// A merge that kept no commits after all: the caller prints its `merged`
/// line first, then fails with this.
///
/// # Errors
/// The failure line when the forge returned a squash commit.
pub fn kept_commit_merged(pr: &str, squash_commit: Option<&str>) -> Result<(), String> {
    match squash_commit {
        Some(_) => Err(format!(
            "{pr}: GitLab merged it squashed, so its commits' SHAs aren't on its target branch"
        )),
        None => Ok(()),
    }
}

/// How a stale head brings its base in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BringUp {
    /// GitHub's `update-branch` with the expected head; merge the target in
    /// where it is unavailable.
    UpdateBranch,
    /// GitLab's rebase; merge the target in when it fails.
    Rebase,
    /// Merge the target in.
    MergeIn,
}

/// The way to bring a stale head up. On GitLab a step that keeps its commits,
/// or a stale base the forge would merge anyway, merges the target in and is
/// never rebased.
#[must_use]
pub const fn bring_up(forge: ForgeKind, keeps_commits: bool, stale_base: bool) -> BringUp {
    match forge {
        ForgeKind::GitHub => BringUp::UpdateBranch,
        ForgeKind::GitLab if keeps_commits || stale_base => BringUp::MergeIn,
        ForgeKind::GitLab => BringUp::Rebase,
    }
}

/// What a rebase's result asks next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AfterRebase {
    /// Adopt this head.
    Adopt(String),
    /// The rebase failed or is unavailable: merge the target in. A failed
    /// GitLab rebase is no conflict: it stops where `git merge` may be clean.
    MergeIn,
    /// The wait ran out: ask again later.
    Timeout(String),
}

#[must_use]
pub fn after_rebase(result: &RebaseResult) -> AfterRebase {
    match result {
        RebaseResult::Current(head) | RebaseResult::Rebased(head) => {
            AfterRebase::Adopt(head.clone())
        }
        RebaseResult::Failed(_) | RebaseResult::Unavailable => AfterRebase::MergeIn,
        RebaseResult::Timeout(why) => AfterRebase::Timeout(why.clone()),
    }
}

/// The settling wait's poll and limit, in seconds.
pub const SETTLE_POLL_SECONDS: u64 = 10;
pub const SETTLE_LIMIT_SECONDS: u64 = 300;

/// What one read of a change asks of the settling wait.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Settle {
    /// The status is settled: act on it.
    Settled,
    /// Read again after the poll; ask for a recheck first when `recheck`.
    Again { recheck: bool },
    /// Still `not_approved` past the wait: an approval is owed.
    Approval(Review),
    /// Still not ready past the wait after it was marked ready: not merged.
    NotReady(String),
}

/// The approvals say none is left and do not say the rules are unmet.
#[must_use]
pub fn none_left(approvals: Option<&Approvals>) -> bool {
    approvals
        .is_some_and(|approvals| approvals.left == Some(0) && approvals.approved != Some(false))
}

/// Whether the settling wait reads the approvals now: while the change owes
/// an approval and the approvals kept so far do not say 0 left, since one
/// owed may be given within the wait.
#[must_use]
pub fn wants_approvals(change: &ChangeRequest, kept: Option<&Approvals>) -> bool {
    matches!(&change.mergeable, Mergeability::ReviewRequired(review) if review.kind == ReviewKind::Approval)
        && !none_left(kept)
}

/// Settle a change's merge status.
///
/// GitLab: while it is still checking, or
/// `not_approved` while the approvals say 0 left, read it again every
/// [`SETTLE_POLL_SECONDS`] up to [`SETTLE_LIMIT_SECONDS`], asking for a
/// recheck each poll while 0 are left. A change just marked ready may still
/// report it is a draft, in its flag or its merge status, so it is polled
/// within the same wait. GitHub keeps
/// protocol 1's rule: it recomputes on its own.
#[must_use]
pub fn settle(
    pr: &str,
    forge: ForgeKind,
    change: &ChangeRequest,
    approvals: Option<&Approvals>,
    marked_ready: bool,
    waited: u64,
) -> Settle {
    let still_draft = marked_ready && (change.draft || change.not_ready);
    let owed = match &change.mergeable {
        Mergeability::ReviewRequired(review) if review.kind == ReviewKind::Approval => Some(review),
        _ => None,
    };
    let zero_left = none_left(approvals);
    let stale = forge == ForgeKind::GitLab && owed.is_some() && zero_left;
    let checking = forge == ForgeKind::GitLab && change.checking;
    if !(still_draft || stale || checking) {
        return Settle::Settled;
    }
    if waited < SETTLE_LIMIT_SECONDS {
        return Settle::Again {
            recheck: stale || (checking && zero_left),
        };
    }
    if still_draft {
        return Settle::NotReady(format!(
            "{pr} is still not ready after it was marked ready: not merged"
        ));
    }
    owed.map_or(Settle::Settled, |review| Settle::Approval(review.clone()))
}

/// GitHub's rule after green: a PR still pending at the end of the wait is
/// blocked by branch protection, which only a person can clear.
#[must_use]
pub fn branch_protection_blocks() -> Review {
    Review::new(ReviewKind::Other, "branch protection blocks the merge")
}

/// The landing's last line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Merged,
    AlreadyMerged,
    ReviewRequired {
        pr: String,
        why: String,
    },
    Conflict {
        pr: String,
        why: String,
    },
    Red {
        pr: String,
        status: String,
        url: String,
    },
    Blocked(String),
}

impl Outcome {
    /// Render the last line for `step`.
    #[must_use]
    pub fn line(&self, step: &str) -> String {
        match self {
            Self::Merged => format!("merged {step}"),
            Self::AlreadyMerged => format!("already-merged {step}"),
            Self::ReviewRequired { pr, why } => format!("review-required {pr} {why}"),
            Self::Conflict { pr, why } => format!("conflict {pr} {why}"),
            Self::Red { pr, status, url } => format!("red {pr} {status} {url}"),
            Self::Blocked(why) => format!("blocked {why}"),
        }
    }

    /// Parse a landing's last line.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let (first, tail) = rest.split_once(' ').unwrap_or((rest, ""));
        Some(match word {
            "merged" => Self::Merged,
            "already-merged" => Self::AlreadyMerged,
            "review-required" => Self::ReviewRequired {
                pr: first.to_owned(),
                why: tail.to_owned(),
            },
            "conflict" => Self::Conflict {
                pr: first.to_owned(),
                why: tail.to_owned(),
            },
            "red" => {
                let (status, url) = tail.split_once(' ').unwrap_or((tail, ""));
                Self::Red {
                    pr: first.to_owned(),
                    status: status.to_owned(),
                    url: url.to_owned(),
                }
            }
            "blocked" => Self::Blocked(rest.to_owned()),
            _ => return None,
        })
    }
}

/// The machine-wide lock's file name: `<host>_<repo>.lock`, with `/` as `_`.
#[must_use]
pub fn lock_name(host: &str, repo: &str) -> String {
    format!("{host}_{}.lock", repo.replace('/', "_"))
}

/// The lock line: the landing's PID and `<step> of <epic>`.
#[must_use]
pub fn lock_line(pid: u32, step: &str, epic: &str) -> String {
    format!("{pid} {step} of {epic}\n")
}

/// The PID a lock line names.
#[must_use]
pub fn lock_pid(line: &str) -> Option<u32> {
    line.split_whitespace().next()?.parse().ok()
}

/// Check the PRs and heads an owner gives `land` (`--prs`, `--heads`).
///
/// They are given together, one 40-hex head a PR, each PR naming its
/// project, the row's own PRs when it names any, and a step that is `doing`,
/// `review` or `agreed`. Only a protocol-2 run takes them. That the PRs not
/// yet merged are in one project is [`landing_project`]'s check, after the
/// forge is read.
///
/// # Errors
/// The refusal's reason.
pub fn check_given(
    protocol: u8,
    state: StepState,
    recorded: &[String],
    prs: &[String],
    heads: &[String],
) -> Result<(), String> {
    if protocol != 2 {
        return Err("--prs and --heads need a protocol-2 run; this run is protocol 1".to_owned());
    }
    if prs.is_empty() || heads.is_empty() {
        return Err("--prs and --heads come together".to_owned());
    }
    if prs.len() != heads.len() {
        return Err(format!(
            "{} PRs but {} heads: give one head a PR",
            prs.len(),
            heads.len()
        ));
    }
    if let Some(head) = heads
        .iter()
        .find(|head| head.len() != 40 || !head.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(format!("head `{head}` is not 40 hex"));
    }
    if let Some(pr) = prs.iter().find(|pr| project_of(pr).is_none()) {
        return Err(format!("`{pr}` names no project"));
    }
    if !recorded.is_empty() && recorded != prs {
        return Err(format!(
            "the step's PRs are {}, not {}",
            recorded.join(","),
            prs.join(",")
        ));
    }
    if !matches!(
        state,
        StepState::Doing | StepState::Review | StepState::Agreed
    ) {
        return Err(format!("the step is {state}, not doing, review or agreed"));
    }
    Ok(())
}

/// The project whose lock a protocol-2 landing of `prs` takes.
///
/// It is the one project of the PRs not yet merged (`merged`, in the same
/// order), or the first PR's when every one is merged. A merged PR is
/// skipped, so a step migrated from version 58 whose PRs span two projects,
/// those of one already merged, lands the rest (#9407).
///
/// # Errors
/// No PR, a PR naming no project, or PRs not yet merged in two projects.
pub fn landing_project(prs: &[String], merged: &[bool]) -> Result<String, String> {
    let first = prs.first().ok_or("the step has no PR")?;
    let open: Vec<&str> = prs
        .iter()
        .zip(merged)
        .filter(|(_, merged)| !**merged)
        .map(|(pr, _)| pr.as_str())
        .collect();
    let projects: Vec<Option<&str>> = open.iter().map(|pr| project_of(pr)).collect();
    if projects.iter().any(Option::is_none) || projects.windows(2).any(|pair| pair[0] != pair[1]) {
        return Err(format!(
            "the PRs not yet merged, {}, are not all PRs of one project",
            open.join(",")
        ));
    }
    projects
        .first()
        .copied()
        .flatten()
        .or_else(|| project_of(first))
        .map(str::to_owned)
        .ok_or_else(|| format!("`{first}` names no project"))
}

/// The queue directory beside a lock: `<host>_<repo>.tickets`.
#[must_use]
pub fn tickets_name(host: &str, repo: &str) -> String {
    format!("{host}_{}.tickets", repo.replace('/', "_"))
}

/// A landing's place in a project's queue: the epoch second of its request
/// and its process.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Ticket {
    pub asked: u64,
    pub pid: u32,
}

impl Ticket {
    /// The ticket's file name, `<asked>.<pid>`.
    #[must_use]
    pub fn name(self) -> String {
        format!("{}.{}", self.asked, self.pid)
    }

    /// The ticket a file name `<asked>.<pid>` names; `None` for any other
    /// file, such as a ticket still being written.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let (asked, pid) = name.split_once('.')?;
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        if !digits(asked) || !digits(pid) {
            return None;
        }
        Some(Self {
            asked: asked.parse().ok()?,
            pid: pid.parse().ok()?,
        })
    }
}

/// A ticket's line: `<pid>\t<step> of <epic>\t<run dir>\t<step>`.
#[must_use]
pub fn ticket_line(pid: u32, step: &str, epic: &str, run: &str) -> String {
    format!("{pid}\t{step} of {epic}\t{run}\t{step}\n")
}

/// The `<step> of <epic>` a ticket's line names.
#[must_use]
pub fn ticket_holder(line: &str) -> Option<&str> {
    line.split('\t').nth(1).filter(|holder| !holder.is_empty())
}

/// The tickets that come before `own`, in queue order: by asking second,
/// then by process. Two landings that asked in one second asked at once, so
/// either order is fair.
#[must_use]
pub fn ahead(tickets: &[Ticket], own: Ticket) -> Vec<Ticket> {
    let mut before: Vec<Ticket> = tickets
        .iter()
        .copied()
        .filter(|ticket| *ticket < own)
        .collect();
    before.sort_unstable();
    before
}

// ---- Lifts in a landing (#9204) --------------------------------------------

/// Whether a landing of a step of `kind` may lift an approval its PR owes
/// (#9204).
///
/// An `issue` step was reviewed by the panel, and a `reformat` step's PR is a
/// formatter's output checked by its recheck. A `skill` step's PRs belong to
/// the skill it ran, a `chore` merges nothing, and a `person` step belongs
/// to a person: their owed approvals stay `review-required`.
#[must_use]
pub const fn may_lift(kind: StepKind) -> bool {
    matches!(kind, StepKind::Issue | StepKind::Reformat)
}

/// What `land --check` said of one PR, as the landing acts on it before a
/// lift (#9204).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Checked {
    /// `approval <why> <URL>`: an approval that may be lifted is all that is
    /// owed.
    Approval,
    /// `mergeable`, `merged`, or `blocked draft|head-moved|closed`: the
    /// landing's next pass merges the PR, takes it as merged, or acts on it
    /// as it does on any PR.
    Again,
    /// `review-required <why> <URL>`: a review of the PR's own, which never
    /// leads to a lift.
    ReviewRequired(String),
    /// `blocked stale_base|behind <URL>`: the target is brought in.
    BringUp,
    /// `blocked pipeline <status> <URL>`: the landing waits for CI.
    Pipeline,
    /// `blocked conflict <URL>`.
    Conflict,
    /// Any other `blocked <why> <URL>`, `<why>` kept.
    Blocked(String),
}

impl Checked {
    /// Read one `land --check` line. Its last word is the PR's URL.
    #[must_use]
    pub fn parse(line: &str) -> Self {
        let line = line.trim();
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let why = rest.rsplit_once(' ').map_or("", |(why, _url)| why);
        match word {
            "approval" => Self::Approval,
            "mergeable" | "merged" => Self::Again,
            "review-required" => Self::ReviewRequired(why.to_owned()),
            "blocked" => match why {
                "stale_base" | "behind" => Self::BringUp,
                "conflict" => Self::Conflict,
                "draft" | "head-moved" | "closed" => Self::Again,
                _ if why.starts_with("pipeline ") => Self::Pipeline,
                _ => Self::Blocked(why.to_owned()),
            },
            _ => Self::Blocked(line.to_owned()),
        }
    }
}

/// Whether the operator's recorded answer behind `lift` still holds (#9204).
///
/// That is an answer `lift` to the row's question, at the row's PR and head,
/// that a settle used, with no `hold` recorded for that PR after it.
///
/// # Errors
/// Why the answer no longer authorizes the lift.
pub(super) fn answer_holds(answered: &[Answered], lift: &Lift) -> Result<(), String> {
    let at = answered
        .iter()
        .rposition(|row| {
            row.reference == lift.question
                && row.grant == "lift"
                && row.pr == lift.pr
                && row.head == lift.head
                && !row.open()
        })
        .ok_or_else(|| {
            format!(
                "no used answer \"lift\" to {} for {} at {} is recorded",
                lift.question, lift.pr, lift.head
            )
        })?;
    if let Some(hold) = answered[at + 1..]
        .iter()
        .find(|row| row.pr == lift.pr && row.grant == "hold")
    {
        return Err(format!(
            "the operator's hold on {} was recorded after the lift ({})",
            lift.pr, hold.reference
        ));
    }
    Ok(())
}

/// Whether the operator's standing grant behind `lift` still holds (#9204).
///
/// The grant is open, of the loop `loop_id`, lists the PR's project, and its
/// `granted.tsv` entry for the run `run`, the row's question, PR and head is
/// there, and its words give that scope (#9523). Why not never quotes the
/// grant's words or how it ended.
///
/// # Errors
/// Why the grant no longer authorizes the lift.
pub(super) fn grant_holds(
    grants: &[Grant],
    granted: &[Granted],
    lift: &Lift,
    loop_id: &str,
    run: &str,
) -> Result<(), String> {
    let id = lift.grant.as_deref().unwrap_or("-");
    let grant = grants
        .iter()
        .find(|grant| grant.grant == id)
        .ok_or_else(|| format!("the standing grant {id} is not recorded"))?;
    if !grant.open() {
        return Err(format!("the standing grant {id} ended"));
    }
    let project = project_of(&lift.pr).unwrap_or_default();
    if !grant.covers(loop_id, project) {
        return Err(format!(
            "the standing grant {id} does not cover {project} in this loop"
        ));
    }
    if !grant.explicit() {
        return Err(unconfirmed(id));
    }
    let entry = Granted {
        grant: id.to_owned(),
        run: run.to_owned(),
        reference: lift.question.clone(),
        pr: lift.pr.clone(),
        head: lift.head.clone(),
    };
    if !granted.contains(&entry) {
        return Err(format!(
            "the standing grant {id} has no granted.tsv entry for {} at {}",
            lift.pr, lift.head
        ));
    }
    Ok(())
}

/// The lines `land` prints for a lift's report lines (#9204): each
/// `restored`, `merged in the window` and `bypassed` line as `approvals`, a
/// tab, and the line.
#[must_use]
pub fn printed_lift_lines(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| {
            ["restored\t", "merged in the window\t", "bypassed\t"]
                .iter()
                .any(|kind| line.starts_with(kind))
        })
        .map(|line| format!("approvals\t{line}"))
        .collect()
}

/// A lift's report line as the step's log notes it: `approvals: <line>`,
/// its tabs written as `|`, as a hand-back's `approvals:` line is.
#[must_use]
pub fn lift_log_note(line: &str) -> String {
    format!("approvals: {}", line.trim().replace('\t', "|"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/x b/x\nindex 1..2\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-old\n--- not a header\n+new\n context\n+two\n";

    #[test]
    fn same_change_ignores_positions() {
        let left = parse_unified(DIFF);
        assert_eq!(left["x"].removed, ["old", "-- not a header"]);
        let moved = parse_unified(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -9 +9 @@\n+two\n--- not a header\n-old\n+new\n",
        );
        assert!(same_change(&left, &moved));
        let other =
            parse_unified("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n+new\n-old\n");
        assert!(!same_change(&left, &other));
        let elsewhere = parse_unified(&DIFF.replace("a/x", "a/y").replace("b/x", "b/y"));
        assert!(!same_change(&left, &elsewhere));
        let two = parse_unified(&format!(
            "{DIFF}diff --git a/n b/n\n--- /dev/null\n+++ b/n\n@@ -0,0 +1 @@\n+a\n"
        ));
        assert_eq!(two["n"].added, ["a"]);
        let deleted =
            parse_unified("diff --git a/d b/d\n--- a/d\n+++ /dev/null\n@@ -1 +0,0 @@\n-a\n");
        assert_eq!(deleted["d"].removed, ["a"]);
        let empty = parse_unified("diff --git a/e b/e\n--- a/e\n+++ b/e\n");
        assert!(same_change(&Change::new(), &empty));
        assert_eq!(
            parse_patch("+ignored before a hunk\n@@ -1 +1 @@\n+x\n").added,
            ["x"]
        );
    }

    #[test]
    fn merge_methods_follow_the_setting_and_keep_commits() {
        use MergeMethod::{Merge, Rebase, Squash};
        assert_eq!(
            merge_methods(&[Squash, Merge, Rebase], &[Merge, Rebase], false),
            Ok(vec![Merge, Rebase])
        );
        assert_eq!(
            merge_methods(&[Squash, Merge], &[Squash, Merge], true),
            Ok(vec![Merge])
        );
        assert!(
            merge_methods(&[Squash], &[Squash], true)
                .unwrap_err()
                .starts_with("blocked")
        );
        assert!(merge_methods(&[Squash], &[Rebase], false).is_err());
    }

    fn change(squash: Option<bool>, squash_on_merge: Option<bool>) -> ChangeRequest {
        ChangeRequest {
            reference: "g/p!1".into(),
            state: super::super::forge::ChangeState::Open,
            head: "h".into(),
            branch: "b".into(),
            base: "main".into(),
            base_commit: None,
            draft: false,
            merge_commit: None,
            url: "u".into(),
            global_id: None,
            mergeable: Mergeability::Clean,
            stale_base: false,
            queue: false,
            merge_base: None,
            merge_base_head: None,
            title: String::new(),
            description: String::new(),
            squash,
            squash_on_merge,
            checking: false,
            not_ready: false,
            source_project: None,
        }
    }

    #[test]
    fn kept_commits_per_forge() {
        use MergeMethod::{Merge, Rebase, Squash};
        // GitLab keeps the project's own method, fast-forward included.
        assert_eq!(
            kept_commit_methods(ForgeKind::GitLab, &[Rebase], &[Rebase]),
            Ok(vec![Rebase])
        );
        assert_eq!(kept_commit_squash(ForgeKind::GitLab), Some(false));
        // GitHub keeps today's rule: only a merge commit.
        assert_eq!(
            kept_commit_methods(
                ForgeKind::GitHub,
                &[Squash, Merge],
                &[Squash, Merge, Rebase]
            ),
            Ok(vec![Merge])
        );
        assert!(
            kept_commit_methods(ForgeKind::GitHub, &[Squash], &[Squash, Rebase])
                .unwrap_err()
                .starts_with("blocked")
        );
        assert_eq!(kept_commit_squash(ForgeKind::GitHub), None);
        assert_eq!(
            kept_commit_project("g/p!1", SquashPolicy::Always).unwrap_err(),
            "g/p!1: its project squashes every merge (squash_option always), so its commits can't be kept: not merged"
        );
        assert!(kept_commit_project("g/p!1", SquashPolicy::DefaultOn).is_ok());
        let on = change(Some(true), Some(true));
        assert_eq!(
            kept_commit_squash_step("g/p!1", &on, false),
            KeptSquash::TurnOff
        );
        assert_eq!(
            kept_commit_squash_step("g/p!1", &on, true),
            KeptSquash::Refuse("g/p!1 would still be squashed after its squash was turned off, so its commits can't be kept: not merged".into())
        );
        // Without `squash_on_merge`, the MR's own flag decides.
        assert!(matches!(
            kept_commit_squash_step("g/p!1", &change(Some(true), None), true),
            KeptSquash::Refuse(_)
        ));
        assert_eq!(
            kept_commit_squash_step("g/p!1", &change(Some(false), Some(false)), true),
            KeptSquash::Merge
        );
        assert_eq!(
            kept_commit_squash_step("o/r#1", &change(None, None), false),
            KeptSquash::Merge
        );
        assert_eq!(
            kept_commit_merged("g/p!1", Some("5ab")).unwrap_err(),
            "g/p!1: GitLab merged it squashed, so its commits' SHAs aren't on its target branch"
        );
        assert!(kept_commit_merged("g/p!1", None).is_ok());
    }

    #[test]
    fn bring_up_never_rebases_kept_commits_or_a_stale_base() {
        assert_eq!(bring_up(ForgeKind::GitLab, false, false), BringUp::Rebase);
        assert_eq!(bring_up(ForgeKind::GitLab, true, false), BringUp::MergeIn);
        assert_eq!(bring_up(ForgeKind::GitLab, false, true), BringUp::MergeIn);
        assert_eq!(
            bring_up(ForgeKind::GitHub, true, true),
            BringUp::UpdateBranch
        );
        assert_eq!(
            after_rebase(&RebaseResult::Current("h".into())),
            AfterRebase::Adopt("h".into())
        );
        assert_eq!(
            after_rebase(&RebaseResult::Rebased("n".into())),
            AfterRebase::Adopt("n".into())
        );
        assert_eq!(
            after_rebase(&RebaseResult::Failed("e".into())),
            AfterRebase::MergeIn
        );
        assert_eq!(
            after_rebase(&RebaseResult::Unavailable),
            AfterRebase::MergeIn
        );
        assert_eq!(
            after_rebase(&RebaseResult::Timeout("not started".into())),
            AfterRebase::Timeout("not started".into())
        );
    }

    #[test]
    fn settling_polls_a_stale_status_and_a_new_ready() {
        let approval = Review::new(ReviewKind::Approval, "notapproved");
        let mut owed = change(None, None);
        owed.mergeable = Mergeability::ReviewRequired(approval.clone());
        let zero = Approvals {
            left: Some(0),
            approved: None,
        };
        let one = Approvals {
            left: Some(1),
            approved: Some(false),
        };
        let gl = ForgeKind::GitLab;
        // A stale `not_approved`: poll, asking for a recheck each time.
        assert!(wants_approvals(&owed, None));
        assert!(!wants_approvals(&owed, Some(&zero)));
        assert_eq!(
            settle("p", gl, &owed, Some(&zero), false, 0),
            Settle::Again { recheck: true }
        );
        assert_eq!(
            settle("p", gl, &owed, Some(&zero), false, 290),
            Settle::Again { recheck: true }
        );
        assert_eq!(
            settle("p", gl, &owed, Some(&zero), false, 300),
            Settle::Approval(approval)
        );
        // An approval really owed, or no approvals endpoint: the status decides.
        assert_eq!(
            settle("p", gl, &owed, Some(&one), false, 0),
            Settle::Settled
        );
        assert_eq!(
            settle("p", gl, &owed, Some(&Approvals::default()), false, 0),
            Settle::Settled
        );
        let unmet = Approvals {
            left: Some(0),
            approved: Some(false),
        };
        assert_eq!(
            settle("p", gl, &owed, Some(&unmet), false, 0),
            Settle::Settled
        );
        // Still checking: poll without a recheck while approvals are owed.
        let mut checking = change(None, None);
        checking.mergeable = Mergeability::Pending;
        checking.checking = true;
        assert_eq!(
            settle("p", gl, &checking, None, false, 0),
            Settle::Again { recheck: false }
        );
        assert_eq!(
            settle("p", gl, &checking, None, false, 300),
            Settle::Settled
        );
        // Just marked ready: polled within the wait, then refused.
        let mut draft = change(None, None);
        draft.draft = true;
        assert_eq!(
            settle("p", gl, &draft, None, true, 10),
            Settle::Again { recheck: false }
        );
        assert_eq!(
            settle("p", gl, &draft, None, true, 300),
            Settle::NotReady("p is still not ready after it was marked ready: not merged".into())
        );
        // Marked ready, but GitLab's status still says draft: polled too.
        let mut stale_status = change(None, None);
        stale_status.not_ready = true;
        assert_eq!(
            settle("p", gl, &stale_status, None, true, 10),
            Settle::Again { recheck: false }
        );
        assert_eq!(
            settle("p", gl, &stale_status, None, true, 300),
            Settle::NotReady("p is still not ready after it was marked ready: not merged".into())
        );
        // GitHub recomputes on its own.
        assert_eq!(
            settle("p", ForgeKind::GitHub, &owed, Some(&zero), false, 0),
            Settle::Settled
        );
        assert_eq!(branch_protection_blocks().kind, ReviewKind::Other);
        assert_eq!(
            branch_protection_blocks().why,
            "branch protection blocks the merge"
        );
    }

    #[test]
    fn given_prs_and_heads_are_checked() {
        let pr = |n: u32| format!("acme/widgets#{n}");
        let head = "a".repeat(40);
        let ok = |state, recorded: &[String]| {
            check_given(2, state, recorded, &[pr(1)], std::slice::from_ref(&head))
        };
        assert_eq!(ok(StepState::Review, &[]), Ok(()));
        assert_eq!(ok(StepState::Doing, &[pr(1)]), Ok(()));
        assert_eq!(ok(StepState::Agreed, &[pr(1)]), Ok(()));
        assert!(ok(StepState::Todo, &[]).is_err());
        assert!(ok(StepState::Review, &[pr(2)]).is_err());
        assert!(
            check_given(
                1,
                StepState::Review,
                &[],
                &[pr(1)],
                std::slice::from_ref(&head)
            )
            .is_err()
        );
        assert!(check_given(2, StepState::Review, &[], &[pr(1)], &[]).is_err());
        assert!(check_given(2, StepState::Review, &[], &[pr(1)], &["abc".to_owned()]).is_err());
        assert!(check_given(2, StepState::Review, &[], &[pr(1)], &["g".repeat(40)]).is_err());
        // PRs of two projects pass here: `landing_project` judges them.
        assert_eq!(
            check_given(
                2,
                StepState::Review,
                &[],
                &[pr(1), "other/repo#2".to_owned()],
                &[head.clone(), head.clone()]
            ),
            Ok(())
        );
        assert!(
            check_given(
                2,
                StepState::Review,
                &[],
                &[pr(1), "no-project".to_owned()],
                &[head.clone(), head.clone()]
            )
            .is_err()
        );
        assert!(
            check_given(
                2,
                StepState::Review,
                &[],
                &[pr(1), pr(2)],
                std::slice::from_ref(&head)
            )
            .is_err()
        );
    }

    #[test]
    fn a_landing_locks_the_one_project_of_its_prs_not_yet_merged() {
        let prs = |items: &[&str]| {
            items
                .iter()
                .map(|item| (*item).to_owned())
                .collect::<Vec<_>>()
        };
        let two = prs(&["a/app#14", "a/lib#15"]);
        assert_eq!(
            landing_project(&two, &[true, false]),
            Ok("a/lib".to_owned())
        );
        assert_eq!(
            landing_project(&two, &[false, true]),
            Ok("a/app".to_owned())
        );
        assert_eq!(landing_project(&two, &[true, true]), Ok("a/app".to_owned()));
        assert_eq!(
            landing_project(&two, &[false, false]),
            Err(
                "the PRs not yet merged, a/app#14,a/lib#15, are not all PRs of one project"
                    .to_owned()
            )
        );
        let stack = prs(&["a/app#14", "a/lib#15", "a/lib#16"]);
        assert_eq!(
            landing_project(&stack, &[true, false, false]),
            Ok("a/lib".to_owned())
        );
        assert_eq!(
            landing_project(&prs(&["a/lib!15"]), &[false]),
            Ok("a/lib".to_owned())
        );
        assert!(landing_project(&[], &[]).is_err());
    }

    #[test]
    fn tickets_order_by_second_then_process() {
        let own = Ticket {
            asked: 100,
            pid: 50,
        };
        assert_eq!(own.name(), "100.50");
        assert_eq!(Ticket::parse("100.50"), Some(own));
        for name in ["100", ".50", "100.", "100.5x", "tmp.100.50", "+1.2"] {
            assert_eq!(Ticket::parse(name), None, "{name}");
        }
        let tickets = [
            Ticket { asked: 101, pid: 1 },
            Ticket {
                asked: 100,
                pid: 60,
            },
            own,
            Ticket {
                asked: 100,
                pid: 40,
            },
            Ticket { asked: 99, pid: 70 },
        ];
        assert_eq!(
            ahead(&tickets, own),
            [
                Ticket { asked: 99, pid: 70 },
                Ticket {
                    asked: 100,
                    pid: 40
                }
            ]
        );
        assert_eq!(
            tickets_name("github.com", "acme/widgets"),
            "github.com_acme_widgets.tickets"
        );
        let line = ticket_line(50, "s3", "acme/widgets#9", "/runs/r1");
        assert_eq!(line, "50\ts3 of acme/widgets#9\t/runs/r1\ts3\n");
        assert_eq!(ticket_holder(&line), Some("s3 of acme/widgets#9"));
    }

    #[test]
    fn last_lines_round_trip() {
        let outcomes = [
            Outcome::Merged,
            Outcome::AlreadyMerged,
            Outcome::ReviewRequired {
                pr: "o/r#1".into(),
                why: "code owner".into(),
            },
            Outcome::Conflict {
                pr: "o/r#1".into(),
                why: "update".into(),
            },
            Outcome::Red {
                pr: "o/r#1".into(),
                status: "manual".into(),
                url: "U".into(),
            },
            Outcome::Blocked("tries 5".into()),
        ];
        for outcome in outcomes {
            assert_eq!(Outcome::parse(&outcome.line("7b")), Some(outcome));
        }
        assert_eq!(Outcome::parse("bogus x"), None);
        assert_eq!(lock_name("github.com", "o/r"), "github.com_o_r.lock");
        assert_eq!(lock_pid(&lock_line(42, "7b", "o/r#1")), Some(42));
        assert_eq!(lock_pid("x"), None);
    }

    #[test]
    fn only_issue_and_reformat_steps_lift() {
        assert!(may_lift(StepKind::Issue));
        assert!(may_lift(StepKind::Reformat));
        for kind in [StepKind::Skill, StepKind::Chore, StepKind::Person] {
            assert!(!may_lift(kind), "{kind:?}");
        }
    }

    #[test]
    fn check_lines_read_as_the_landing_acts_on_them() {
        let url = "https://forge.test/o/r/pull/7";
        for (line, checked) in [
            (format!("approval review required {url}"), Checked::Approval),
            (
                format!("approval 1 approval(s) left {url}"),
                Checked::Approval,
            ),
            (format!("mergeable - {url}"), Checked::Again),
            (format!("merged - {url}"), Checked::Again),
            (format!("blocked draft {url}"), Checked::Again),
            (format!("blocked head-moved {url}"), Checked::Again),
            (
                format!("review-required unresolved threads {url}"),
                Checked::ReviewRequired("unresolved threads".to_owned()),
            ),
            (format!("blocked stale_base {url}"), Checked::BringUp),
            (format!("blocked behind {url}"), Checked::BringUp),
            (format!("blocked pipeline running {url}"), Checked::Pipeline),
            (format!("blocked conflict {url}"), Checked::Conflict),
            (
                format!("blocked merge_after s2 {url}"),
                Checked::Blocked("merge_after s2".to_owned()),
            ),
        ] {
            assert_eq!(Checked::parse(&line), checked, "{line}");
        }
    }

    fn lift(grant: Option<&str>) -> Lift {
        Lift {
            pr: "o/r#7".to_owned(),
            head: "a".repeat(40),
            question: "q3".to_owned(),
            grant: grant.map(str::to_owned),
        }
    }

    fn answer(reference: &str, grant: &str, used: &str) -> Answered {
        let mut row = Answered::new("/run", reference, "lift", "Lift it?");
        grant.clone_into(&mut row.grant);
        "o/r#7".clone_into(&mut row.pr);
        row.head = "a".repeat(40);
        used.clone_into(&mut row.used);
        row
    }

    #[test]
    fn an_answer_holds_until_a_hold_for_its_pr_is_recorded() {
        let lift = lift(None);
        let used = answer("q3", "lift", "20261217T000000Z");
        assert_eq!(answer_holds(std::slice::from_ref(&used), &lift), Ok(()));
        // An answer no settle used, or one for another head, lifts nothing.
        assert!(answer_holds(&[answer("q3", "lift", "-")], &lift).is_err());
        let mut moved = used.clone();
        moved.head = "b".repeat(40);
        assert!(answer_holds(&[moved], &lift).is_err());
        let held = answer_holds(&[used.clone(), answer("q4", "hold", "-")], &lift);
        assert!(held.is_err_and(|why| why.contains("hold") && why.contains("q4")));
        // A hold before the lift was answered again by it.
        assert_eq!(
            answer_holds(&[answer("q2", "hold", "-"), used], &lift),
            Ok(())
        );
    }

    fn grant(ended: &str) -> Grant {
        Grant {
            grant: "g1".to_owned(),
            loop_id: "L1".to_owned(),
            projects: "o/r".to_owned(),
            given: "20261217T000000Z".to_owned(),
            ended: ended.to_owned(),
            words: "lift approvals for o/r".to_owned(),
            by: "-".to_owned(),
        }
    }

    fn granted() -> Granted {
        Granted {
            grant: "g1".to_owned(),
            run: "/run".to_owned(),
            reference: "q3".to_owned(),
            pr: "o/r#7".to_owned(),
            head: "a".repeat(40),
        }
    }

    #[test]
    fn a_grant_holds_while_open_of_its_loop_and_granted() {
        let lift = lift(Some("g1"));
        assert_eq!(
            grant_holds(&[grant("-")], &[granted()], &lift, "L1", "/run"),
            Ok(())
        );
        let ended = grant_holds(
            &[grant("20261217T010000Z hold: stop it all")],
            &[granted()],
            &lift,
            "L1",
            "/run",
        );
        // The grant's end is named, never its words or the hold's.
        assert_eq!(ended, Err("the standing grant g1 ended".to_owned()));
        assert!(grant_holds(&[grant("-")], &[granted()], &lift, "L2", "/run").is_err());
        assert!(grant_holds(&[grant("-")], &[], &lift, "L1", "/run").is_err());
        assert!(grant_holds(&[], &[granted()], &lift, "L1", "/run").is_err());
        let mut vague = grant("-");
        vague.words = "lift anything in o/r".to_owned();
        let refused = grant_holds(&[vague], &[granted()], &lift, "L1", "/run");
        assert_eq!(refused, Err(unconfirmed("g1")));
    }

    #[test]
    fn a_lift_s_report_prints_three_kinds_and_notes_every_line() {
        let lines = [
            "paused\t!13".to_owned(),
            "restored\trule Security\t4".to_owned(),
            "merged in the window\t!16".to_owned(),
            "bypassed\tprotection on main: 1 approving review(s)\thttps://x/7".to_owned(),
            "lifted none\twhy".to_owned(),
        ];
        assert_eq!(
            printed_lift_lines(&lines),
            [
                "approvals\trestored\trule Security\t4",
                "approvals\tmerged in the window\t!16",
                "approvals\tbypassed\tprotection on main: 1 approving review(s)\thttps://x/7",
            ]
        );
        assert_eq!(lift_log_note(&lines[0]), "approvals: paused|!13");
    }
}
