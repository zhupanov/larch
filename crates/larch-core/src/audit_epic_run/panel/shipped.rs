//! The installed plugin's text, reviewed when no source commit is to be had.

use sha2::{Digest as _, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// What of the plugin the reviewers read: the skills, with their briefs, and
/// the documents.
const SHIPPED_DIRS: [&str; 2] = ["skills", "docs"];

/// The files of [`SHIPPED_DIRS`] under `root`, relative to it, sorted.
///
/// # Errors
/// Names a directory that can't be read, and a tree that holds no skill.
fn files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let failed = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    let mut found = Vec::new();
    let mut dirs: Vec<PathBuf> = SHIPPED_DIRS.iter().map(PathBuf::from).collect();
    while let Some(dir) = dirs.pop() {
        let path = root.join(&dir);
        for entry in fs::read_dir(&path).map_err(|error| failed(&path, error))? {
            let entry = entry.map_err(|error| failed(&path, error))?;
            let kind = entry.file_type().map_err(|error| failed(&path, error))?;
            let name = dir.join(entry.file_name());
            if kind.is_dir() {
                dirs.push(name);
            } else if kind.is_file() {
                found.push(name);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Copy the shipped text of the plugin at `root` into the new directory `to`.
///
/// # Errors
/// Names a file that can't be read or written.
pub fn copy(root: &Path, to: &Path) -> Result<(), String> {
    for file in files(root)? {
        let target = to.join(&file);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        fs::copy(root.join(&file), &target)
            .map_err(|error| format!("{}: {error}", target.display()))?;
    }
    Ok(())
}

/// The staged head of the shipped tree at `root`:
/// `shipped:<version>:<sha256 of the tree's file list and contents>`.
///
/// # Errors
/// Names a file that can't be read.
pub fn head(version: &str, root: &Path) -> Result<String, String> {
    let mut hash = Sha256::new();
    for file in files(root)? {
        let path = root.join(&file);
        let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        // Each part is ended or measured, so no two trees read as one.
        hash.update(file.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(bytes.len().to_string());
        hash.update([0]);
        hash.update(bytes);
    }
    Ok(format!(
        "shipped:{version}:{}",
        crate::hex_lower(&hash.finalize())
    ))
}

#[cfg(test)]
mod tests {
    use super::{copy, head};
    use std::fs;

    #[test]
    fn a_copy_has_its_trees_head_and_an_edit_changes_it() {
        let dir = tempfile::tempdir().expect("dir"); // lint-tempfile-dir: ok a disposable plugin root
        let root = dir.path().join("plugin");
        for (name, text) in [
            ("skills/a/SKILL.md", "a\n"),
            ("docs/a.md", "d\n"),
            ("bin/larch", "x"),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            fs::write(path, text).expect("file");
        }
        let to = dir.path().join("copy");
        copy(&root, &to).expect("copied");
        assert!(!to.join("bin").exists());
        let whole = head("58.2.0", &root).expect("head");
        assert!(whole.starts_with("shipped:58.2.0:"));
        assert_eq!(head("58.2.0", &to), Ok(whole.clone()));
        fs::write(to.join("docs/a.md"), "e\n").expect("edit");
        assert_ne!(head("58.2.0", &to), Ok(whole));
        fs::remove_dir_all(to.join("docs")).expect("removed");
        assert!(head("58.2.0", &to).is_err());
    }
}
