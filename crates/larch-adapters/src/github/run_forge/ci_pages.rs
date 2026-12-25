//! The lists GitHub CI is judged by, whole and readable or refused (#9769).

use super::{PAGES, text};
use larch_core::{forge::LIST_PAGE_SIZES, implement_epic::ci::Conclusion};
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

/// A run's or job's state: a status GitHub gives, and once completed a
/// conclusion that can be judged, one of a check or in `more`.
fn stated(entry: &Value, more: &[&str]) -> Result<(), &'static str> {
    match text(entry, "status").as_str() {
        "queued" | "pending" | "requested" | "waiting" | "in_progress" => Ok(()),
        "completed" => {
            let conclusion = text(entry, "conclusion");
            let known =
                Conclusion::parse(&conclusion).is_some() || more.contains(&conclusion.as_str());
            known.then_some(()).ok_or("conclusion")
        }
        _ => Err("status"),
    }
}

/// A workflow run's state: its status, and once completed its conclusion.
///
/// # Errors
/// The field a verdict needs and the run lacks, or gives in no known word.
pub fn run_entry(run: &Value) -> Result<(), &'static str> {
    stated(run, &["startup_failure"])
}

/// [`run_entry`], and what the run was started for.
///
/// # Errors
/// As [`run_entry`]; also `event` and `path`.
pub fn started_run_entry(run: &Value) -> Result<(), &'static str> {
    run_entry(run)?;
    worded(run, "event")?;
    worded(run, "path")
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
    stated(job, &[])
}

/// A check run's name and state, as a job's.
///
/// # Errors
/// As [`job_entry`].
pub fn check_run_entry(check: &Value) -> Result<(), &'static str> {
    job_entry(check)
}

/// A commit status's context and state.
///
/// # Errors
/// `context` or `state`.
pub fn status_entry(status: &Value) -> Result<(), &'static str> {
    worded(status, "context")?;
    match text(status, "state").as_str() {
        "success" | "failure" | "error" | "pending" => Ok(()),
        _ => Err("state"),
    }
}

/// An annotation's level and message, which may be empty but not missing.
///
/// # Errors
/// `annotation_level` or `message`.
pub fn annotation_entry(annotation: &Value) -> Result<(), &'static str> {
    match text(annotation, "annotation_level").as_str() {
        "notice" | "warning" | "failure" => {}
        _ => return Err("annotation_level"),
    }
    let message = annotation.get("message").and_then(Value::as_str);
    message.map(|_| ()).ok_or("message")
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

/// Add the entries `listed` under `key` to those `seen`, each a new one.
fn add(seen: &mut BTreeSet<u64>, key: &str, listed: &[Value]) -> Result<(), String> {
    for entry in listed {
        let id = entry.get("id").and_then(Value::as_u64).unwrap_or(0);
        if !seen.insert(id) {
            return Err(format!("`{key}` lists {id} twice"));
        }
    }
    Ok(())
}

fn ended(key: &str, read: usize, total: u64) -> String {
    format!("`{key}` ended at {read} of {total}")
}

/// The first `size` entries of a list, or all of a shorter one.
///
/// # Errors
/// Why the page can't be judged: no list or no total, an unusable entry, an
/// entry listed twice, or fewer or more entries than the total leaves for it.
pub fn first_entries<'a>(
    page: &'a Value,
    key: &str,
    usable: EntryCheck,
    size: usize,
) -> Result<&'a [Value], String> {
    let (listed, total) = entries(page, key, usable)?;
    add(&mut BTreeSet::new(), key, listed)?;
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
        add(&mut self.seen, key, listed)?;
        self.rows.extend(listed.iter().cloned());
        let read = self.rows.len();
        if read > whole || (read < whole && listed.len() < size) {
            return Err(ended(key, read, total));
        }
        Ok(read == whole)
    }
}
