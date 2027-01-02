//! `land --check` (#9197): every check a protocol-2 landing makes on a
//! step's PRs at their agreed heads, with nothing merged.
//!
//! It writes nothing but since when protocol 3 watches a head without CI, takes no lock,
//! marks no PR ready, and changes no PR's squash setting. Each PR gets one line, in order: `mergeable - <URL>`,
//! `merged - <URL>` for a PR already merged, `approval <why> <URL>` when an
//! approval that may be lifted is all that is owed, or the line the landing
//! would act on.

use super::{
    Run,
    binding::Pace,
    evidence_gate::{self, When},
    gating::{ci_on, on_target_alone},
    landing::{self, patient, settle_change, settled_mergeability},
    reviewing, round_inputs, write_atomic,
};
use larch_core::{
    implement_epic::{
        ci::{self, CiVerdict, Decision},
        ci_absence::{Absence, Evidence, Expected},
        forge::{
            ApprovalTarget, ChangeRequest, ChangeState, Failure, ForgeKind, Gate, Kept,
            Mergeability, RepoSettings, Requirement, Review, ReviewKind, RunForge,
        },
        identity::{StackResult, stack_change, step_prs},
        landing::{
            KeptSquash, Settle, admin_merge_method, check_given, kept_commit_methods,
            kept_commit_project, kept_commit_squash_step, merge_methods,
        },
        protocol,
        reviewed::Verdict,
        scheduler::unmet,
        settings::{MergeMethod, limits},
        table::{Step, project_of},
        timeline::Waited,
    },
    read_optional_text,
};
use std::collections::{BTreeMap, BTreeSet};

/// How long a call of protocol 3 watches a head without CI, before its session asks again:
/// the host ends each of its calls after 170 s.
const WATCH_SECONDS: i64 = 90;
/// The file in the step's directory that says since when a head was watched, with the
/// head's first 12 digits behind it: the target and the second.
const WATCHED: &str = "ci-watched-";

/// Check step `name` landing `prs` at `heads` under protocol 2: one line a PR.
///
/// # Errors
/// Refused `--prs`/`--heads`, or a forge or file error.
pub async fn land_check(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    name: &str,
    prs: &[String],
    heads: &[String],
) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let row = super::named_step(&table, name)?;
    check_given(table.protocol, row.state, &row.mr, prs, heads)?;
    round_inputs::hold_own(forge, run, row, prs).await?;
    if let Some(why) = reviewing::replaced(row, prs, heads) {
        return Err(why);
    }
    let mut step = row.clone();
    step.mr = prs.to_vec();
    step.head = heads.to_vec();
    let checker = Checker::new(forge, pace, run, &step).await?;
    let mut lines = Vec::new();
    for (pr, head) in prs.iter().zip(heads) {
        lines.push(checker.line(pr, head).await?);
    }
    Ok(lines)
}

/// `land --check` of one PR of `step`, agreed at `agreed`, as a protocol-2
/// landing runs it under the project's lock before a lift (#9204): its one
/// line.
///
/// # Errors
/// A forge or file error.
pub(super) async fn check_one(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    step: &Step,
    (pr, agreed): (&str, &str),
    waived: &BTreeSet<String>,
    absence: Option<&Evidence>,
) -> Result<String, String> {
    let mut checker = Checker::new(forge, pace, run, step).await?;
    checker.landing = true;
    checker.waived.clone_from(waived);
    checker.absence = absence.cloned();
    checker.line(pr, agreed).await
}

/// The landing's `reviewed` gate, with no fetch: `None` when reviewed.
async fn reviewed(forge: &dyn RunForge, run: &Run, step: &Step) -> Option<String> {
    match reviewing::gate(forge, run, step, &step.mr, &step.head, false).await {
        Ok(Verdict::Reviewed(_)) => None,
        Ok(Verdict::Blocked { head, why }) => Some(format!("no review of {head}: {why}")),
        Err(why) => Some(format!("its review unread: {why}")),
    }
}

/// The gating CI of `pr` at `head`, read once before a privileged merge:
/// `Some` is the line that ends the check. `waived` are the optional checks
/// the landing's own wait stopped waiting for, and `absence` what showed that
/// wait no CI at this head and target.
///
/// # Errors
/// A forge error.
pub(super) async fn ci_line(
    forge: &dyn RunForge,
    repo: &RepoSettings,
    (pr, head, url): (&str, &str, &str),
    waived: &BTreeSet<String>,
    absence: Option<&Evidence>,
) -> Result<Option<String>, String> {
    let gate = forge
        .gating_ci(pr, head)
        .await
        .map_err(|error| error.to_string())?;
    gate_line(forge, repo, (pr, head, url), gate, waived, absence, true).await
}

/// The line that `gate`, the gating CI of `pr` at `head`, ends the check with.
/// `absence` is what showed a wait no CI there, on GitHub taken only while the
/// requirements and the checks left out read as they did then; `privileged`
/// says that such a merge follows.
async fn gate_line(
    forge: &dyn RunForge,
    repo: &RepoSettings,
    (pr, head, url): (&str, &str, &str),
    gate: Gate,
    waived: &BTreeSet<String>,
    absence: Option<&Evidence>,
    privileged: bool,
) -> Result<Option<String>, String> {
    let present = match &gate {
        Gate::Ours { checks, .. } => ci::given(checks),
        _ => BTreeSet::new(),
    };
    let gate = match gate {
        Gate::Ours { checks, .. } if !checks.is_empty() && ci::unobserved(&checks) => {
            return Ok(Some(format!("blocked pipeline missing {url}")));
        }
        Gate::Ours {
            checks,
            url,
            seconds,
            project,
            notes,
            unshown,
        } => Gate::Ours {
            checks: ci::waive(&checks, waived, true),
            url,
            seconds,
            project,
            notes,
            unshown,
        },
        gate => gate,
    };
    let none = match &gate {
        Gate::Absent(unshown) => Some(unshown),
        Gate::Ours {
            checks, unshown, ..
        } if checks.is_empty() => Some(unshown),
        _ => None,
    };
    if let Some(unshown) = none.filter(|_| forge.kind() == ForgeKind::GitHub) {
        let shown = absence.filter(|evidence| {
            evidence.head.eq_ignore_ascii_case(head) && evidence.saw(unshown, &present)
        });
        let end = shown.map(|evidence| evidence.decide(limits::CI_REGISTER_SECONDS, privileged));
        let unread = match end {
            Some(Absence::NoCi(_)) => return Ok(None),
            Some(Absence::Unread(what)) => Some(what),
            _ => unshown.stops(privileged).cloned(),
        };
        let why = unread.unwrap_or_else(|| "pipeline missing".to_owned());
        return Ok(Some(format!("blocked {why} {url}")));
    }
    let status = match gate {
        Gate::NotYet | Gate::NoHead => Some("pending"),
        // The landing would start the CI a configured head lacks.
        Gate::Absent(_) => {
            let project = project_of(pr).unwrap_or_default();
            let configured = forge
                .ci_configured(project, head)
                .await
                .map_err(|error| error.to_string())?;
            // Without one the target may show another provider's CI (#10537).
            let is_expected = configured || {
                let shown = async {
                    let target = forge.read_change(pr).await?.base;
                    // A wait there went on without what the target alone shows.
                    if absence.is_some_and(|evidence| evidence.is_of(head, &target)) {
                        return Ok(Expected::Nothing);
                    }
                    ci_on(forge, project, &target).await
                };
                let shown = shown.await.map_err(|error: Failure| error.to_string())?;
                shown != Expected::Nothing
            };
            is_expected.then_some("missing")
        }
        Gate::Ours { checks, .. } if checks.is_empty() => None,
        Gate::Ours { checks, notes, .. } => {
            for note in &notes {
                eprintln!("{note}");
            }
            match ci::decide(&checks, &BTreeMap::new(), 0, false) {
                Decision::Final(CiVerdict::Green | CiVerdict::None) => return Ok(None),
                Decision::Final(CiVerdict::Manual) => Some("manual"),
                Decision::Final(CiVerdict::Conflict) => Some("conflict"),
                Decision::Final(CiVerdict::Red) | Decision::Retry(_) => Some("failed"),
                Decision::Wait => Some("running"),
            }
        }
    };
    Ok(match status {
        Some(status) => Some(format!("blocked pipeline {status} {url}")),
        None if repo.merge_without_checks => None,
        None => Some(format!(
            "review-required no CI and the repo does not merge without checks {url}"
        )),
    })
}

/// Why the CI of `pr` at `head` is not green now, read once, `None` when it is.
///
/// `waited` is what the step's last `ci-wait` at that head logged: only such a
/// wait tells that no CI comes, or which running checks are optional and were
/// waited for long enough. No other running check is left out.
///
/// # Errors
/// A forge error.
pub(super) async fn standing_ci(
    forge: &dyn RunForge,
    (pr, head): (&str, &str),
    waited: Option<&Waited>,
) -> Result<Option<&'static str>, String> {
    let gate = forge
        .gating_ci(pr, head)
        .await
        .map_err(|error| error.to_string())?;
    let checks = match gate {
        Gate::NotYet | Gate::NoHead => return Ok(Some("pending")),
        Gate::Absent(_) => Vec::new(),
        Gate::Ours { checks, .. } => match waited {
            Some(wait) => ci::waive(&checks, &wait.waived, false),
            None => checks,
        },
    };
    if checks.is_empty() {
        let none = waited.is_some_and(|wait| wait.pipeline.ci.is_none());
        return Ok((!none).then_some("missing"));
    }
    Ok(match ci::decide(&checks, &BTreeMap::new(), 0, false) {
        Decision::Final(CiVerdict::Green | CiVerdict::None) => None,
        Decision::Final(CiVerdict::Manual) => Some("manual"),
        Decision::Final(CiVerdict::Conflict) => Some("conflict"),
        Decision::Final(CiVerdict::Red) | Decision::Retry(_) => Some("red"),
        Decision::Wait => Some("running"),
    })
}

struct Checker<'a> {
    forge: &'a dyn RunForge,
    pace: &'a Pace,
    run: &'a Run,
    step: &'a Step,
    repo: RepoSettings,
    order: Vec<MergeMethod>,
    /// Why the step can't land at all: its blockers, `merge_after`, or its
    /// review gate.
    gate: Option<String>,
    /// A landing under way with an authorized lift: a stale base comes before
    /// the owed approval.
    landing: bool,
    /// The optional checks that landing's wait stopped waiting for, by id.
    waived: BTreeSet<String>,
    /// What showed that wait no CI.
    absence: Option<Evidence>,
    /// When the check began.
    began: i64,
}

impl<'a> Checker<'a> {
    /// The checks of `step`: its gate, its project's settings, and the
    /// merge order the landing would use.
    async fn new(
        forge: &'a dyn RunForge,
        pace: &'a Pace,
        run: &'a Run,
        step: &'a Step,
    ) -> Result<Self, String> {
        let table = run.table()?;
        let gate = match unmet(&table, step) {
            Some(why) => Some(why),
            None => reviewed(forge, run, step).await,
        };
        // The project the landing locks: its PRs not yet merged (#9407).
        let project = landing::open_project(forge, &step.mr).await?;
        let repo = forge
            .settings(&project)
            .await
            .map_err(|error| error.to_string())?;
        let order = if forge.kind() == ForgeKind::GitLab {
            repo.methods.clone()
        } else {
            Run::settings()?.merge_method
        };
        Ok(Self {
            forge,
            pace,
            run,
            step,
            repo,
            order,
            gate,
            landing: false,
            waived: BTreeSet::new(),
            absence: None,
            began: pace.now(),
        })
    }

    /// The line of `pr`, agreed at `agreed`.
    async fn line(&self, pr: &str, agreed: &str) -> Result<String, String> {
        let change = self.read(pr).await?;
        match &self.gate {
            Some(why) => Ok(format!("blocked {why} {}", change.url)),
            None => self.check(pr, agreed, change).await,
        }
    }

    /// The PR as the landing reads it: on GitLab its merge status settled,
    /// an approval still owed at the end of the wait standing as owed. On
    /// GitHub the status is settled after CI, as the landing does.
    async fn read(&self, pr: &str) -> Result<ChangeRequest, String> {
        if self.forge.kind() != ForgeKind::GitLab {
            return self
                .forge
                .read_change(pr)
                .await
                .map_err(|error| error.to_string());
        }
        let (mut change, settled) = settle_change(self.forge, self.pace, pr, false).await?;
        if let Settle::Approval(review) = settled {
            change.mergeable = Mergeability::ReviewRequired(review);
        }
        Ok(change)
    }

    async fn check(
        &self,
        pr: &str,
        agreed: &str,
        mut change: ChangeRequest,
    ) -> Result<String, String> {
        let mut absence = self.absence.clone();
        loop {
            let url = change.url.clone();
            let blocked = |why: &str| format!("blocked {why} {url}");
            match change.state {
                // The landing takes a merged PR as done and goes on.
                ChangeState::Merged => return Ok(format!("merged - {url}")),
                ChangeState::Closed => return Ok(blocked("closed")),
                ChangeState::Open => {}
            }
            let head = if change.head == agreed {
                agreed.to_owned()
            } else {
                match self.same(pr, agreed, &change.head).await {
                    Ok(StackResult::Same | StackResult::Stacked(_)) => change.head.clone(),
                    Ok(StackResult::Differs) => return Ok(blocked("head-moved")),
                    Err(error) => {
                        return Ok(blocked(&format!("the heads can't be compared: {error}")));
                    }
                }
            };
            if change.draft {
                return Ok(blocked("draft"));
            }
            return match &change.mergeable {
                Mergeability::ReviewRequired(review) => {
                    self.review(pr, &head, review, &change, &mut absence).await
                }
                Mergeability::Conflict => Ok(blocked("conflict")),
                Mergeability::Behind if !change.queue => Ok(blocked("behind")),
                mergeable => {
                    let line = self.ci_line((pr, &head), &change, false, &mut absence);
                    if let Some(line) = line.await? {
                        return Ok(line);
                    }
                    let pending = *mergeable == Mergeability::Pending;
                    if pending && self.forge.kind() == ForgeKind::GitHub {
                        // As the landing does: CI is green, so wait for the
                        // status to settle and act on what it settles to.
                        change = settled_mergeability(self.forge, self.pace, pr).await?;
                        if change.mergeable != Mergeability::Pending {
                            continue;
                        }
                        let review =
                            Review::new(ReviewKind::Other, "branch protection blocks the merge");
                        return self.review(pr, &head, &review, &change, &mut absence).await;
                    }
                    Ok(self
                        .methods(pr, &change)
                        .map_or_else(|why| blocked(&why), |()| format!("mergeable - {url}")))
                }
            };
        }
    }

    /// [`ci_line`], a gating CI that can't be read asked again as a CI wait
    /// does ([`patient`]). A check with no landing's wait before it watches a
    /// GitHub head with no check itself, as long as that wait would to find no
    /// CI, and keeps in `absence` what showed it; checks that should come are
    /// missing at once. On GitLab it so watches one whose target alone shows CI.
    /// Under protocol 3 a longer watch ends with `waiting CI`, and the next check goes on with it.
    /// A head or target that moves meanwhile ends the check. So does a check that
    /// was left to CI and isn't green there.
    async fn ci_line(
        &self,
        (pr, head): (&str, &str),
        change: &ChangeRequest,
        privileged: bool,
        absence: &mut Option<Evidence>,
    ) -> Result<Option<String>, String> {
        let limit_at =
            self.pace.now() + i64::try_from(limits::CI_LIMIT_SECONDS).unwrap_or(i64::MAX);
        let what = format!("{pr}'s gating CI");
        let expects = format!("what CI {pr} should have");
        let url = change.url.as_str();
        let github = self.forge.kind() == ForgeKind::GitHub;
        let moved = |now: &str, target: &str| {
            let why = if !now.eq_ignore_ascii_case(head) {
                "head-moved"
            } else if target != change.base {
                "target-moved"
            } else {
                return None;
            };
            Some(format!("blocked {why} {url}"))
        };
        let began = self.pace.now();
        absence.take_if(|evidence| !evidence.is_of(head, &change.base));
        let gate = loop {
            if self.pace.now() > began {
                let now = patient(self.pace, limit_at, pr, &mut Vec::new(), || {
                    self.forge.read_change(pr)
                })
                .await?;
                if let Some(line) = moved(&now.head, &now.base) {
                    return Ok(Some(line));
                }
            }
            let gate = patient(self.pace, limit_at, &what, &mut Vec::new(), || {
                self.forge.gating_ci(pr, head)
            })
            .await?;
            let Gate::Absent(unshown) = &gate else {
                break gate;
            };
            let same = |evidence: &Evidence| evidence.saw(unshown, &BTreeSet::new());
            absence.take_if(|evidence| !same(evidence));
            let ended = absence.is_some() || self.pace.now() >= limit_at;
            if self.landing || ended {
                break gate;
            }
            let evidence = if github {
                patient(self.pace, limit_at, &expects, &mut Vec::new(), || {
                    self.forge.ci_evidence(pr)
                })
                .await?
            } else {
                let read = patient(self.pace, limit_at, &expects, &mut Vec::new(), || {
                    Box::pin(on_target_alone(self.forge, pr, head, &change.base))
                })
                .await?;
                let Some(evidence) = read else {
                    break gate;
                };
                evidence
            };
            if let Some(line) = moved(&evidence.head, &evidence.target) {
                return Ok(Some(line));
            }
            // Other requirements than the gate's read, or a check: look again.
            if same(&evidence) {
                let since = self.watched_since(head, &change.base, began)?;
                let seconds = u64::try_from(self.pace.now() - since).unwrap_or(0);
                let comes = matches!(evidence.expected, Expected::Checks(_));
                let end = evidence.decide(seconds, privileged);
                if let Absence::NoCi(Some(note)) = &end {
                    eprintln!("{note}");
                }
                if comes || end != Absence::Wait {
                    *absence = Some(evidence);
                    break gate;
                }
            }
            if self.is_in_parts()? && self.pace.now() - self.began >= WATCH_SECONDS {
                return Ok(Some(format!("waiting CI {url}")));
            }
            self.pace.sleep(limits::CI_POLL_SECONDS).await;
        };
        let at = (pr, head, url);
        let shown = absence.as_ref();
        let line = gate_line(
            self.forge,
            &self.repo,
            at,
            gate,
            &self.waived,
            shown,
            privileged,
        )
        .await?;
        if line.is_some() || !reviewing::by_evidence(self.run, self.step)? {
            return Ok(line);
        }
        let left = evidence_gate::left_lost(self.forge, self.run, self.step, When::Merges(pr));
        let why = left.await.unwrap_or_else(Some);
        Ok(why.map(|why| format!("blocked {why} {url}")))
    }

    /// Whether a long watch is made in several calls.
    fn is_in_parts(&self) -> Result<bool, String> {
        Ok(protocol::lands_by_evidence(self.run.protocol()?))
    }

    /// Since when checks watch `head`, which has no CI, for `target`: from `began` on where
    /// none did before.
    fn watched_since(&self, head: &str, target: &str, began: i64) -> Result<i64, String> {
        if !self.is_in_parts()? {
            return Ok(began);
        }
        let name = format!("{WATCHED}{}", head.get(..12).unwrap_or(head));
        let file = self.run.step_dir(&self.step.name)?.join(name);
        let kept = read_optional_text(&file)?.unwrap_or_default();
        let kept = kept.trim_end().rsplit_once('\t');
        if let Some((of, since)) = kept
            && of == target
            && let Ok(since) = since.parse::<i64>()
        {
            return Ok(since.min(began));
        }
        write_atomic(&file, &format!("{target}\t{began}\n"))?;
        Ok(began)
    }

    /// Whether a moved head is one rule 11 would take: the reviewed change,
    /// or in a stack an upper PR's reviewed change merged into it.
    async fn same(&self, pr: &str, agreed: &str, head: &str) -> Result<StackResult, Failure> {
        let step = step_prs(&self.step.mr, &self.step.head);
        stack_change(self.forge, &step, pr, agreed, head).await
    }

    /// A review the forge wants: `approval` only when it owes an approval,
    /// the requirement is `lift`, and the landing's CI gate and merge method
    /// pass (else their line); the `blocked pipeline` line when all that keeps
    /// an owed approval is a required check still to come; else the
    /// `review-required` line, a `kept` requirement's reason first.
    async fn review(
        &self,
        pr: &str,
        head: &str,
        review: &Review,
        change: &ChangeRequest,
        absence: &mut Option<Evidence>,
    ) -> Result<String, String> {
        let url = &change.url;
        let methods: Vec<MergeMethod> = admin_merge_method(
            self.forge.kind(),
            &self.order,
            &self.repo.methods,
            self.step.keeps_commits(),
        )
        .into_iter()
        .collect();
        let target = ApprovalTarget::Change {
            change: pr,
            head,
            methods: &methods,
        };
        let requirement = self.forge.approval_requirement(target).await;
        // The base comes in before anything is lifted, and only where nothing
        // but the approval, or the stale base itself, keeps the PR. The
        // requirement is the later read, so its word of a stale base stands.
        let stale = match requirement {
            Ok(Requirement::Lift(_)) => change.behind,
            Ok(Requirement::Kept(Kept::Behind)) => true,
            _ => false,
        };
        if self.landing && review.kind == ReviewKind::Approval && stale && !change.queue {
            return Ok(format!("blocked behind {url}"));
        }
        Ok(match requirement {
            Ok(Requirement::Lift(_)) if review.kind == ReviewKind::Approval => {
                let line = self.ci_line((pr, head), change, true, absence);
                if let Some(line) = line.await? {
                    return Ok(line);
                }
                if let Err(why) = self.methods(pr, change) {
                    return Ok(format!("blocked {why} {url}"));
                }
                let why = match (self.forge.kind(), review.approvals_left) {
                    (ForgeKind::GitHub, _) => "review required".to_owned(),
                    (ForgeKind::GitLab, Some(left)) => format!("{left} approval(s) left"),
                    (ForgeKind::GitLab, None) => "not approved".to_owned(),
                };
                format!("approval {why} {url}")
            }
            // CI may still give it: the landing waits, then asks again.
            Ok(Requirement::Kept(Kept::RequiredCheck { state, .. }))
                if review.kind == ReviewKind::Approval
                    && matches!(state.as_str(), "missing" | "pending") =>
            {
                format!("blocked pipeline {state} {url}")
            }
            Ok(Requirement::Kept(why)) => format!("review-required {why} {url}"),
            _ => format!("review-required {} {url}", review.why),
        })
    }

    /// The merge the landing would make: a project or PR that would squash
    /// a step keeping its commits is refused, as are methods none allowed.
    fn methods(&self, pr: &str, change: &ChangeRequest) -> Result<(), String> {
        let kind = self.forge.kind();
        if !self.step.keeps_commits() {
            return merge_methods(&self.order, &self.repo.methods, false)
                .map(|_| ())
                .map_err(|why| why.trim_start_matches("blocked ").to_owned());
        }
        if kind == ForgeKind::GitLab {
            kept_commit_project(pr, self.repo.squash)?;
            if let KeptSquash::Refuse(line) = kept_commit_squash_step(pr, change, false) {
                return Err(line);
            }
        }
        kept_commit_methods(kind, &self.order, &self.repo.methods)
            .map(|_| ())
            .map_err(|why| why.trim_start_matches("blocked ").to_owned())
    }
}
