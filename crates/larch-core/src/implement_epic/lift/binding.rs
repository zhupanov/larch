//! The approval lift's GitLab binding (#9198).
//!
//! [`merge_lifting_approval`] runs over the GitLab-only primitives of
//! [`ApprovalLift`]; GitLab's `RunForge::merge_lifting_approval` calls it.
//! [`restore_state`] is what `approvals restore` does for one state file.
//!
//! Every exit restores: success, failure, refusal, and a signal the caller
//! reports through [`LiftRun::signalled`].

use std::fmt::Write as _;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use super::disk;
use super::{
    ApprovalsLock, INTERRUPTED, LiftPlace, LiftSettings, LiftState, Outcome, PausedMr,
    RecordedSetting, ReportLine, RestoreWord, SettingRestore, Stop, cap, count_lift, first_note,
    lifts_used, lock_line, restore_setting, state_path, window_left,
};
use crate::implement_epic::approvals::branch_matches;
use crate::implement_epic::forge::{
    ApprovalLift, ApprovalSetting, ApprovalTarget, ApprovalWrite, AutoMerge, ChangeRequest,
    ChangeState, Failure, FailureKind, Kept, LiftReport, LiftRequest, MergeResult, Owed, Recovery,
    Requirement, Review, ReviewKind, RunForge,
};
use crate::implement_epic::holder;
use crate::implement_epic::landing::{MergeCall, settle_merge};

/// A pause the clock makes.
pub type Pause<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// The binding's clock, faked in tests.
pub trait LiftClock: Send + Sync {
    /// Unix seconds now.
    fn now(&self) -> u64;
    /// Pause `seconds`.
    fn pause(&self, seconds: u64) -> Pause<'_>;
}

/// How long the window waits between two reads of whether an approval is
/// still owed, cut to what is left of the window.
const POLL_SECONDS: u64 = 2;

/// What a lift runs with: GitLab's forge, the lift settings, this process,
/// and its clock and signals.
pub struct LiftRun<'a> {
    pub forge: &'a dyn RunForge,
    pub lift: &'a dyn ApprovalLift,
    pub settings: &'a LiftSettings,
    pub pid: u32,
    /// When that process started, for the lock's line.
    pub start: Option<&'a str>,
    /// Whether the process a lock's line names still holds it.
    pub holds: &'a (dyn Fn(&str) -> bool + Sync),
    pub clock: &'a dyn LiftClock,
    /// Whether HUP, INT or TERM arrived: the binding stops and restores.
    pub signalled: &'a (dyn Fn() -> bool + Sync),
}

fn split_change(change: &str) -> Option<(&str, u64)> {
    let (project, iid) = change.rsplit_once('!')?;
    Some((project, iid.parse().ok()?))
}

fn owed_name(owed: &Owed) -> Option<String> {
    match owed {
        Owed::Rule { name, .. } => Some(format!("rule {name}")),
        Owed::CodeOwners { branch } => Some(format!("code owners on {branch}")),
        Owed::ApprovalsBeforeMerge(_) => Some("approvals before merge".to_owned()),
        Owed::MrRule { name, .. } => Some(format!("MR rule {name}")),
        _ => None,
    }
}

fn utc(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
        .map_or_else(
            || "19700101T000000Z".to_owned(),
            |time| time.strftime("%Y%m%dT%H%M%SZ").to_string(),
        )
}

fn paused_record(read: &AutoMerge) -> PausedMr {
    PausedMr {
        iid: read.iid,
        head: read.head.clone(),
        merge_user: read.merge_user.clone(),
        strategy: read.strategy.clone(),
        squash: read.squash,
        should_remove_source_branch: read.should_remove_source_branch,
        force_remove_source_branch: read.force_remove_source_branch,
        outcome: None,
    }
}

fn auto_merge_of(paused: &PausedMr) -> AutoMerge {
    AutoMerge {
        iid: paused.iid,
        state: ChangeState::Open,
        target: String::new(),
        head: paused.head.clone(),
        set: true,
        merge_user: paused.merge_user.clone(),
        strategy: paused.strategy.clone(),
        squash: paused.squash,
        should_remove_source_branch: paused.should_remove_source_branch,
        force_remove_source_branch: paused.force_remove_source_branch,
    }
}

/// The settings a lift covers: those the requirement's items name and the
/// MR has not already satisfied, in the order read.
fn chosen(read: &[ApprovalSetting], names: &[String]) -> Result<Vec<ApprovalSetting>, String> {
    let mut chosen = Vec::new();
    for name in names {
        let setting = read
            .iter()
            .find(|setting| &setting.name == name)
            .ok_or_else(|| format!("the setting {name} is not found"))?;
        if !setting.satisfied {
            chosen.push(setting.clone());
        }
    }
    Ok(chosen)
}

/// Whether a lifted setting covers `branch`: a project setting with no
/// protected branches covers every branch. An MR rule covers only its MR.
fn covers(settings: &[ApprovalSetting], branch: &str) -> bool {
    settings.iter().any(|setting| {
        !setting.mr_rule
            && (setting.branches.is_empty()
                || setting
                    .branches
                    .iter()
                    .any(|pattern| branch_matches(pattern, branch)))
    })
}

/// Whether a read-back of `setting` shows its lifted value with its other
/// fields unchanged.
fn reads_lifted(now: &ApprovalSetting, setting: &ApprovalSetting) -> bool {
    if now.name != setting.name || now.rest != setting.rest {
        return false;
    }
    now.value == setting.lifted
}

/// One lift under way: the lock is held and the state file written.
struct Lifting<'r, 'a> {
    run: &'r LiftRun<'a>,
    change: String,
    project: String,
    iid: u64,
    state: LiftState,
    path: PathBuf,
    /// The project's approvals lock, kept past this process when the restore
    /// leaves something lifted.
    lock: Option<ApprovalsLock>,
    lines: Vec<ReportLine>,
    /// Other MRs GitLab merged while the settings were lifted.
    merged_window: Vec<u64>,
}

impl Lifting<'_, '_> {
    fn save(&self) -> Result<(), String> {
        disk::write_state(&self.path, &self.state)
    }

    /// This MR's lift count file.
    fn count(&self) -> PathBuf {
        LiftPlace {
            host: self.state.host.clone(),
            project_id: self.state.project_id,
        }
        .count(&self.run.settings.state_dir, self.state.pr)
    }

    fn reference(&self, iid: u64) -> String {
        format!("{}!{iid}", self.project)
    }

    async fn note(&self, target: &str, body: &str) -> bool {
        self.run.forge.post_comment(target, body).await.is_ok()
    }

    /// Drop a paused MR's record after a refused cancel; when the state
    /// can't be written, list it in `<state file>.refused`.
    fn drop_record(&mut self, iid: u64, refused: bool) {
        self.state.paused.retain(|paused| paused.iid != iid);
        if self.save().is_err() && refused {
            let mut name = self.path.as_os_str().to_owned();
            name.push(".refused");
            let path = PathBuf::from(name);
            let mut text = std::fs::read_to_string(&path).unwrap_or_default();
            let _ = writeln!(text, "!{iid}");
            let _ = std::fs::write(path, text);
        }
    }

    /// Pause one other MR's auto-merge. `Err` stops the pause.
    async fn pause_one(&mut self, iid: u64) -> Result<(), String> {
        let lift = self.run.lift;
        let read = lift
            .read_auto_merge(&self.change, iid)
            .await
            .map_err(|failure| format!("!{iid} can't be read: {failure}"))?;
        if !read.set || read.state != ChangeState::Open {
            return Ok(());
        }
        if (self.run.signalled)() {
            return Err(INTERRUPTED.to_owned());
        }
        self.state.paused.push(paused_record(&read));
        let written = self.save().and_then(|()| disk::read_state(&self.path));
        if !written.is_ok_and(|back| back.paused.iter().any(|paused| paused.iid == iid)) {
            self.state.paused.retain(|paused| paused.iid != iid);
            return Err(format!("the record of !{iid} can't be written"));
        }
        let kept = match lift.cancel_auto_merge(&self.change, iid).await {
            Ok(()) => true,
            Err(failure) if failure.kind == FailureKind::Denied => {
                self.drop_record(iid, true);
                return Err(format!("the cancel of !{iid} was refused: {failure}"));
            }
            Err(failure) => match lift.read_auto_merge(&self.change, iid).await {
                Ok(now) if now.state != ChangeState::Open => {
                    self.drop_record(iid, false);
                    false
                }
                Ok(now) if !now.set && failure.kind == FailureKind::Rejected => {
                    self.drop_record(iid, false);
                    false
                }
                Ok(now) if !now.set => true,
                Ok(_) => {
                    self.drop_record(iid, false);
                    return Err(format!("the cancel of !{iid} was refused: {failure}"));
                }
                Err(read) => {
                    return Err(format!(
                        "!{iid} can't be read after a refused cancel: {read}"
                    ));
                }
            },
        };
        if kept {
            let body = format!(
                "larch paused this MR's auto-merge for an approval lift on !{}. It will be set again.\n",
                self.iid
            );
            self.note(&self.reference(iid), &body).await;
            self.state.paused_iids.push(iid);
            let _ = self.save();
        }
        Ok(())
    }

    /// Pause every other open MR set to auto-merge into a covered branch.
    async fn pause_covered(&mut self, covered: &[ApprovalSetting]) -> Result<(), String> {
        let listed = self
            .run
            .lift
            .auto_merging(&self.change)
            .await
            .map_err(|failure| format!("the auto-merging MRs can't be read: {failure}"))?;
        for mr in listed {
            let recorded = self.state.paused.iter().any(|paused| paused.iid == mr.iid);
            if mr.iid == self.iid || recorded || !covers(covered, &mr.target) {
                continue;
            }
            self.pause_one(mr.iid).await?;
        }
        Ok(())
    }

    fn elapsed(&self) -> u64 {
        self.run.clock.now().saturating_sub(
            self.state
                .window_opened
                .unwrap_or_else(|| self.run.clock.now()),
        )
    }

    fn left(&self) -> u64 {
        window_left(self.run.settings.lift_seconds, self.elapsed())
    }

    fn restore_call(setting: &RecordedSetting) -> String {
        format!("set `{}` back to {}", setting.name, setting.original)
    }

    /// Restore each outstanding setting: write back what still has the
    /// lifted value and read it back whole.
    async fn restore_settings(&mut self, merged: bool) {
        let lift = self.run.lift;
        let outstanding: Vec<usize> = (0..self.state.settings.len())
            .filter(|index| self.state.settings[*index].outcome.is_none())
            .collect();
        if outstanding.is_empty() {
            return;
        }
        let read = lift.approval_settings(&self.change).await;
        for index in outstanding {
            let recorded = self.state.settings[index].clone();
            let Ok(read) = &read else {
                self.lines.push(ReportLine::LeftLifted {
                    setting: recorded.name.clone(),
                    value: recorded.lifted.clone(),
                    call: Self::restore_call(&recorded),
                });
                continue;
            };
            let current = read.iter().find(|setting| setting.name == recorded.name);
            let outcome = if current.is_some_and(|now| now.value == recorded.original) {
                Some(Outcome::Restored)
            } else {
                match restore_setting(
                    &recorded.lifted,
                    current.map(|now| now.value.as_str()),
                    recorded.mr_rule && merged,
                ) {
                    SettingRestore::ChangedLeft => {
                        self.lines
                            .push(ReportLine::ChangedLeft(recorded.name.clone()));
                        Some(Outcome::ChangedLeft)
                    }
                    SettingRestore::MergedLeft => {
                        self.lines
                            .push(ReportLine::MergedLeft(recorded.name.clone()));
                        Some(Outcome::MergedLeft)
                    }
                    SettingRestore::WriteBack => self.write_back(&recorded).await,
                }
            };
            if outcome.is_none() {
                self.lines.push(ReportLine::LeftLifted {
                    setting: recorded.name.clone(),
                    value: recorded.lifted.clone(),
                    call: Self::restore_call(&recorded),
                });
            }
            self.state.settings[index].outcome = outcome;
            let _ = self.save();
        }
    }

    async fn write_back(&mut self, recorded: &RecordedSetting) -> Option<Outcome> {
        let lift = self.run.lift;
        // A stop signal never cuts a restore short.
        let write = ApprovalWrite {
            name: &recorded.name,
            value: &recorded.original,
            stopped: &|| false,
        };
        lift.write_approval(&self.change, write).await.ok()?;
        let back = lift.approval_settings(&self.change).await.ok()?;
        let now = back.iter().find(|setting| setting.name == recorded.name)?;
        if now.value != recorded.original {
            return None;
        }
        if now.rest == recorded.rest {
            Some(Outcome::Restored)
        } else {
            self.lines.push(ReportLine::Differs(recorded.name.clone()));
            Some(Outcome::Differs)
        }
    }

    /// List the other MRs GitLab merged while the settings were lifted.
    async fn merged_in_window(&mut self) {
        let (Some(from), Some(to)) = (self.state.window_opened, self.state.window_closed) else {
            return;
        };
        if let Ok(merged) = self.run.lift.merged_between(&self.change, from, to).await {
            let merged: Vec<u64> = merged.into_iter().filter(|iid| *iid != self.iid).collect();
            if !merged.is_empty() {
                self.merged_window.clone_from(&merged);
                self.lines.push(ReportLine::MergedInWindow(merged));
            }
        }
    }

    /// Set each paused MR's auto-merge again, once every setting is settled.
    async fn restore_paused(&mut self) {
        let lift = self.run.lift;
        let outstanding: Vec<usize> = (0..self.state.paused.len())
            .filter(|index| self.state.paused[*index].outcome.is_none())
            .collect();
        for index in outstanding {
            let paused = self.state.paused[index].clone();
            let outcome = match lift.read_auto_merge(&self.change, paused.iid).await {
                Err(failure) => {
                    self.lines.push(ReportLine::AutoMergeUnresolved {
                        iid: paused.iid,
                        why: failure.to_string(),
                    });
                    None
                }
                Ok(now) if now.state != ChangeState::Open => Some(Outcome::Dropped),
                Ok(now) if now.set => Some(Outcome::Restored),
                Ok(now) if now.head != paused.head => {
                    Some(self.not_set_again(paused.iid, "its head moved").await)
                }
                Ok(_) => self.set_again(&paused).await,
            };
            self.state.paused[index].outcome = outcome;
            let _ = self.save();
        }
    }

    /// Set one paused MR's auto-merge again and read it back. `None` when
    /// that read fails: the MR stays outstanding.
    async fn set_again(&mut self, paused: &PausedMr) -> Option<Outcome> {
        let lift = self.run.lift;
        let why = if let Err(failure) = lift.save_title(&self.change, paused.iid).await {
            format!("its title save was refused: {failure}")
        } else if let Err(failure) = lift
            .set_auto_merge(&self.change, &auto_merge_of(paused))
            .await
        {
            format!("setting it again was refused: {failure}")
        } else {
            match lift.read_auto_merge(&self.change, paused.iid).await {
                Err(failure) => {
                    self.lines.push(ReportLine::AutoMergeUnresolved {
                        iid: paused.iid,
                        why: failure.to_string(),
                    });
                    return None;
                }
                // GitLab merges an MR that is already due.
                Ok(now) if now.state != ChangeState::Open => return Some(Outcome::Restored),
                Ok(now) if now.head != paused.head => "its head moved".to_owned(),
                Ok(now) if now.set => return Some(Outcome::Restored),
                Ok(_) => "it reads back not set".to_owned(),
            }
        };
        Some(self.not_set_again(paused.iid, &why).await)
    }

    async fn not_set_again(&mut self, iid: u64, why: &str) -> Outcome {
        self.lines.push(ReportLine::AutoMergeNotSetAgain {
            iid,
            why: why.to_owned(),
        });
        let body = format!(
            "larch paused this MR's auto-merge for an approval lift on !{} and could not set it again ({why}). Please set auto-merge again.\n",
            self.iid
        );
        self.note(&self.reference(iid), &body).await;
        Outcome::NotSetAgain
    }

    /// Restore everything, as every exit does. Returns whether anything was
    /// left.
    async fn restore(&mut self) -> bool {
        let state = self.run.forge.read_change(&self.change).await.ok();
        let merged = state
            .as_ref()
            .is_some_and(|change| change.state == ChangeState::Merged);
        self.restore_settings(merged).await;
        if state.is_some_and(|change| change.state == ChangeState::Open) {
            let _ = self.run.lift.save_title(&self.change, self.iid).await;
        }
        if self.state.settings_settled() {
            if self.state.window_opened.is_some() && self.state.window_closed.is_none() {
                self.state.window_closed = Some(self.run.clock.now());
            }
            self.merged_in_window().await;
            self.restore_paused().await;
        }
        let _ = self.save();
        let left = self.lines.iter().any(ReportLine::is_left)
            || !self.state.settings_settled()
            || self.state.outstanding_paused().next().is_some();
        if left {
            if let Some(lock) = self.lock.take() {
                lock.keep();
            }
        } else {
            self.state.restored = true;
            let _ = self.save();
            self.lock = None;
        }
        if !self.state.settings.is_empty() && !left {
            let what = self
                .state
                .settings
                .iter()
                .map(|setting| setting.name.clone())
                .collect::<Vec<_>>()
                .join(", ");
            self.lines.push(ReportLine::Restored {
                what,
                seconds: self.state.seconds_lifted().unwrap_or(0),
            });
        }
        // Only a finished restore says so; `approvals restore` posts it later.
        if self.state.noted && !left {
            let body = self.second_note();
            self.note(&self.change.clone(), &body).await;
        }
        left
    }

    fn second_note(&self) -> String {
        let mut note = format!(
            "larch restored the approval settings lifted for this merge. They were lifted for {} seconds.\n",
            self.state.seconds_lifted().unwrap_or(0)
        );
        let left: Vec<&str> = self
            .state
            .settings
            .iter()
            .filter(|setting| setting.outcome == Some(Outcome::MergedLeft))
            .map(|setting| setting.name.as_str())
            .collect();
        if !left.is_empty() {
            let _ = writeln!(note, "Left lifted on this merged MR: {}.", left.join(", "));
        }
        let named = |list: &[u64]| {
            list.iter()
                .map(|iid| format!("!{iid}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !self.state.paused_iids.is_empty() {
            let _ = writeln!(
                note,
                "Auto-merge paused meanwhile: {}.",
                named(&self.state.paused_iids)
            );
        }
        if !self.merged_window.is_empty() {
            let _ = writeln!(
                note,
                "Merged while the settings were lifted: {}.",
                named(&self.merged_window)
            );
        }
        note
    }

    /// Rule 7 to 9: read the settings again, record, note, count, lift,
    /// wait, and merge. The merge's answer once it was sent, else why not.
    async fn lift_and_merge(
        &mut self,
        request: &LiftRequest<'_>,
        base: &str,
        first: &[ApprovalSetting],
    ) -> Result<Result<MergeResult, Failure>, Stop> {
        let run = self.run;
        let head = request.head;
        let names: Vec<String> = first.iter().map(|setting| setting.name.clone()).collect();
        let again = run
            .lift
            .approval_settings(&self.change)
            .await
            .map_err(|failure| format!("the settings can't be read: {failure}"))?;
        let chosen = chosen(&again, &names)?;
        if chosen.len() != first.len()
            || chosen
                .iter()
                .zip(first)
                .any(|(now, then)| now.branches != then.branches || now.value != then.value)
        {
            return Err("the settings changed since they were read".into());
        }
        self.stands(head, base).await?;
        for setting in &chosen {
            self.state.settings.push(RecordedSetting {
                name: setting.name.clone(),
                original: setting.value.clone(),
                lifted: setting.lifted.clone(),
                rest: setting.rest.clone(),
                mr_rule: setting.mr_rule,
                outcome: None,
            });
        }
        self.save()?;
        let lifted: Vec<(String, String)> = chosen
            .iter()
            .map(|setting| (setting.name.clone(), setting.lifted.clone()))
            .collect();
        let note = first_note(
            request.authorization,
            &format!("!{}", self.iid),
            head,
            &lifted,
        );
        run.forge
            .post_comment(&self.change, &note)
            .await
            .map_err(|failure| format!("the first note was refused: {failure}"))?;
        self.state.noted = true;
        self.state.window_opened = Some(run.clock.now());
        self.save()?;
        // The cap was read under the lock before anything was published; the
        // lift is taken just before the first settings write.
        count_lift(&self.count(), head)?;
        for setting in &chosen {
            if (run.signalled)() {
                return Err(INTERRUPTED.into());
            }
            let write = ApprovalWrite {
                name: &setting.name,
                value: &setting.lifted,
                stopped: run.signalled,
            };
            run.lift
                .write_approval(&self.change, write)
                .await
                .map_err(|failure| format!("{} can't be lifted: {failure}", setting.name))?;
            let back = run
                .lift
                .approval_settings(&self.change)
                .await
                .map_err(|failure| format!("{} can't be read back: {failure}", setting.name))?;
            if !back.iter().any(|now| reads_lifted(now, setting)) {
                return Err(format!("{} reads back other than lifted", setting.name).into());
            }
        }
        self.wait_until_owed_none().await?;
        // Pause any MR set to auto-merge since the window opened.
        self.pause_covered(&chosen)
            .await
            .map_err(|why| format!("review-required: {why}"))?;
        self.merge(request, base).await
    }

    /// The MR read now is still the one to merge: open, ready, at `head`,
    /// into `base`, with the target's tip in the head.
    async fn stands(&self, head: &str, base: &str) -> Result<(), Stop> {
        let now = self
            .run
            .forge
            .read_change(&self.change)
            .await
            .map_err(|failure| format!("the MR can't be read: {failure}"))?;
        mergeable_at(&now, head)?;
        if now.base != base {
            return Err(Stop::again(format!("the MR's target is now {}", now.base)));
        }
        if now.behind {
            return Err(Stop::again(super::BASE_ADVANCED));
        }
        Ok(())
    }

    /// The landing's own merge of the MR at its agreed head, in the window, by
    /// its one method and squash flag. The MR is read again just before it.
    async fn merge(
        &self,
        request: &LiftRequest<'_>,
        base: &str,
    ) -> Result<Result<MergeResult, Failure>, Stop> {
        let run = self.run;
        self.stands(request.head, base).await?;
        // Rule 9: the deadline and the signals, again just before the call.
        if self.left() == 0 {
            return Err("the window's cap passed before the merge".into());
        }
        if (run.signalled)() {
            return Err(INTERRUPTED.into());
        }
        let merge = request.merge;
        Ok(run
            .forge
            .merge(request.change, request.head, merge.method, merge.squash)
            .await)
    }

    /// Save the MR's title so GitLab computes its status again, then wait,
    /// within the window, for it to stop owing an approval.
    async fn wait_until_owed_none(&self) -> Result<(), String> {
        let run = self.run;
        run.lift
            .save_title(&self.change, self.iid)
            .await
            .map_err(|failure| format!("the title save was refused: {failure}"))?;
        loop {
            if (run.signalled)() {
                return Err(INTERRUPTED.to_owned());
            }
            if run.forge.approval_owed(&self.change).await == Ok(false) {
                return Ok(());
            }
            let left = self.left();
            if left == 0 {
                return Err("the window's cap passed before the merge".to_owned());
            }
            run.clock.pause(POLL_SECONDS.min(left)).await;
        }
    }
}

/// The MR as read is open, ready and at `head`.
fn mergeable_at(change: &ChangeRequest, head: &str) -> Result<(), Stop> {
    if change.state != ChangeState::Open {
        return Err(Stop::again("not open"));
    }
    if change.draft {
        return Err(Stop::again("not ready"));
    }
    if change.head != head {
        return Err(Stop::again(format!("head moved to {}", change.head)));
    }
    Ok(())
}

/// Rule 4: the MR is open, ready, at `head`, and its live requirement is
/// `lift`. Returns its base and the setting names to lift. Any other
/// requirement is the landing's to judge again: its own check meets the same
/// one, and an MR that owes nothing any more is merged as any other.
async fn check(
    run: &LiftRun<'_>,
    change: ChangeRequest,
    head: &str,
) -> Result<(String, Vec<String>), Stop> {
    let pr = change.reference.as_str();
    mergeable_at(&change, head)?;
    let requirement = run
        .forge
        .approval_requirement(ApprovalTarget::Change {
            change: pr,
            head,
            methods: &[],
        })
        .await
        .map_err(|failure| Stop::again(format!("the requirement can't be read: {failure}")))?;
    match requirement {
        Requirement::Lift(owed) => {
            let names: Option<Vec<String>> = owed.iter().map(owed_name).collect();
            names
                .map(|names| (change.base, names))
                .ok_or_else(|| "an item no GitLab setting lifts".into())
        }
        Requirement::Kept(Kept::Behind) => Err(Stop::again(super::BASE_ADVANCED)),
        other => Err(Stop::again(format!("the requirement is {other}"))),
    }
}

/// Rule 5 and 7: take the project's lock, read the MR's lift count against
/// the cap, check for an earlier run's leftover, and write the state file
/// before any change. Why not, with nothing written and the lock let go.
async fn start<'r, 'a>(
    run: &'r LiftRun<'a>,
    pr: &str,
    head: &str,
) -> Result<Lifting<'r, 'a>, String> {
    let Some((project, iid)) = split_change(pr) else {
        return Err(format!("{pr} is no GitLab MR"));
    };
    let (host, project_id) = run
        .lift
        .project_key(pr)
        .await
        .map_err(|failure| format!("the project can't be read: {failure}"))?;
    if (run.signalled)() {
        return Err(INTERRUPTED.to_owned());
    }
    let dir = &run.settings.state_dir;
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let path = state_path(dir, &host, project_id, &utc(run.clock.now()), run.pid);
    let place = LiftPlace { host, project_id };
    let line = lock_line(run.pid, &path.display().to_string(), run.start);
    let Some(lock) = ApprovalsLock::take(&place.lock(dir), &line, run.holds)? else {
        return Err("another lift holds the project's lock".to_owned());
    };
    if lifts_used(&place.count(dir, iid))? >= run.settings.lifts {
        return Err(cap(run.settings));
    }
    if let Some(earlier) = disk::unrestored(dir, Some((&place.host, project_id)))?.first() {
        return Err(format!(
            "left lifted by an earlier run: {}",
            earlier.display()
        ));
    }
    let mut state = LiftState::new(place.host, project_id, iid, head.to_owned(), run.pid);
    pr.clone_into(&mut state.change);
    if let Err(error) = disk::write_state(&path, &state) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("the state file can't be written: {error}"));
    }
    Ok(Lifting {
        run,
        change: pr.to_owned(),
        project: project.to_owned(),
        iid,
        state,
        path,
        lock: Some(lock),
        lines: Vec::new(),
        merged_window: Vec::new(),
    })
}

/// The report lines as text.
fn texts(lines: &[ReportLine]) -> Vec<String> {
    lines.iter().map(ToString::to_string).collect()
}

/// Merge one MR that owes only an approval by lifting the project's
/// approval settings for that one merge, then restore every setting.
///
/// The merge is the landing's own (`request.merge`), at `request.head`.
/// Anything that stops the lift before the merge is `lifted none`, with no
/// merge sent; a rule-4 refusal, or an MR that changed, also has the landing
/// read the MR again ([`LiftReport::again`]).
/// `still_authorized` is asked under the lock, after the cap, before any
/// change. The caller calls this only after `land --check` said `approval`
/// for that MR at that head.
///
/// A merge call that fails after the lift started is in the report's
/// `merge_failure`, its restore lines kept.
pub async fn merge_lifting_approval(run: &LiftRun<'_>, request: &LiftRequest<'_>) -> LiftReport {
    let (pr, head) = (request.change, request.head);
    let change = match run.forge.read_change(pr).await {
        Ok(change) if change.behind => return Stop::again(super::BASE_ADVANCED).report(),
        Ok(change) => change,
        Err(failure) => return LiftReport::none(format!("the MR can't be read: {failure}")),
    };
    let (base, names) = match check(run, change, head).await {
        Ok(found) => found,
        Err(stop) => return stop.report(),
    };
    let mut lifting = match start(run, pr, head).await {
        Ok(lifting) => lifting,
        Err(why) => return LiftReport::none(why),
    };
    if let Err(why) = (request.still_authorized)().await {
        lifting.state.restored = true;
        let _ = lifting.save();
        return LiftReport::none(format!("no longer authorized: {why}"));
    }
    let first = match run.lift.approval_settings(pr).await {
        Ok(read) => chosen(&read, &names),
        Err(failure) => Err(format!("the settings can't be read: {failure}")),
    };
    let outcome = match first {
        Err(why) => Err(Stop::from(why)),
        Ok(first) => match lifting.pause_covered(&first).await {
            Err(why) => Err(why.into()),
            Ok(()) => lifting.lift_and_merge(request, &base, &first).await,
        },
    };
    let mut lines = Vec::new();
    if !lifting.state.paused_iids.is_empty() {
        lines.push(ReportLine::Paused(lifting.state.paused_iids.clone()));
    }
    let answer = outcome.inspect_err(|stop| {
        lines.push(ReportLine::LiftedNone(stop.why.clone()));
    });
    let again = answer.as_ref().is_err_and(|stop| stop.again);
    let left = lifting.restore().await;
    lines.append(&mut lifting.lines);
    // Once the lift has started, a merge call that fails still returns the
    // report: its restore lines are what `end_left_lifted` reads.
    // The answer is settled only now: its reads must not keep the settings
    // lifted.
    let answer = match answer {
        Ok(sent) => Ok(settle_merge(run.forge, pr, head, MergeCall::Lifted, sent).await),
        Err(stop) => Err(stop.why),
    };
    let (result, merge_failure) = match answer {
        Ok(Ok(answer)) => (answer, None),
        Ok(Err(failure)) => (
            MergeResult::ReviewRequired(Review::new(
                ReviewKind::Approval,
                format!("the merge call failed: {failure}"),
            )),
            Some(failure),
        ),
        Err(why) => (
            MergeResult::ReviewRequired(Review::new(ReviewKind::Approval, why)),
            None,
        ),
    };
    LiftReport {
        result,
        lines: texts(&lines),
        left_lifted: left,
        merge_failure,
        again,
    }
}

/// What `approvals restore` did for one state file: its word and its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub word: RestoreWord,
    /// The MR whose lift the file records; empty when it can't be read.
    pub change: String,
    pub lines: Vec<ReportLine>,
}

/// Restore one state file, as rule 10 does, its second note included:
/// skipped as `under way` while a live process holds its project's lock.
///
/// The restore writes to the MR's recorded path, so it writes only while that
/// path is still the recorded project's.
///
/// # Errors
/// When the state file can't be read or records no MR, or when its MR's path
/// can't be read or belongs to another project now.
pub async fn restore_state(run: &LiftRun<'_>, path: &Path) -> Result<Restored, String> {
    let state = disk::read_state(path)?;
    let already = Restored {
        word: RestoreWord::AlreadyRestored,
        change: state.change.clone(),
        lines: Vec::new(),
    };
    if state.restored {
        return Ok(already);
    }
    let under_way = Restored {
        word: RestoreWord::UnderWay,
        change: state.change.clone(),
        lines: Vec::new(),
    };
    let place = LiftPlace {
        host: state.host.clone(),
        project_id: state.project_id,
    };
    let lock_path = place.lock(&run.settings.state_dir);
    if disk::live_holder(&lock_path, run.holds)?.is_some() {
        return Ok(under_way);
    }
    let Some((project, iid)) = split_change(&state.change) else {
        return Err(format!("{}: no MR is recorded", path.display()));
    };
    let line = lock_line(run.pid, &path.display().to_string(), run.start);
    let Some(lock) = ApprovalsLock::take(&lock_path, &line, run.holds)? else {
        return Ok(under_way);
    };
    // Read again under the lock: another restore may have finished meanwhile.
    let state = disk::read_state(path)?;
    if state.restored {
        return Ok(already);
    }
    let (host, id) = run
        .lift
        .project_key(&state.change)
        .await
        .map_err(|failure| {
            format!(
                "{}: the project of {} can't be read: {failure}",
                path.display(),
                state.change
            )
        })?;
    if host != state.host || id != state.project_id {
        return Err(format!(
            "{}: {project} is now project {id} on {host}, not {} on {}",
            path.display(),
            state.project_id,
            state.host
        ));
    }
    let mut lifting = Lifting {
        run,
        change: state.change.clone(),
        project: project.to_owned(),
        iid,
        state,
        path: path.to_path_buf(),
        lock: Some(lock),
        lines: Vec::new(),
        merged_window: Vec::new(),
    };
    let left = lifting.restore().await;
    if left {
        let paused: Vec<u64> = lifting
            .state
            .outstanding_paused()
            .map(|paused| paused.iid)
            .collect();
        if !paused.is_empty() {
            lifting.lines.insert(0, ReportLine::Paused(paused));
        }
    }
    let word = if left {
        RestoreWord::Left
    } else if lifting
        .lines
        .iter()
        .any(|line| matches!(line, ReportLine::ChangedLeft(_)))
    {
        RestoreWord::ChangedLeft
    } else {
        RestoreWord::Restored
    };
    Ok(Restored {
        word,
        change: lifting.change,
        lines: lifting.lines,
    })
}

/// Restore what earlier lifts left in `change`'s project (#9774), as a
/// landing there does under its project's lock before anything else.
///
/// A holder of the approvals lock whose pid is this process's own is a dead
/// one: this process lifts nothing yet.
pub async fn recover(run: &LiftRun<'_>, change: &str) -> Recovery {
    let mut lines = Vec::new();
    match restore_project(run, change, &mut lines).await {
        Ok(None) => Recovery::Clear(lines),
        Ok(Some(change)) => Recovery::Left {
            change,
            report: LiftReport {
                lines,
                left_lifted: true,
                ..LiftReport::none("left lifted by an earlier run")
            },
        },
        Err(why) => Recovery::Unknown { lines, why },
    }
}

/// Restore each state file of `change`'s project, its report lines added to
/// `lines`. The MR of a lift whose restore didn't finish, which ends it.
///
/// # Errors
/// When the project isn't known to be clean: its state directory, its lock or
/// a state file of it can't be read, a live process lifts or restores there,
/// a file's MR belongs to another project now, or a restore can't be recorded.
async fn restore_project(
    run: &LiftRun<'_>,
    change: &str,
    lines: &mut Vec<String>,
) -> Result<Option<String>, String> {
    let (host, project_id) = run
        .lift
        .project_key(change)
        .await
        .map_err(|failure| format!("the project can't be read: {failure}"))?;
    let holds = |line: &str| holder::pid(line) != Some(run.pid) && (run.holds)(line);
    let run = LiftRun {
        holds: &holds,
        ..*run
    };
    let dir = &run.settings.state_dir;
    let under_way = |what: &Path| format!("a lift or a restore is under way: {}", what.display());
    let project = Some((host.as_str(), project_id));
    for path in disk::unrestored(dir, project)? {
        let restored = restore_state(&run, &path).await?;
        lines.append(&mut texts(&restored.lines));
        match restored.word {
            RestoreWord::UnderWay => return Err(under_way(&path)),
            RestoreWord::Left => return Ok(Some(restored.change)),
            RestoreWord::Restored | RestoreWord::AlreadyRestored | RestoreWord::ChangedLeft => {}
        }
    }
    if let Some(path) = disk::unrestored(dir, project)?.first() {
        return Err(format!("its restore isn't recorded: {}", path.display()));
    }
    let lock = LiftPlace {
        host: host.clone(),
        project_id,
    }
    .lock(dir);
    if disk::live_holder(&lock, run.holds)?.is_some() {
        return Err(under_way(&lock));
    }
    Ok(None)
}
