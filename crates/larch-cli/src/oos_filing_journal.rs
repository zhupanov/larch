//! Durable receipts for the issues one `oos file` run creates.
//!
//! A receipt is saved before its create, so a killed run leaves the key that
//! finds the issue on the forge. Issues that stand for the same records form one
//! group: a record is covered only while every part of its group is completed.
//! Everything else is unfinished work, which keeps the disposition gate closed.

use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use jiff::Timestamp;
use larch_core::{FiledIssue, FilingSlot, timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{oos_commands::atomic_write, oos_file_commands::FilingGateway};

/// The journal's name in the session directory.
pub const JOURNAL_FILE: &str = "oos-filing-journal.json";
/// Bytes a published body part keeps free for its hidden key.
pub const KEY_MARKER_BYTES: usize = 80;

/// How far one issue got.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptState {
    /// The create was sent, or was about to be; the forge decides.
    Creating,
    /// The issue exists; its label and its links are not proven.
    Created,
    /// The issue exists with its label and its links.
    Completed,
    /// The close was sent and is not proven.
    Closing,
    /// The issue is closed or never existed.
    Withdrawn,
}

/// One issue this run created or tried to create.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    key: String,
    group: String,
    part: usize,
    parts: usize,
    repo: String,
    title: String,
    source_ids: Vec<String>,
    priority: bool,
    blocked_by: Vec<u64>,
    started_at: String,
    number: u64,
    url: String,
    state: ReceiptState,
}

/// Which create a receipt is opened for.
pub struct Intent<'a> {
    /// The group the part belongs to.
    pub group: &'a str,
    /// The one-based part.
    pub part: usize,
    /// How many parts the group has.
    pub parts: usize,
    /// The repository the issue is filed in.
    pub repo: &'a str,
    /// The issue title.
    pub title: &'a str,
    /// The records the group stands for.
    pub slot: &'a FilingSlot,
    /// Every issue that must block this one.
    pub blocked_by: Vec<u64>,
}

/// Why an issue that exists could not be completed.
#[derive(Debug)]
pub enum FinishFailure {
    /// The high-risk label was refused.
    Label(String),
    /// A dependency edge was refused.
    Link(String),
    /// The receipt could not be saved.
    Save(String),
}

impl FinishFailure {
    /// The refusal's own text.
    pub fn message(&self) -> &str {
        match self {
            Self::Label(error) | Self::Link(error) | Self::Save(error) => error,
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    /// The source ids that no pass has filed or seen disposed of.
    pending: BTreeSet<String>,
    /// The pending ids whose text a held pass kept privately. One that then
    /// leaves the accepted files was disposed of there.
    #[serde(default)]
    held: BTreeSet<String>,
    receipts: Vec<Receipt>,
}

/// One session's receipts.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    document: Document,
    /// How many receipts earlier passes left; the later ones are this pass's.
    loaded: usize,
    /// The pending ids whose record this pass could not find any more.
    lost: BTreeSet<String>,
}

impl Journal {
    /// Read the session's journal; a missing one is empty.
    ///
    /// # Errors
    ///
    /// Returns why a journal that exists can't be read.
    pub fn load(tmpdir: &Path) -> Result<Self, String> {
        let path = tmpdir.join(JOURNAL_FILE);
        let document = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| format!("{JOURNAL_FILE} cannot be read: {error}"))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Document::default(),
            Err(error) => return Err(format!("{JOURNAL_FILE} cannot be read: {error}")),
        };
        Ok(Self {
            path,
            loaded: document.receipts.len(),
            document,
            lost: BTreeSet::new(),
        })
    }

    fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.document).map_err(|e| e.to_string())?;
        atomic_write(&self.path, &format!("{text}\n"))
            .map_err(|error| format!("{JOURNAL_FILE} cannot be written: {error}"))
    }

    /// Record the source ids this pass found unfiled.
    ///
    /// An earlier id stays pending until `accounted` knows its record or a held
    /// pass was disposed of. This pass must not clear the run while one is lost.
    pub fn set_pending(
        &mut self,
        mut pending: BTreeSet<String>,
        accounted: impl Fn(&str) -> bool,
    ) -> Result<(), String> {
        self.lost = self
            .document
            .pending
            .difference(&pending)
            .filter(|id| !accounted(id) && !self.document.held.contains(*id))
            .cloned()
            .collect();
        pending.extend(self.lost.iter().cloned());
        if self.document.pending == pending && self.document.held.is_empty() {
            return Ok(());
        }
        self.document.pending = pending;
        self.document.held.clear();
        self.save()
    }

    /// Record that a held pass kept the text of `ids` for private disposition.
    pub fn hold(&mut self, ids: &BTreeSet<String>) -> Result<(), String> {
        let before = self.document.held.len();
        let held: Vec<String> = self.document.pending.intersection(ids).cloned().collect();
        self.document.held.extend(held);
        if self.document.held.len() == before {
            return Ok(());
        }
        self.save()
    }

    /// The pending ids whose record this pass could not find any more.
    pub const fn lost(&self) -> &BTreeSet<String> {
        &self.lost
    }

    /// Whether this run never created anything.
    pub const fn is_empty(&self) -> bool {
        self.document.receipts.is_empty()
    }

    fn members(&self, group: &str) -> impl Iterator<Item = (usize, &Receipt)> {
        self.document
            .receipts
            .iter()
            .enumerate()
            .filter(move |(_index, receipt)| receipt.group == group)
    }

    /// Whether every part of the group is in one of `states`.
    fn whole(&self, group: &str, states: &[ReceiptState]) -> bool {
        let parts: BTreeSet<usize> = self
            .members(group)
            .filter(|(_index, receipt)| states.contains(&receipt.state))
            .map(|(_index, receipt)| receipt.part)
            .collect();
        self.members(group)
            .next()
            .is_some_and(|(_index, receipt)| parts.len() == receipt.parts)
    }

    fn complete(&self, group: &str) -> bool {
        self.whole(group, &[ReceiptState::Completed])
    }

    /// The groups that hold an issue whose end nobody proved.
    fn unresolved(&self) -> Vec<String> {
        let mut groups: Vec<String> = Vec::new();
        for receipt in &self.document.receipts {
            if receipt.state != ReceiptState::Withdrawn
                && !groups.contains(&receipt.group)
                && !self.complete(&receipt.group)
            {
                groups.push(receipt.group.clone());
            }
        }
        groups
    }

    /// Whether accepted work is incomplete, withdrawn or unresolved.
    ///
    /// `accepted` names the records the accepted files still hold. A held one
    /// that left them was disposed of privately.
    pub fn unfinished(&self, accepted: &BTreeSet<String>) -> bool {
        let covered: HashSet<&String> = self
            .document
            .receipts
            .iter()
            .filter(|receipt| self.complete(&receipt.group))
            .flat_map(|receipt| &receipt.source_ids)
            .collect();
        !self.unresolved().is_empty()
            || self.document.pending.iter().any(|id| {
                !covered.contains(id) && (accepted.contains(id) || !self.document.held.contains(id))
            })
    }

    /// The issues whose whole group is completed, in creation order.
    pub fn completed(&self) -> Vec<FiledIssue> {
        self.document
            .receipts
            .iter()
            .filter(|receipt| self.complete(&receipt.group))
            .map(|receipt| {
                let primary = receipt.source_ids.first().cloned().unwrap_or_default();
                let first = receipt.part == 1;
                FiledIssue {
                    title: receipt.title.clone(),
                    url: receipt.url.clone(),
                    duplicate: false,
                    stable_id: if first {
                        primary
                    } else {
                        format!("{primary}:part{}", receipt.part)
                    },
                    source_stable_ids: if first {
                        receipt.source_ids.clone()
                    } else {
                        Vec::new()
                    },
                    priority: receipt.priority,
                }
            })
            .collect()
    }

    /// The URLs of the issues this run closed again.
    pub fn withdrawn_urls(&self) -> Vec<String> {
        self.document
            .receipts
            .iter()
            .filter(|receipt| receipt.state == ReceiptState::Withdrawn && !receipt.url.is_empty())
            .map(|receipt| receipt.url.clone())
            .collect()
    }

    /// The URLs of the issues that may still be open without being finished.
    pub fn unresolved_urls(&self) -> Vec<String> {
        self.unresolved()
            .iter()
            .flat_map(|group| self.members(group))
            .filter(|(_index, receipt)| {
                receipt.state != ReceiptState::Withdrawn && !receipt.url.is_empty()
            })
            .map(|(_index, receipt)| receipt.url.clone())
            .collect()
    }

    /// Name the group for one more attempt at the same records.
    pub fn next_group(&self, run_id: &str, repo: &str, slot: &FilingSlot) -> String {
        let attempts: HashSet<&String> = self
            .document
            .receipts
            .iter()
            .filter(|receipt| receipt.repo == repo && receipt.source_ids == slot.source_ids)
            .map(|receipt| &receipt.group)
            .collect();
        digest(&[
            repo,
            run_id,
            &slot.source_ids.join("\n"),
            &attempts.len().to_string(),
        ])
    }

    /// Save the receipt of a create that is about to be sent.
    pub fn begin(&mut self, intent: Intent<'_>) -> Result<usize, String> {
        self.document.receipts.push(Receipt {
            key: part_key(intent.group, intent.part),
            group: intent.group.to_owned(),
            part: intent.part,
            parts: intent.parts,
            repo: intent.repo.to_owned(),
            title: intent.title.to_owned(),
            source_ids: intent.slot.source_ids.clone(),
            priority: intent.slot.priority,
            blocked_by: intent.blocked_by,
            started_at: timestamp::utc_seconds_z(Timestamp::now()),
            number: 0,
            url: String::new(),
            state: ReceiptState::Creating,
        });
        if let Err(error) = self.save() {
            // Nothing was sent, so nothing is uncertain.
            let _unsent = self.document.receipts.pop();
            return Err(error);
        }
        Ok(self.document.receipts.len() - 1)
    }

    /// Save that the issue exists.
    pub fn created(&mut self, index: usize, number: u64, url: &str) -> Result<(), String> {
        let receipt = &mut self.document.receipts[index];
        receipt.number = number;
        url.clone_into(&mut receipt.url);
        receipt.state = ReceiptState::Created;
        self.save()
    }

    /// Label and link one issue that exists, then save that it is complete.
    pub fn finish(
        &mut self,
        gateway: &dyn FilingGateway,
        index: usize,
    ) -> Result<(), FinishFailure> {
        let receipt = &self.document.receipts[index];
        if receipt.priority {
            gateway
                .apply_priority_label(&receipt.repo, &receipt.url)
                .map_err(FinishFailure::Label)?;
        }
        for blocker in &receipt.blocked_by {
            gateway
                .link_blocked_by(&receipt.repo, receipt.number, *blocker)
                .map_err(FinishFailure::Link)?;
        }
        self.advance(index, ReceiptState::Completed)
            .map_err(FinishFailure::Save)
    }

    /// Save one receipt's new state, or leave the receipt as it is saved.
    fn advance(&mut self, index: usize, state: ReceiptState) -> Result<(), String> {
        let saved = std::mem::replace(&mut self.document.receipts[index].state, state);
        self.save()
            .inspect_err(|_error| self.document.receipts[index].state = saved)
    }

    /// Ask the forge what became of an issue nobody proved.
    ///
    /// The issue list lags behind a create, so the pass that sent one can't
    /// prove its absence. Only a later pass can.
    fn locate(&mut self, gateway: &dyn FilingGateway, index: usize) -> Result<(), String> {
        let receipt = &self.document.receipts[index];
        let (number, url, open) = match receipt.state {
            ReceiptState::Withdrawn | ReceiptState::Completed => return Ok(()),
            ReceiptState::Creating => {
                match gateway.find_by_key(
                    &receipt.repo,
                    &key_marker(&receipt.key),
                    &receipt.started_at,
                )? {
                    Some(found) => (found.number, found.url, found.open),
                    None if index >= self.loaded => {
                        return Err(
                            "the create is not proven; the next pass looks for its issue again"
                                .to_owned(),
                        );
                    }
                    None => (0, String::new(), false),
                }
            }
            ReceiptState::Created | ReceiptState::Closing => (
                receipt.number,
                receipt.url.clone(),
                gateway.is_open(&receipt.repo, receipt.number)?,
            ),
        };
        let receipt = &mut self.document.receipts[index];
        receipt.number = number;
        receipt.url = url;
        receipt.state = if open {
            ReceiptState::Created
        } else {
            ReceiptState::Withdrawn
        };
        self.save()
    }

    /// Close every issue of the groups, and prove it.
    ///
    /// # Errors
    ///
    /// Returns every refusal; an issue whose close is not proven stays
    /// unresolved, and the next pass settles it before it files anything.
    pub fn withdraw(
        &mut self,
        gateway: &dyn FilingGateway,
        groups: &[String],
    ) -> Result<(), String> {
        let mut errors: Vec<String> = Vec::new();
        for index in 0..self.document.receipts.len() {
            if !groups.contains(&self.document.receipts[index].group) {
                continue;
            }
            if let Err(error) = self.withdraw_one(gateway, index) {
                let receipt = &self.document.receipts[index];
                let name = if receipt.url.is_empty() {
                    &receipt.title
                } else {
                    &receipt.url
                };
                errors.push(format!("{name}: {error}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    fn withdraw_one(&mut self, gateway: &dyn FilingGateway, index: usize) -> Result<(), String> {
        if self.document.receipts[index].state == ReceiptState::Creating {
            self.locate(gateway, index)?;
        }
        if self.document.receipts[index].state == ReceiptState::Withdrawn {
            return Ok(());
        }
        // An issue saved as complete would keep its credit after an unsaved close.
        self.advance(index, ReceiptState::Closing)?;
        let receipt = &self.document.receipts[index];
        gateway.close_orphan(&receipt.repo, receipt.number)?;
        self.document.receipts[index].state = ReceiptState::Withdrawn;
        self.save()
    }

    /// Settle every issue an earlier pass left uncertain.
    ///
    /// A group whose every part is open is finished. The rest of any other
    /// group is closed, so its records are filed again.
    ///
    /// # Errors
    ///
    /// Returns why a group could not be settled. Nothing may be filed then.
    pub fn reconcile(&mut self, gateway: &dyn FilingGateway) -> Result<(), String> {
        for group in self.unresolved() {
            let indexes: Vec<usize> = self
                .members(&group)
                .map(|(index, _receipt)| index)
                .collect();
            for index in &indexes {
                self.locate(gateway, *index)?;
            }
            let groups = std::slice::from_ref(&group);
            if !self.whole(&group, &[ReceiptState::Created, ReceiptState::Completed]) {
                self.withdraw(gateway, groups)?;
                continue;
            }
            for index in indexes {
                if self.document.receipts[index].state != ReceiptState::Created {
                    continue;
                }
                if let Err(failure) = self.finish(gateway, index) {
                    let closed = self.withdraw(gateway, groups);
                    return Err(format!(
                        "{}{}",
                        failure.message(),
                        closed.err().map_or_default(|error| format!("\n{error}"))
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Digest the parts of one identity, in letters only.
///
/// Digits could look like a phone number to the outbound redaction.
fn digest(parts: &[&str]) -> String {
    Sha256::digest(parts.join("\0").as_bytes())[..16]
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .map(|nibble| char::from(b'a' + nibble))
        .collect()
}

/// The key of one body part.
fn part_key(group: &str, part: usize) -> String {
    digest(&[group, &part.to_string()])
}

/// The hidden line that carries `key` in an issue body.
fn key_marker(key: &str) -> String {
    format!("<!-- larch:oos-filing {key} -->")
}

/// The hidden tail that names one body part on its issue.
pub fn body_key(group: &str, part: usize) -> String {
    format!("\n{}\n", key_marker(&part_key(group, part)))
}
