//! What a lift left behind (#9200).
//!
//! A landing whose lift couldn't restore everything files an issue in the
//! MR's project and ends `blocked left-lifted`, which stops the run. A lift
//! that was restored leaves its `restored` line in the step's note, and its
//! `merged in the window` lines go into the session's report.

use super::super::forge::{LiftReport, RunForge};
use super::super::table::{one_line, project_of};
use std::fmt::Write as _;

/// The issue's title when a setting is left lifted.
pub const SETTING_TITLE: &str = "Approval requirement left lifted";

/// The issue's title when no setting is left lifted.
pub const AUTO_MERGE_TITLE: &str = "Auto-merge left paused by an approval lift";

/// The command that finishes a restore.
const RESTORE: &str = "larch implement-epic approvals restore";

/// One setting a lift left lifted, from its `left lifted` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftSetting {
    pub setting: String,
    pub value: String,
    /// The call that restores it.
    pub call: String,
}

/// What a lift's report says it did not restore.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftBehind {
    pub lifted: Vec<LeftSetting>,
    /// Each `auto-merge unresolved` MR and why.
    pub unresolved: Vec<(u64, String)>,
    /// The MRs the lift paused.
    pub paused: Vec<u64>,
}

/// The iids of a `!<iid>,...` list; a word that is no iid is passed over.
fn iids_of(list: &str) -> Vec<u64> {
    list.split(',')
        .filter_map(|item| item.trim().strip_prefix('!')?.parse().ok())
        .collect()
}

fn iid_list(list: &[u64]) -> String {
    list.iter()
        .map(|iid| format!("!{iid}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The short form of a PR reference: `!12` for `g/p!12`, `#12` for
/// `o/r#12`.
fn short(pr: &str) -> &str {
    pr.rfind(['!', '#']).map_or(pr, |at| &pr[at..])
}

impl LeftBehind {
    /// What `report` left behind: `None` when its restore finished. A
    /// report says something was not restored when it has `left lifted` or
    /// `auto-merge unresolved` lines, or when the lift ended unfinished with
    /// neither.
    #[must_use]
    pub fn of(report: &LiftReport) -> Option<Self> {
        let mut left = Self::default();
        for line in &report.lines {
            let Some((kind, rest)) = line.split_once('\t') else {
                continue;
            };
            match kind {
                "left lifted" => {
                    let mut fields = rest.splitn(3, '\t');
                    if let (Some(setting), Some(value), Some(call)) =
                        (fields.next(), fields.next(), fields.next())
                    {
                        left.lifted.push(LeftSetting {
                            setting: setting.to_owned(),
                            value: value.to_owned(),
                            call: call.to_owned(),
                        });
                    }
                }
                "auto-merge unresolved" => {
                    if let Some((iid, why)) = rest.split_once(": ")
                        && let Some(iid) = iid.strip_prefix('!').and_then(|iid| iid.parse().ok())
                    {
                        left.unresolved.push((iid, why.to_owned()));
                    }
                }
                "paused" => left.paused.extend(iids_of(rest)),
                _ => {}
            }
        }
        (report.left_lifted || !left.lifted.is_empty() || !left.unresolved.is_empty())
            .then_some(left)
    }

    /// The issue's title.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        if self.lifted.is_empty() {
            AUTO_MERGE_TITLE
        } else {
            SETTING_TITLE
        }
    }

    /// The items of the `blocked left-lifted` line, in order: each setting
    /// left lifted, each MR whose auto-merge is unresolved, then the paused
    /// MRs when a setting is left lifted or nothing else is named.
    #[must_use]
    pub fn items(&self) -> Vec<String> {
        let mut items: Vec<String> = self
            .lifted
            .iter()
            .map(|left| format!("{} {} {}", left.setting, left.value, left.call))
            .collect();
        items.extend(
            self.unresolved
                .iter()
                .map(|(iid, why)| format!("!{iid}: {why}")),
        );
        let named_none = self.lifted.is_empty() && self.unresolved.is_empty();
        if !self.paused.is_empty() && (!self.lifted.is_empty() || named_none) {
            items.push(format!("paused {}", iid_list(&self.paused)));
        }
        items
    }

    /// The landing's last line: `blocked left-lifted <PR>: <item>; ...;
    /// issue <issue URL | not filed>`, on one line.
    #[must_use]
    pub fn blocked_line(&self, pr: &str, issue: Option<&str>) -> String {
        let mut items = self.items();
        items.push(format!("issue {}", issue.unwrap_or("not filed")));
        one_line(&format!("blocked left-lifted {pr}: {}", items.join("; ")))
    }

    /// The issue's body for the landing of `pr` by step `step`. It names
    /// this project's MRs alone and no operator words.
    #[must_use]
    pub fn body(&self, pr: &str, step: &str) -> String {
        let lifted = format!(
            "The approval requirement of this project was lifted by `/implement-epic`'s landing of `{}` (step `{step}`), to merge it without an approval",
            short(pr)
        );
        let mut body = String::new();
        if !self.lifted.is_empty() {
            let _ = writeln!(
                body,
                "{lifted}, and the lift couldn't restore all of it. Each setting below still has the value the lift set. Restore it by the call given, then run `{RESTORE}` on the machine that ran the landing, which reads the state it kept.\n"
            );
            for left in &self.lifted {
                let _ = writeln!(
                    body,
                    "- `{}` is `{}`. Restore it: {}",
                    left.setting, left.value, left.call
                );
            }
            if !self.paused.is_empty() {
                let _ = writeln!(
                    body,
                    "\nThe lift paused the auto-merge of these MRs: {}. They stay paused until the requirement is back, when the restore sets each one's auto-merge again.",
                    iid_list(&self.paused).replace(',', ", ")
                );
            }
            if !self.unresolved.is_empty() {
                let _ = writeln!(
                    body,
                    "\nThe auto-merge state of these MRs couldn't be told. Check each one's auto-merge:\n"
                );
                self.unresolved_list(&mut body);
            }
        } else if !self.unresolved.is_empty() {
            let _ = writeln!(
                body,
                "{lifted}. Its settings were restored, but the auto-merge state of the MRs below couldn't be told. Check each one's auto-merge, then run `{RESTORE}` on the machine that ran the landing, which reads the state it kept.\n"
            );
            self.unresolved_list(&mut body);
        } else {
            let _ = writeln!(
                body,
                "{lifted}, and the lift ended before its restore finished. Run `{RESTORE}` on the machine that ran the landing. It reads the state it kept and sets again the auto-merge of each paused MR that is still paused."
            );
        }
        body
    }

    fn unresolved_list(&self, body: &mut String) {
        for (iid, why) in &self.unresolved {
            let _ = writeln!(body, "- !{iid}: {}", one_line(why));
        }
    }
}

/// End a landing whose lift left something behind, with its last line.
///
/// It files the issue in the MR's project, or comments on an open issue
/// there with the same title. `None` when the lift's restore finished. A
/// filing that fails leaves `issue not filed`, its why beside the line; the
/// run stops all the same.
pub async fn end_left_lifted(
    forge: &dyn RunForge,
    step: &str,
    pr: &str,
    report: &LiftReport,
) -> Option<(String, Option<String>)> {
    let left = LeftBehind::of(report)?;
    let issue = match project_of(pr) {
        Some(project) => file(forge, project, left.title(), &left.body(pr, step)).await,
        None => Err(format!("{pr} is no PR reference")),
    };
    let line = left.blocked_line(pr, issue.as_deref().ok());
    Some((line, issue.err()))
}

/// File `body` in `project` as an issue titled `title`, or as a comment on
/// an open one with that title. The issue's URL, else its reference; `Err`
/// says why the filing failed.
async fn file(
    forge: &dyn RunForge,
    project: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    let issue = match forge.find_open_issue(project, title).await {
        Ok(Some(issue)) => {
            forge
                .post_comment(&issue, body)
                .await
                .map_err(|failure| failure.to_string())?;
            issue
        }
        // A lookup that fails files a new issue: the project's maintainers
        // are told either way.
        Ok(None) | Err(_) => forge
            .create_issue(project, title, body, &[])
            .await
            .map_err(|failure| failure.to_string())?,
    };
    Ok(forge
        .read_issue(&issue)
        .await
        .ok()
        .map(|read| read.url)
        .filter(|url| !url.is_empty())
        .unwrap_or(issue))
}

/// The step note a restored lift leaves: `approvals restored <what>,
/// lifted <n>s`, `|` in `<what>` written as `/`.
///
/// It reads `land`'s line (`approvals`, `restored`, `<what>`, `<seconds>`,
/// tab-separated) or a hand-back's `approvals:` line, its tabs written as
/// `|`.
#[must_use]
pub fn restored_note(line: &str) -> Option<String> {
    let line = line.trim().replace('\t', "|");
    let rest = line.strip_prefix("approvals|restored|")?;
    let (what, seconds) = rest.rsplit_once('|')?;
    let seconds: u64 = seconds.trim().parse().ok()?;
    let what = what.trim();
    (!what.is_empty()).then(|| {
        format!(
            "approvals restored {}, lifted {seconds}s",
            what.replace('|', "/")
        )
    })
}

/// A landing's `merged in the window` line as recording prints it:
/// `approvals`, a tab, and the report line. It reads `land`'s line or a
/// hand-back's `approvals:` line, its tabs written as `|`.
#[must_use]
pub fn window_line(line: &str) -> Option<String> {
    let line = line.trim().replace('\t', "|");
    let list = line.strip_prefix("approvals|merged in the window|")?;
    let iids = iids_of(list);
    (!iids.is_empty()).then(|| format!("approvals\tmerged in the window\t{}", iid_list(&iids)))
}

#[cfg(test)]
mod tests;
