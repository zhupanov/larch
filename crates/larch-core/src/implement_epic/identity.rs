//! A change's identity (#9147): exactly enough of a head's diff against its
//! merge base to say whether a new head makes the change the panel reviewed.
//!
//! An identity covers each file's paths and modes, its added and removed
//! lines in order without their positions, and, for a file with no lines to
//! compare, its blob id. Protocol 2 compares identities with [`same_change`]
//! and a stacked lower head with [`stack_change`]; protocol 1 keeps
//! [`super::landing::same_change`].

use super::forge::{ChangeState, Failure, FailureKind, RunForge};
use super::table::project_of;
use crate::ChildEnvironment;

/// The `git diff` arguments that rebuild a collapsed file's patch.
///
/// They come before `--` and the two content paths. The rebuild runs with
/// [`REBUILD_ENVIRONMENT`] plus `HOME` and `XDG_CONFIG_HOME` set to an empty
/// directory, so no user or system `diff.algorithm` or `diff.context` can
/// change the hunks.
pub const REBUILD_ARGUMENTS: [&str; 6] = [
    "--no-index",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "-U3",
    "--diff-algorithm=myers",
];

/// The fixed configuration switches of a rebuild.
pub const REBUILD_ENVIRONMENT: [(ChildEnvironment, &str); 2] = [
    (ChildEnvironment::GitConfigNoSystem, "1"),
    (ChildEnvironment::GitConfigGlobal, "/dev/null"),
];

/// The blob of an opaque file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Blob {
    Id(String),
    /// The forge gave no id: the file is never the same as anything.
    Unknown,
}

/// One file of an identity.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileIdentity {
    pub old_path: String,
    pub new_path: String,
    /// The mode as the forge gives it; `0` for a side the file is absent on.
    pub old_mode: String,
    pub new_mode: String,
    pub new: bool,
    pub deleted: bool,
    pub renamed: bool,
    /// The `+` and `-` lines in patch order, with their prefix.
    pub lines: Vec<String>,
    /// Set only for an opaque file.
    pub blob: Option<Blob>,
}

impl FileIdentity {
    fn same(&self, other: &Self) -> bool {
        let blobs = match (&self.blob, &other.blob) {
            (None, None) => true,
            (Some(Blob::Id(left)), Some(Blob::Id(right))) => left == right,
            _ => false,
        };
        blobs
            && self.old_path == other.old_path
            && self.new_path == other.new_path
            && self.old_mode == other.old_mode
            && self.new_mode == other.new_mode
            && self.new == other.new
            && self.deleted == other.deleted
            && self.renamed == other.renamed
            && self.lines == other.lines
    }
}

/// A change's identity: its files sorted by `(new_path, old_path)`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Identity {
    files: Vec<FileIdentity>,
}

impl Identity {
    #[must_use]
    pub fn new(mut files: Vec<FileIdentity>) -> Self {
        files.sort_by(|left, right| {
            (&left.new_path, &left.old_path).cmp(&(&right.new_path, &right.old_path))
        });
        Self { files }
    }

    #[must_use]
    pub fn files(&self) -> &[FileIdentity] {
        &self.files
    }
}

/// Whether two identities make the same change: file by file, the paths,
/// modes, flags, ordered lines, and blob are equal. Line order counts;
/// positions do not.
#[must_use]
pub fn same_change(left: &Identity, right: &Identity) -> bool {
    left.files.len() == right.files.len()
        && left
            .files
            .iter()
            .zip(&right.files)
            .all(|(left, right)| left.same(right))
}

/// A file's patch as a forge's comparison gives it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Patch {
    /// The patch text, possibly empty.
    Text(Vec<u8>),
    /// The forge marks the file too large to show.
    TooLarge,
    /// The forge left the patch out; it is rebuilt from raw content.
    Collapsed,
}

/// One file of a forge comparison.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompareFile {
    pub old_path: String,
    pub new_path: String,
    pub old_mode: String,
    pub new_mode: String,
    pub new: bool,
    pub deleted: bool,
    pub renamed: bool,
    pub patch: Patch,
    /// The blob an opaque file would carry, when the comparison gives it.
    pub blob: Option<String>,
}

/// A head compared against its merge base with `from`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Comparison {
    /// The merge base, when the comparison reports it.
    pub merge_base: Option<String>,
    pub files: Vec<CompareFile>,
}

/// The `+` and `-` lines of one file's patch, in order. `None` when the file
/// has no lines to compare: the patch is not UTF-8, says `Binary files …
/// differ`, or has no added or removed line.
#[must_use]
pub fn patch_lines(patch: &[u8]) -> Option<Vec<String>> {
    let text = std::str::from_utf8(patch).ok()?;
    let mut lines = Vec::new();
    let mut in_hunk = false;
    // Split on `\n` alone: a `\r` before it belongs to the line.
    for line in text.split('\n') {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            return None;
        } else if in_hunk && (line.starts_with('+') || line.starts_with('-')) {
            lines.push(line.to_owned());
        }
    }
    (!lines.is_empty()).then_some(lines)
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

/// A rebuild's output from its first `@@` on; empty when there is none.
#[must_use]
pub fn rebuilt_patch(output: &[u8]) -> &[u8] {
    if output.starts_with(b"@@") {
        return output;
    }
    output
        .windows(3)
        .position(|window| window == b"\n@@")
        .map_or(&[], |start| &output[start + 1..])
}

/// The identity of `head` in `change`'s project, against its merge base with
/// `from`: the given commit, else a merged change's recorded base commit,
/// else the change's target branch.
///
/// # Errors
/// A forge failure, a merged change with no recorded base commit, or a
/// comparison the forge may have cut short.
pub async fn change_identity<F: RunForge + ?Sized>(
    forge: &F,
    change: &str,
    head: &str,
    from: Option<&str>,
) -> Result<Identity, Failure> {
    let request = forge.read_change(change).await?;
    let project = project_of(change)
        .ok_or_else(|| Failure::new(FailureKind::Rejected, format!("`{change}` is no change")))?;
    let from = match from {
        Some(from) => from.to_owned(),
        None if request.state == ChangeState::Merged => {
            request.base_commit.clone().ok_or_else(|| {
                Failure::new(
                    FailureKind::Other,
                    format!("merged {change} has no recorded base commit"),
                )
            })?
        }
        None => request.base,
    };
    identity_of(forge, project, &from, head).await
}

/// The identity of `head` in `project` against its merge base with `from`.
///
/// # Errors
/// A forge failure, or a comparison the forge may have cut short.
pub async fn identity_of<F: RunForge + ?Sized>(
    forge: &F,
    project: &str,
    from: &str,
    head: &str,
) -> Result<Identity, Failure> {
    let comparison = forge.compare(project, from, head).await?;
    let mut merge_base = comparison.merge_base;
    let mut files = Vec::with_capacity(comparison.files.len());
    for file in comparison.files {
        let lines = match &file.patch {
            // A forge's patch is a JSON string: a U+FFFD in it may stand for
            // bytes the forge decoded lossily, so the file is opaque.
            Patch::Text(patch) if lossy(patch) => None,
            Patch::Text(patch) => patch_lines(patch),
            Patch::TooLarge => None,
            Patch::Collapsed => {
                let base = base_of(forge, project, from, head, &mut merge_base).await?;
                rebuild(forge, project, &base, head, &file).await?
            }
        };
        let blob = match (&lines, file.blob) {
            (Some(_), _) => None,
            (None, Some(blob)) => Some(Blob::Id(blob)),
            (None, None) => {
                let (path, at) = if file.deleted {
                    let base = base_of(forge, project, from, head, &mut merge_base).await?;
                    (file.old_path.clone(), base)
                } else {
                    (file.new_path.clone(), head.to_owned())
                };
                Some(
                    forge
                        .blob_id(project, &path, &at)
                        .await?
                        .map_or(Blob::Unknown, Blob::Id),
                )
            }
        };
        files.push(FileIdentity {
            old_path: file.old_path,
            new_path: file.new_path,
            old_mode: file.old_mode,
            new_mode: file.new_mode,
            new: file.new,
            deleted: file.deleted,
            renamed: file.renamed,
            lines: lines.unwrap_or_default(),
            blob,
        });
    }
    Ok(Identity::new(files))
}

/// Whether a forge patch holds U+FFFD, the replacement character.
fn lossy(patch: &[u8]) -> bool {
    patch
        .windows(3)
        .any(|window| window == "\u{FFFD}".as_bytes())
}

async fn base_of<F: RunForge + ?Sized>(
    forge: &F,
    project: &str,
    from: &str,
    head: &str,
    known: &mut Option<String>,
) -> Result<String, Failure> {
    if let Some(base) = known {
        return Ok(base.clone());
    }
    let base = forge
        .merge_base(project, from, head)
        .await?
        .ok_or_else(|| {
            Failure::new(
                FailureKind::Other,
                format!("{head} has no merge base with {from}"),
            )
        })?;
    *known = Some(base.clone());
    Ok(base)
}

/// Rebuild a collapsed file's lines from its raw content: the old path's at
/// the merge base (none for a new file) and the new path's at the head (none
/// for a deleted file). `None` when it cannot be rebuilt.
async fn rebuild<F: RunForge + ?Sized>(
    forge: &F,
    project: &str,
    base: &str,
    head: &str,
    file: &CompareFile,
) -> Result<Option<Vec<String>>, Failure> {
    let old = if file.new {
        None
    } else {
        match forge.raw_file(project, &file.old_path, base).await? {
            Some(content) => Some(content),
            None => return Ok(None),
        }
    };
    let new = if file.deleted {
        None
    } else {
        match forge.raw_file(project, &file.new_path, head).await? {
            Some(content) => Some(content),
            None => return Ok(None),
        }
    };
    let output = forge.rebuild_patch(old.as_deref(), new.as_deref()).await?;
    Ok(patch_lines(rebuilt_patch(&output)))
}

/// One PR of a step, as the run recorded it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepPr {
    pub change: String,
    /// The head the panel reviewed.
    pub reviewed: String,
    /// The merge commit, while the run has one on record.
    pub merge_commit: Option<String>,
}

/// What [`stack_change`] found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StackResult {
    /// The head makes the reviewed change.
    Same,
    /// The head makes the change of this upper PR's reviewed head.
    Stacked(String),
    Differs,
}

/// Whether `pr`'s `head` makes its reviewed change, or the change of the
/// reviewed head of an upper PR of the step that stacked on it, merged in.
///
/// The chain starts at this PR's source `(project, branch, reviewed head)`.
/// A merged PR of the step whose target `(project, branch)` is the source of
/// a PR in the chain joins it when its reviewed head contains that PR's
/// reviewed head. Each joined PR's reviewed head is compared with `head`
/// from `from`; the first that matches gives `Stacked`. The other PRs'
/// states are read fresh on every call.
///
/// # Errors
/// A forge failure.
pub async fn stack_change<F: RunForge + ?Sized>(
    forge: &F,
    step: &[StepPr],
    pr: &str,
    reviewed: &str,
    head: &str,
    from: Option<&str>,
) -> Result<StackResult, Failure> {
    let head_identity = change_identity(forge, pr, head, from).await?;
    if same_change(
        &change_identity(forge, pr, reviewed, from).await?,
        &head_identity,
    ) {
        return Ok(StackResult::Same);
    }
    let this = forge.read_change(pr).await?;
    let mut chain = vec![(this.source_project, this.branch, reviewed.to_owned())];
    let mut merged = Vec::new();
    for item in step.iter().filter(|item| item.change != pr) {
        let view = forge.read_change(&item.change).await?;
        if item.merge_commit.is_some() || view.state == ChangeState::Merged {
            merged.push((item, view));
        }
    }
    let mut taken: Vec<&StepPr> = Vec::new();
    loop {
        let mut grew = false;
        for (item, view) in &merged {
            if taken.iter().any(|done| done.change == item.change) {
                continue;
            }
            let Some(project) = project_of(&item.change) else {
                continue;
            };
            let Some(lower) = chain
                .iter()
                .find(|(source, branch, _)| {
                    source.as_deref() == Some(project) && *branch == view.base
                })
                .map(|(_, _, lower)| lower.clone())
            else {
                continue;
            };
            let base = forge.merge_base(project, &lower, &item.reviewed).await?;
            if base.as_deref() == Some(lower.as_str()) {
                chain.push((
                    view.source_project.clone(),
                    view.branch.clone(),
                    item.reviewed.clone(),
                ));
                taken.push(item);
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    for item in taken {
        let upper = change_identity(forge, pr, &item.reviewed, from).await?;
        if same_change(&upper, &head_identity) {
            return Ok(StackResult::Stacked(item.change.clone()));
        }
    }
    Ok(StackResult::Differs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(path: &str, text: &str) -> Identity {
        Identity::new(vec![FileIdentity {
            old_path: path.to_owned(),
            new_path: path.to_owned(),
            old_mode: "100644".to_owned(),
            new_mode: "100644".to_owned(),
            lines: patch_lines(text.as_bytes()).unwrap_or_default(),
            ..FileIdentity::default()
        }])
    }

    #[test]
    fn lines_keep_their_order_and_drop_positions_context_and_markers() {
        let reviewed = identity(
            "x",
            "@@ -1,3 +1,3 @@\n ctx\n-old\n+one\n+two\n\\ No newline at end of file\n",
        );
        assert_eq!(reviewed.files()[0].lines, ["-old", "+one", "+two"]);
        let moved = identity("x", "@@ -41,3 +41,3 @@\n other\n-old\n+one\n+two\n");
        assert!(same_change(&reviewed, &moved), "a moved hunk is the same");
        let swapped = identity("x", "@@ -1,3 +1,3 @@\n ctx\n-old\n+two\n+one\n");
        assert!(!same_change(&reviewed, &swapped), "swapped lines differ");
        assert!(!same_change(
            &reviewed,
            &identity("y", "@@ -1 +1 @@\n-old\n+one\n+two\n")
        ));
        assert_eq!(
            patch_lines(b"@@ -1 +1 @@\n-a\r\n+a\n").as_deref(),
            Some(&["-a\r".to_owned(), "+a".to_owned()][..]),
            "a carriage return belongs to its line"
        );
        assert_eq!(
            patch_lines(b"@@ -1 +1 @@\n---- a/x\n++++ b/x\n").as_deref(),
            Some(&["---- a/x".to_owned(), "++++ b/x".to_owned()][..])
        );
    }

    #[test]
    fn opaque_patches_have_no_lines() {
        assert_eq!(patch_lines(b""), None);
        assert_eq!(patch_lines(b"Binary files a/x and b/x differ\n"), None);
        assert_eq!(patch_lines(b"@@ -1 +1 @@\n-caf\xe9\n"), None);
        assert_eq!(patch_lines(b"+before any hunk\n"), None);
        assert_eq!(
            rebuilt_patch(b"diff --git a/o b/n\n--- a/o\n+++ b/n\n@@ -1 +1 @@\n-a\n"),
            b"@@ -1 +1 @@\n-a\n"
        );
        assert_eq!(rebuilt_patch(b"@@ -1 +1 @@\n"), b"@@ -1 +1 @@\n");
        assert_eq!(rebuilt_patch(b"Binary files a and b differ\n"), b"");
        assert_eq!(base64_content("YWI=\nYw==").as_deref(), None);
        assert_eq!(base64_content("YWJj\nZA==").as_deref(), Some(&b"abcd"[..]));
        assert_eq!(base64_content("").as_deref(), Some(&b""[..]));
    }

    #[test]
    fn blobs_modes_and_flags_count_and_files_sort_by_path() {
        let blob = |blob: Option<Blob>| {
            Identity::new(vec![FileIdentity {
                new_path: "x".to_owned(),
                blob,
                ..FileIdentity::default()
            }])
        };
        let known = blob(Some(Blob::Id("b1".to_owned())));
        assert!(same_change(&known, &known.clone()));
        assert!(!same_change(&known, &blob(Some(Blob::Id("b2".to_owned())))));
        assert!(!same_change(
            &blob(Some(Blob::Unknown)),
            &blob(Some(Blob::Unknown))
        ));
        assert!(!same_change(&known, &blob(None)));
        let mut renamed = known.files()[0].clone();
        renamed.renamed = true;
        assert!(!same_change(&known, &Identity::new(vec![renamed])));
        let sorted = Identity::new(vec![
            FileIdentity {
                new_path: "b".to_owned(),
                ..FileIdentity::default()
            },
            FileIdentity {
                new_path: "a".to_owned(),
                old_path: "z".to_owned(),
                ..FileIdentity::default()
            },
            FileIdentity {
                new_path: "a".to_owned(),
                old_path: "c".to_owned(),
                ..FileIdentity::default()
            },
        ]);
        let order: Vec<(&str, &str)> = sorted
            .files()
            .iter()
            .map(|file| (file.new_path.as_str(), file.old_path.as_str()))
            .collect();
        assert_eq!(order, [("a", "c"), ("a", "z"), ("b", "")]);
        assert!(!same_change(&sorted, &known));
    }
}
