//! The lists GitHub CI is judged by, whole and readable or refused (#9769).

use super::{PAGES, text};
use larch_core::forge::LIST_PAGE_SIZES;
use serde_json::Value;
use std::collections::BTreeSet;

/// The most entries read of one CI list.
pub const LIMIT: usize = PAGES * LIST_PAGE_SIZES[0];

/// What makes an entry of a list unusable, as the name of the field that is
/// missing or malformed.
pub type EntryCheck = fn(&Value) -> Result<(), &'static str>;

/// `field` where the entry holds no text under it.
fn worded(entry: &Value, field: &'static str) -> Result<(), &'static str> {
    if text(entry, field).is_empty() {
        return Err(field);
    }
    Ok(())
}

/// `field` where the entry holds no number under it.
fn numbered(entry: &Value, field: &'static str) -> Result<(), &'static str> {
    entry.get(field).and_then(Value::as_u64).ok_or(field)?;
    Ok(())
}

/// A workflow run's state: its status, and once completed its conclusion.
///
/// # Errors
/// The field a verdict needs and the run lacks.
pub fn run_entry(run: &Value) -> Result<(), &'static str> {
    worded(run, "status")?;
    if text(run, "status") == "completed" {
        worded(run, "conclusion")?;
    }
    Ok(())
}

/// [`run_entry`], and what tells whether the run is the default branch's own.
///
/// # Errors
/// As [`run_entry`]; also `event`, and `head_branch` of a push.
pub fn default_run_entry(run: &Value) -> Result<(), &'static str> {
    run_entry(run)?;
    worded(run, "event")?;
    if text(run, "event") == "push" {
        worded(run, "head_branch")?;
    }
    Ok(())
}

/// [`default_run_entry`], and what tells whether the run is a later push.
///
/// # Errors
/// As [`default_run_entry`]; also `workflow_id`, `run_number` and `head_sha`.
pub fn later_run_entry(run: &Value) -> Result<(), &'static str> {
    default_run_entry(run)?;
    numbered(run, "workflow_id")?;
    numbered(run, "run_number")?;
    worded(run, "head_sha")
}

/// A job's name and state.
///
/// # Errors
/// As [`run_entry`]; also `name`.
pub fn job_entry(job: &Value) -> Result<(), &'static str> {
    worded(job, "name")?;
    run_entry(job)
}

/// A commit status's context and state.
///
/// # Errors
/// `context` or `state`.
pub fn status_entry(status: &Value) -> Result<(), &'static str> {
    worded(status, "context")?;
    worded(status, "state")
}

/// The entries a `page` lists under `key`, each one usable, and the size
/// GitHub gives the whole list.
fn entries<'a>(
    page: &'a Value,
    key: &str,
    usable: EntryCheck,
) -> Result<(&'a [Value], u64), String> {
    let listed = page
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("the answer holds no `{key}` list"))?;
    let total = page
        .get("total_count")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("the answer gives no total of `{key}`"))?;
    for entry in listed {
        numbered(entry, "id")
            .and_then(|()| usable(entry))
            .map_err(|field| format!("an entry of `{key}` has no usable `{field}`"))?;
    }
    Ok((listed, total))
}

fn ended(key: &str, read: usize, total: u64) -> String {
    format!("`{key}` ended at {read} of {total}")
}

/// The first `size` entries of a list, or all of a shorter one.
///
/// # Errors
/// Why the page can't be judged: no list or no total, an unusable entry, or
/// fewer or more entries than the total leaves for it.
pub fn first_entries<'a>(
    page: &'a Value,
    key: &str,
    usable: EntryCheck,
    size: usize,
) -> Result<&'a [Value], String> {
    let (listed, total) = entries(page, key, usable)?;
    if listed.len() != usize::try_from(total).unwrap_or(usize::MAX).min(size) {
        return Err(ended(key, listed.len(), total));
    }
    Ok(listed)
}

/// A CI list as its pages come in.
pub struct CiList {
    key: &'static str,
    usable: EntryCheck,
    /// The size GitHub gave with the first page.
    total: Option<u64>,
    seen: BTreeSet<u64>,
    pub rows: Vec<Value>,
}

impl CiList {
    /// The list under `key` of each page, its entries judged by `usable`.
    #[must_use]
    pub fn new(key: &'static str, usable: EntryCheck) -> Self {
        Self {
            key,
            usable,
            total: None,
            seen: BTreeSet::new(),
            rows: Vec::new(),
        }
    }

    /// Take the next `page`, asked for `size` entries: whether the list is
    /// now whole, having as many different entries as GitHub says it has.
    ///
    /// # Errors
    /// Why the list can't be judged: a page that is no list or gives no
    /// total, an unusable entry, an entry listed twice, a total that changed,
    /// is passed or is not reached, or a list over [`LIMIT`].
    pub fn take(&mut self, page: &Value, size: usize) -> Result<bool, String> {
        let key = self.key;
        let (listed, total) = entries(page, key, self.usable)?;
        let first = *self.total.get_or_insert(total);
        if first != total {
            return Err(format!(
                "the total of `{key}` changed from {first} to {total} between two pages"
            ));
        }
        let whole = usize::try_from(total).unwrap_or(usize::MAX);
        if whole > LIMIT {
            return Err(format!(
                "{total} `{key}` are over the limit of {LIMIT} ({PAGES} pages of {})",
                LIST_PAGE_SIZES[0]
            ));
        }
        for entry in listed {
            let id = entry.get("id").and_then(Value::as_u64).unwrap_or(0);
            if !self.seen.insert(id) {
                return Err(format!("`{key}` lists {id} twice"));
            }
        }
        self.rows.extend(listed.iter().cloned());
        let read = self.rows.len();
        if read > whole || (read < whole && listed.len() < size) {
            return Err(ended(key, read, total));
        }
        Ok(read == whole)
    }
}
