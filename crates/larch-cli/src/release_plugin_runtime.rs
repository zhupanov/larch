//! Generation and validation of the runtime-only Claude plugin projection.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use larch_adapters::{GixRepository, PathIntent, RepositoryRoot, read_utf8};

const UNSAFE_REPLACE: &str = "refusing to replace an unsafe plugin projection path";
const UNSAFE_WRITE: &str = "refusing to write an unsafe plugin projection path";
const UNSAFE_DESTINATION: &str = "refusing to generate into an unsafe plugin projection path";

const DIRECT_FILES: &[&str] = &[
    ".claude-plugin/plugin.json",
    "ARCHITECTURE.md",
    "LICENSE",
    "SECURITY.md",
    "docs/analysis-state.md",
    "docs/audit-epic-run.md",
    "docs/ci-latency-evidence.md",
    "docs/configuration-and-permissions.md",
    "docs/dev-hook-audit.md",
    "docs/difficulty-floor-globs.tsv",
    "docs/external-reviewers.md",
    "docs/git-operation-inventory.md",
    "docs/github-service-inventory.md",
    "docs/gitlab-service-inventory.md",
    "docs/google-service-inventory.md",
    "docs/implement-epic.md",
    "docs/installation-and-setup.md",
    "docs/issue-anchored-plan.md",
    "docs/linting.md",
    "docs/progress-reporting.md",
    "docs/review-agents.md",
    "docs/run-log-archive.md",
    "docs/run-log-batches.md",
    "docs/run-log-cli.md",
    "docs/run-log-corpus-audit-2026-08-09.md",
    "docs/run-log-layout-migration-2026-07-24.md",
    "docs/run-log-old-prefix-cleanup-2026-12-01.md",
    "docs/run-logs-required-files.tsv",
    "docs/run-logs.md",
    "docs/rust-async-runtime.md",
    "docs/rust-ci-selection-observation.md",
    "docs/rust-testing.md",
    "docs/security/README.md",
    "docs/skills.md",
    "docs/stall-recovery-report.md",
    "docs/stall-recovery-report-allowlists.tsv",
    "scripts/audit-edit-write.sh",
    "scripts/block-submodule-edit.sh",
    "scripts/check-stale-plugin.sh",
    "scripts/cleanup-sessionstart.sh",
    "scripts/deny-edit-write.sh",
    "scripts/dry-runnable-scripts.tsv",
    "scripts/external-tool-registry.md",
    "scripts/generators.tsv",
    "scripts/hook-anti-read-poll.sh",
    "scripts/hook-deny-run-in-background.sh",
    "scripts/larch.sh",
    "scripts/read-result-env.sh",
    "scripts/resolve-upstream-larch-repo.sh",
    "scripts/sessionstart-health.sh",
    "scripts/sessionstart-statusline.sh",
    "scripts/sleep-seconds.sh",
];

const INDEX_ERROR: &str = "plugin runtime projection requires a readable git index";
const ROOT_ERROR: &str = "plugin runtime projection requires the larch repository root";

pub fn run(output: &Path) -> Result<(), String> {
    let current = std::env::current_dir().map_err(|_| ROOT_ERROR.to_owned())?;
    let root = RepositoryRoot::resolve(Some(&current)).map_err(|_| ROOT_ERROR.to_owned())?;
    generate_projection(&root, output)
}

/// Generate the validated runtime-only projection from `root` into `destination`.
///
/// The single owner of projection generation for both the CLI `--output` mode
/// and the in-process `release stage` worktree call (G-Dup-1). It runs the same
/// [`validate_root`] and [`runtime_paths`] validation before writing the
/// projection into `destination` under the write and cleanup guards.
///
/// # Errors
/// Returns a message when validation fails or a destination path is unsafe.
pub fn generate_projection(root: &RepositoryRoot, destination: &Path) -> Result<(), String> {
    validate_root(root)?;
    let paths = runtime_paths(root)?;
    sync(root, destination, &paths)?;
    let errors = projection_errors(root, destination, &paths)?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn runtime_paths(root: &RepositoryRoot) -> Result<BTreeSet<String>, String> {
    let repository = GixRepository::open(root.path()).map_err(|_| INDEX_ERROR.to_owned())?;
    let tracked = repository
        .tracked_paths()
        .map_err(|_| INDEX_ERROR.to_owned())?;
    let mut selected = BTreeSet::new();

    for tracked_path in tracked {
        let path = String::from_utf8(tracked_path.as_bytes().to_vec())
            .map_err(|_| INDEX_ERROR.to_owned())?;
        if path.is_empty()
            || path.starts_with("plugin/")
            || is_python_path(&path)
            || Path::new(&path)
                .components()
                .any(|part| part.as_os_str() == "__pycache__")
        {
            continue;
        }
        if DIRECT_FILES.contains(&path.as_str())
            || path.starts_with("agents/")
            || (path.starts_with("docs/security/") && is_markdown_path(&path))
            || path.starts_with("hooks/")
            || (path.starts_with("skills/") && !is_test_path(&path))
        {
            selected.insert(path);
        }
    }

    let missing: Vec<&str> = DIRECT_FILES
        .iter()
        .copied()
        .filter(|path| !selected.contains(*path))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "plugin runtime projection inputs are missing: {}",
            missing.join(", ")
        ));
    }

    let unsafe_paths: Vec<&str> = selected
        .iter()
        .filter(|path| root.confine(path, PathIntent::Read).is_err())
        .map(String::as_str)
        .collect();
    if !unsafe_paths.is_empty() {
        return Err(format!(
            "plugin runtime projection inputs are unsafe: {}",
            unsafe_paths.join(", ")
        ));
    }
    validate_skill_security_references(root, &selected)?;
    Ok(selected)
}

fn validate_skill_security_references(
    root: &RepositoryRoot,
    selected: &BTreeSet<String>,
) -> Result<(), String> {
    let mut missing = BTreeSet::new();
    for skill in selected
        .iter()
        .filter(|path| path.starts_with("skills/") && is_markdown_path(path))
    {
        let source = root
            .confine(skill, PathIntent::Read)
            .map_err(|_| format!("plugin runtime projection inputs are unsafe: {skill}"))?;
        let contents = read_utf8(&source)
            .map_err(|_| format!("plugin runtime projection inputs are unreadable: {skill}"))?;
        for reference in focused_security_references(&contents) {
            if !selected.contains(&reference) {
                missing.insert(format!("{skill} -> {reference}"));
            }
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "shipped skill security references are missing: {}",
        missing.into_iter().collect::<Vec<_>>().join(", ")
    ))
}

fn focused_security_references(contents: &str) -> BTreeSet<String> {
    const PREFIX: &str = "docs/security/";
    let mut references = BTreeSet::new();
    let mut remainder = contents;
    while let Some(offset) = remainder.find(PREFIX) {
        let candidate = &remainder[offset..];
        let end = candidate
            .find(|character: char| {
                !character.is_ascii_alphanumeric() && !matches!(character, '/' | '-' | '_' | '.')
            })
            .unwrap_or(candidate.len());
        let candidate = candidate[..end].trim_end_matches('.');
        if candidate.len() > PREFIX.len() {
            references.insert(candidate.to_owned());
        }
        remainder = &remainder[offset + PREFIX.len()..];
    }
    references
}

fn is_markdown_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

fn is_test_path(path: &str) -> bool {
    Path::new(path).components().any(|part| {
        let part = part.as_os_str().to_string_lossy();
        part == "fixtures" || part.starts_with("test-") || part.starts_with("test_")
    })
}

fn is_python_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("py"))
}

fn validate_root(root: &RepositoryRoot) -> Result<(), String> {
    let manifest = root
        .confine(".claude-plugin/plugin.json", PathIntent::Read)
        .map_err(|_| ROOT_ERROR.to_owned())?;
    let payload: serde_json::Value =
        serde_json::from_str(&read_utf8(&manifest).map_err(|_| ROOT_ERROR.to_owned())?)
            .map_err(|_| ROOT_ERROR.to_owned())?;
    if payload.get("name").and_then(serde_json::Value::as_str) != Some("larch")
        || !root.path().join(".git").exists()
    {
        return Err(ROOT_ERROR.to_owned());
    }
    Ok(())
}

fn projection_errors(
    root: &RepositoryRoot,
    projection: &Path,
    expected: &BTreeSet<String>,
) -> Result<Vec<String>, String> {
    match fs::symlink_metadata(projection) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Ok(vec![
                "runtime projection root must be a real directory".to_owned(),
            ]);
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("unable to inspect runtime projection".to_owned()),
    }

    let actual = if projection.is_dir() {
        projection_paths(projection)?
    } else {
        BTreeSet::new()
    };
    let mut errors: Vec<String> = expected
        .difference(&actual)
        .map(|path| format!("missing runtime projection: {path}"))
        .collect();
    errors.extend(
        actual
            .difference(expected)
            .map(|path| format!("unexpected runtime projection: {path}")),
    );
    for path in expected.intersection(&actual) {
        let source = root
            .confine(path, PathIntent::Read)
            .map_err(|_| format!("runtime projection differs from its source: {path}"))?;
        let copy = projection.join(path);
        let matching = fs::symlink_metadata(&copy)
            .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
            && fs::read(source.path()).ok() == fs::read(&copy).ok();
        if !matching {
            errors.push(format!(
                "runtime projection differs from its source: {path}"
            ));
        }
    }
    Ok(errors)
}

fn projection_paths(projection: &Path) -> Result<BTreeSet<String>, String> {
    let mut paths = BTreeSet::new();
    collect_projection_paths(projection, projection, &mut paths)?;
    Ok(paths)
}

fn collect_projection_paths(
    root: &Path,
    directory: &Path,
    paths: &mut BTreeSet<String>,
) -> Result<(), String> {
    for entry in
        fs::read_dir(directory).map_err(|_| "unable to inspect runtime projection".to_owned())?
    {
        let entry = entry.map_err(|_| "unable to inspect runtime projection".to_owned())?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| "unable to inspect runtime projection".to_owned())?;
        if metadata.file_type().is_symlink() || metadata.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "unable to inspect runtime projection".to_owned())?;
            paths.insert(
                relative
                    .to_str()
                    .ok_or_else(|| "unable to inspect runtime projection".to_owned())?
                    .replace(std::path::MAIN_SEPARATOR, "/"),
            );
        } else if metadata.is_dir() {
            collect_projection_paths(root, &path, paths)?;
        }
    }
    Ok(())
}

/// Write the projection `paths` into `destination`.
///
/// When `destination` is the `plugin/` directory directly below `root`, the
/// existing `root.confine(...)` write and cleanup guards apply. Any other
/// destination is an external tree (the CLI `--output DIR` mode), replaced and
/// written under destination-anchored symlink guards instead.
fn sync(root: &RepositoryRoot, destination: &Path, paths: &BTreeSet<String>) -> Result<(), String> {
    if destination == root.path().join("plugin") {
        sync_confined(root, destination, paths)
    } else {
        validate_external_destination(root, destination)?;
        sync_external(root, destination, paths)
    }
}

fn validate_external_destination(root: &RepositoryRoot, destination: &Path) -> Result<(), String> {
    if !destination.is_absolute() {
        return Err(UNSAFE_DESTINATION.to_owned());
    }
    let resolved = match destination.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = destination
                .parent()
                .ok_or_else(|| UNSAFE_DESTINATION.to_owned())?
                .canonicalize()
                .map_err(|_| UNSAFE_DESTINATION.to_owned())?;
            let name = destination
                .file_name()
                .ok_or_else(|| UNSAFE_DESTINATION.to_owned())?;
            parent.join(name)
        }
        Err(_) => return Err(UNSAFE_DESTINATION.to_owned()),
    };
    let repository = root
        .path()
        .canonicalize()
        .map_err(|_| UNSAFE_DESTINATION.to_owned())?;
    let target = repository.join("target");
    let is_target_child = resolved
        .strip_prefix(&target)
        .is_ok_and(|relative| relative.components().next().is_some());
    if repository.starts_with(&resolved) || (resolved.starts_with(&repository) && !is_target_child)
    {
        return Err(UNSAFE_DESTINATION.to_owned());
    }
    Ok(())
}

fn sync_confined(
    root: &RepositoryRoot,
    destination: &Path,
    paths: &BTreeSet<String>,
) -> Result<(), String> {
    if let Ok(metadata) = fs::symlink_metadata(destination) {
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || destination.parent() != Some(root.path())
        {
            return Err(UNSAFE_REPLACE.to_owned());
        }
        let confined = root
            .confine(destination, PathIntent::Cleanup)
            .map_err(|_| UNSAFE_REPLACE.to_owned())?;
        ensure_real_tree(destination)?;
        confined
            .revalidate()
            .map_err(|_| UNSAFE_REPLACE.to_owned())?;
        fs::remove_dir_all(confined.path()).map_err(|_| UNSAFE_REPLACE.to_owned())?;
    }
    for path in paths {
        copy_runtime_path_confined(root, destination, path)?;
    }
    Ok(())
}

fn sync_external(
    root: &RepositoryRoot,
    destination: &Path,
    paths: &BTreeSet<String>,
) -> Result<(), String> {
    match fs::symlink_metadata(destination) {
        // `symlink_metadata` never follows the link, so a symlink reports
        // `is_dir() == false` and falls through to the unsafe catch-all.
        Ok(metadata) if metadata.is_dir() => {
            ensure_real_tree(destination)?;
            fs::remove_dir_all(destination).map_err(|_| UNSAFE_REPLACE.to_owned())?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) | Err(_) => return Err(UNSAFE_REPLACE.to_owned()),
    }
    fs::create_dir(destination).map_err(|_| UNSAFE_DESTINATION.to_owned())?;
    for path in paths {
        copy_runtime_path_external(root, destination, path)?;
    }
    Ok(())
}

fn ensure_real_tree(directory: &Path) -> Result<(), String> {
    for entry in fs::read_dir(directory)
        .map_err(|_| "refusing to replace an unsafe plugin projection path".to_owned())?
    {
        let entry =
            entry.map_err(|_| "refusing to replace an unsafe plugin projection path".to_owned())?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| "refusing to replace an unsafe plugin projection path".to_owned())?;
        if metadata.file_type().is_symlink() {
            return Err("refusing to replace an unsafe plugin projection path".to_owned());
        }
        if metadata.is_dir() {
            ensure_real_tree(&path)?;
        } else if !metadata.is_file() {
            return Err("refusing to replace an unsafe plugin projection path".to_owned());
        }
    }
    Ok(())
}

fn copy_runtime_path_confined(
    root: &RepositoryRoot,
    destination_base: &Path,
    path: &str,
) -> Result<(), String> {
    let source = root
        .confine(path, PathIntent::Read)
        .map_err(|_| format!("plugin runtime projection inputs are unsafe: {path}"))?;
    let destination = destination_base.join(path);
    let parent = destination
        .parent()
        .ok_or_else(|| UNSAFE_WRITE.to_owned())?;
    create_real_directories(root.path(), parent)?;
    let destination = root
        .confine(&destination, PathIntent::Write)
        .map_err(|_| UNSAFE_WRITE.to_owned())?;
    fs::copy(source.path(), destination.path()).map_err(|_| UNSAFE_WRITE.to_owned())?;
    destination
        .revalidate()
        .map_err(|_| UNSAFE_WRITE.to_owned())?;
    Ok(())
}

fn copy_runtime_path_external(
    root: &RepositoryRoot,
    destination_base: &Path,
    path: &str,
) -> Result<(), String> {
    let source = root
        .confine(path, PathIntent::Read)
        .map_err(|_| format!("plugin runtime projection inputs are unsafe: {path}"))?;
    let destination = destination_base.join(path);
    let parent = destination
        .parent()
        .ok_or_else(|| UNSAFE_WRITE.to_owned())?;
    create_real_directories(destination_base, parent)?;
    match fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(UNSAFE_WRITE.to_owned()),
    }
    fs::copy(source.path(), &destination).map_err(|_| UNSAFE_WRITE.to_owned())?;
    let written = fs::symlink_metadata(&destination).map_err(|_| UNSAFE_WRITE.to_owned())?;
    if written.file_type().is_symlink() || !written.is_file() {
        return Err(UNSAFE_WRITE.to_owned());
    }
    Ok(())
}

fn create_real_directories(root: &Path, destination: &Path) -> Result<(), String> {
    let relative = destination
        .strip_prefix(root)
        .map_err(|_| "refusing to write an unsafe plugin projection path".to_owned())?;
    let mut current = PathBuf::from(root);
    for component in relative.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&current)
                .map_err(|_| "refusing to write an unsafe plugin projection path".to_owned())?,
            Ok(_) | Err(_) => {
                return Err("refusing to write an unsafe plugin projection path".to_owned());
            }
        }
    }
    Ok(())
}

/// Write a complete, valid set of runtime projection inputs under `root`.
///
/// Shared by this module's fixtures and the `release stage` projection-commit
/// test so both exercise the same `generate_projection` input contract.
#[cfg(test)]
pub fn write_runtime_inputs(root: &Path) {
    let write = |relative: &str, contents: &str| {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("input parent")).expect("create input parent");
        fs::write(path, contents).expect("write runtime input");
    };
    for path in DIRECT_FILES {
        let contents = if *path == ".claude-plugin/plugin.json" {
            "{\"name\":\"larch\",\"version\":\"1.2.3\"}\n"
        } else {
            "runtime\n"
        };
        write(path, contents);
    }
    for (path, contents) in [
        ("agents/reviewer.md", "agent\n"),
        ("hooks/hooks.json", "{}\n"),
        ("skills/implement/SKILL.md", "skill\n"),
        ("docs/security/workflow.md", "focused security\n"),
    ] {
        write(path, contents);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DIRECT_FILES, ROOT_ERROR, focused_security_references, generate_projection, is_python_path,
        projection_errors, runtime_paths, sync, validate_root,
    };
    use larch_adapters::RepositoryRoot;
    use std::{
        collections::BTreeSet,
        ffi::OsStr,
        fs,
        path::{Path, PathBuf},
        process::Command,
    };
    use tempfile::TempDir;

    #[test]
    fn generates_and_validates_the_complete_runtime_projection() {
        let fixture = fixture();
        let root = repository_root(fixture.path());
        let paths = runtime_paths(&root).expect("runtime path selection");

        sync(&root, &root.path().join("plugin"), &paths).expect("projection generation");

        assert_eq!(
            projection_errors(&root, &root.path().join("plugin"), &paths)
                .expect("projection validation"),
            [] as [std::string::String; 0]
        );
        assert!(paths.contains("agents/reviewer.md"));
        assert!(paths.contains("ARCHITECTURE.md"));
        assert!(paths.contains("SECURITY.md"));
        assert!(paths.contains("docs/git-operation-inventory.md"));
        assert!(paths.contains("docs/github-service-inventory.md"));
        assert!(paths.contains("docs/gitlab-service-inventory.md"));
        assert!(paths.contains("docs/google-service-inventory.md"));
        assert!(paths.contains("docs/dev-hook-audit.md"));
        assert!(paths.contains("docs/progress-reporting.md"));
        assert!(paths.contains("docs/run-log-corpus-audit-2026-08-09.md"));
        assert!(paths.contains("docs/run-log-layout-migration-2026-07-24.md"));
        assert!(paths.contains("docs/run-log-old-prefix-cleanup-2026-12-01.md"));
        assert!(paths.contains("docs/rust-async-runtime.md"));
        assert!(paths.contains("docs/rust-ci-selection-observation.md"));
        assert!(paths.contains("docs/rust-testing.md"));
        assert!(paths.contains("docs/security/README.md"));
        assert!(paths.contains("docs/security/workflow.md"));
        assert!(paths.contains("hooks/hooks.json"));
        assert!(paths.contains("scripts/audit-edit-write.sh"));
        assert!(paths.contains("skills/implement/SKILL.md"));
        assert!(!paths.contains("skills/implement/test-helper.md"));
        assert!(!paths.contains("skills/design/scripts/tool.py"));
        assert!(paths.iter().all(|path| !is_python_path(path)));
    }

    #[test]
    fn includes_implement_epic_contract_in_runtime_projection() {
        let fixture = fixture();
        let root = repository_root(fixture.path());

        let paths = runtime_paths(&root).expect("runtime path selection");

        assert!(paths.contains("docs/implement-epic.md"));
    }

    #[test]
    fn includes_audit_epic_run_guide_in_runtime_projection() {
        let fixture = fixture();
        let root = repository_root(fixture.path());

        let paths = runtime_paths(&root).expect("runtime path selection");

        assert!(paths.contains("docs/audit-epic-run.md"));
    }

    #[test]
    fn includes_ci_latency_evidence_in_runtime_projection() {
        let fixture = fixture();
        let root = repository_root(fixture.path());

        let paths = runtime_paths(&root).expect("runtime path selection");

        assert!(paths.contains("docs/ci-latency-evidence.md"));
    }

    #[test]
    fn includes_stall_recovery_contract_in_runtime_projection() {
        let fixture = fixture();
        let root = repository_root(fixture.path());

        let paths = runtime_paths(&root).expect("runtime path selection");

        assert!(paths.contains("docs/stall-recovery-report-allowlists.tsv"));
    }

    #[test]
    fn projects_the_maintenance_skills_under_their_current_names() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let external = tempfile::tempdir().expect("external destination root");
        let destination = external.path().join("plugin");
        generate_projection(&repository_root(&checkout), &destination)
            .expect("checkout projection generation");

        for (name, command) in [
            ("clean-larch", "cleanup run"),
            ("set-up-fork", "forked-repo setup"),
        ] {
            let skill = fs::read_to_string(destination.join(format!("skills/{name}/SKILL.md")))
                .expect("read projected skill");
            assert!(skill.contains(&format!("\nname: {name}\n")), "{name}");
            assert!(
                skill.contains(&format!("/scripts/larch.sh\" {command}")),
                "{name}"
            );
        }
    }

    /// The installed plugin offers each shipped skill and agent of the checkout
    /// and nothing else: no development entry, and no retired one in either root.
    #[test]
    fn projects_exactly_the_shipped_skills_and_agents() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let external = tempfile::tempdir().expect("external destination root");
        let destination = external.path().join("plugin");
        generate_projection(&repository_root(&checkout), &destination)
            .expect("checkout projection generation");

        let shipped = skill_names(&checkout.join("skills"));
        let development = skill_names(&checkout.join(".claude/skills"));
        assert_eq!(skill_names(&destination.join("skills")), shipped);
        assert_eq!(
            agent_names(&destination.join("agents")),
            agent_names(&checkout.join("agents"))
        );
        assert!(!destination.join(".claude").exists());
        assert!(!development.is_empty());
        assert!(shipped.is_disjoint(&development));

        for retired in [
            "agnix-fix",
            "alias",
            "cleanup",
            "combine-issues",
            "deps",
            "larch-size",
            "set-up-forked-open-source-repo",
        ] {
            assert!(!shipped.contains(retired), "{retired}");
            assert!(!development.contains(retired), "{retired}");
        }
        for agents in [checkout.join(".claude/agents"), destination.join("agents")] {
            assert!(!agent_names(&agents).contains("sweep-bug-finder"));
        }
        for (preset, flags) in [
            ("im", "--merge"),
            ("f", "--force --self-review --self-implement"),
            ("fm", "--force --self-review --self-implement --merge"),
        ] {
            let skill = fs::read_to_string(destination.join(format!("skills/{preset}/SKILL.md")))
                .expect("read projected preset");
            assert!(skill.contains("\"larch:implement\""), "{preset}");
            assert!(
                skill.contains(&format!("\"$CONTEXT_FILE\" {flags} $ARGUMENTS")),
                "{preset}"
            );
        }
    }

    /// A permission outlives its skill silently, so each allowed Skill entry
    /// must name a skill that exists. `skill-judge` belongs to another plugin.
    #[test]
    fn skill_permissions_name_only_current_skills() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let shipped = skill_names(&checkout.join("skills"));
        let development = skill_names(&checkout.join(".claude/skills"));
        for document in [
            ".claude/settings.json",
            "docs/configuration-and-permissions.md",
        ] {
            let text = fs::read_to_string(checkout.join(document)).expect("read permissions");
            let entries: Vec<&str> = text
                .lines()
                .filter_map(|line| line.trim().strip_prefix("\"Skill("))
                .filter_map(|line| line.split_once(")\""))
                .map(|(name, _)| name)
                .collect();
            assert!(!entries.is_empty(), "{document}");
            for name in entries {
                let current = name.strip_prefix("larch:").map_or_else(
                    || {
                        shipped.contains(name)
                            || development.contains(name)
                            || matches!(name, "skill-judge" | "skill-judge:skill-judge")
                    },
                    |bare| shipped.contains(bare),
                );
                assert!(current, "{document}: Skill({name})");
            }
        }
    }

    fn skill_names(root: &Path) -> BTreeSet<String> {
        entry_names(root, |path| {
            let document = path.join("SKILL.md");
            document
                .is_file()
                .then(|| path.file_name().zip(Some(document)))
                .flatten()
        })
    }

    fn agent_names(root: &Path) -> BTreeSet<String> {
        entry_names(root, |path| {
            (path.extension()? == "md")
                .then(|| path.file_stem().zip(Some(path.to_path_buf())))
                .flatten()
        })
    }

    /// Name each entry by its path, and require its frontmatter to declare that
    /// name, so a retired name cannot return under another path. The shared
    /// agent base is no agent of its own and declares none.
    fn entry_names(root: &Path, entry: fn(&Path) -> Option<(&OsStr, PathBuf)>) -> BTreeSet<String> {
        fs::read_dir(root)
            .expect("read inventory directory")
            .filter_map(|item| {
                let path = item.expect("inventory entry").path();
                let (name, document) = entry(&path)?;
                let name = name.to_string_lossy().into_owned();
                let text = fs::read_to_string(&document).expect("read inventory document");
                let declared = declared_name(&text);
                if name == "_implementer-base" {
                    assert_eq!(declared, None, "{}", document.display());
                } else {
                    assert_eq!(declared, Some(name.as_str()), "{}", document.display());
                }
                Some(name)
            })
            .collect()
    }

    fn declared_name(document: &str) -> Option<&str> {
        let (frontmatter, _body) = document.strip_prefix("---\n")?.split_once("\n---\n")?;
        frontmatter
            .lines()
            .find_map(|line| line.strip_prefix("name:"))
            .map(str::trim)
    }

    #[test]
    fn generates_the_projection_into_an_external_destination() {
        let fixture = fixture();
        let root = repository_root(fixture.path());
        let paths = runtime_paths(&root).expect("runtime path selection");
        let external = tempfile::tempdir().expect("external destination root");
        let destination = external.path().join("plugin");

        generate_projection(&root, &destination).expect("external projection generation");

        assert_eq!(
            projection_errors(&root, &destination, &paths).expect("projection validation"),
            [] as [std::string::String; 0]
        );

        // A re-run replaces the existing external tree in place and validates.
        generate_projection(&root, &destination)
            .expect("idempotent external projection generation");
        assert_eq!(
            projection_errors(&root, &destination, &paths).expect("projection validation"),
            [] as [std::string::String; 0]
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlinked_external_destination() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let root = repository_root(fixture.path());
        let external = tempfile::tempdir().expect("external destination root");
        let target = external.path().join("target");
        fs::create_dir(&target).expect("symlink target directory");
        let destination = external.path().join("plugin");
        symlink(&target, &destination).expect("symlink external destination");

        assert_eq!(
            generate_projection(&root, &destination),
            Err("refusing to replace an unsafe plugin projection path".to_owned())
        );
    }

    #[test]
    fn confines_repository_local_output_to_a_child_of_target() {
        let fixture = fixture();
        let root = repository_root(fixture.path());
        let ancestor = fixture.path().parent().expect("fixture parent");
        let target = fixture.path().join("target");
        fs::create_dir(&target).expect("target directory");

        for destination in [
            fixture.path().to_path_buf(),
            fixture.path().join("docs"),
            ancestor.to_path_buf(),
            target.clone(),
        ] {
            assert_eq!(
                generate_projection(&root, &destination),
                Err("refusing to generate into an unsafe plugin projection path".to_owned())
            );
        }

        generate_projection(&root, &target.join("plugin-runtime-check"))
            .expect("target child projection generation");
    }

    #[test]
    fn detects_missing_unexpected_and_changed_projection_files() {
        let fixture = fixture();
        let root = repository_root(fixture.path());
        let paths = runtime_paths(&root).expect("runtime path selection");
        sync(&root, &root.path().join("plugin"), &paths).expect("projection generation");
        fs::remove_file(fixture.path().join("plugin/LICENSE")).expect("remove projection file");
        fs::write(
            fixture.path().join("plugin/agents/reviewer.md"),
            "changed\n",
        )
        .expect("change projection file");
        fs::write(fixture.path().join("plugin/unexpected.txt"), "unexpected\n")
            .expect("write unexpected projection file");

        let errors = projection_errors(&root, &root.path().join("plugin"), &paths)
            .expect("projection validation");

        assert!(errors.contains(&"missing runtime projection: LICENSE".to_owned()));
        assert!(errors.contains(&"unexpected runtime projection: unexpected.txt".to_owned()));
        assert!(errors.contains(
            &"runtime projection differs from its source: agents/reviewer.md".to_owned()
        ));
    }

    #[test]
    fn rejects_a_malformed_manifest_before_generation() {
        let fixture = fixture();
        let root = repository_root(fixture.path());
        fs::write(
            fixture.path().join(".claude-plugin/plugin.json"),
            "not json\n",
        )
        .expect("malform manifest");

        assert_eq!(validate_root(&root), Err(ROOT_ERROR.to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_projection_inputs_and_destinations() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let root = repository_root(fixture.path());
        let outside = fixture.path().join("outside");
        fs::write(&outside, "outside\n").expect("write outside target");
        let source = fixture.path().join("LICENSE");
        fs::remove_file(&source).expect("remove source file");
        symlink(&outside, &source).expect("symlink source");
        assert_eq!(
            runtime_paths(&root),
            Err("plugin runtime projection inputs are unsafe: LICENSE".to_owned())
        );

        fs::remove_file(&source).expect("remove source symlink");
        fs::write(&source, "LICENSE\n").expect("restore source file");
        let paths = runtime_paths(&root).expect("runtime path selection");
        fs::remove_dir_all(fixture.path().join("plugin")).expect("remove fixture plugin directory");
        symlink(&outside, fixture.path().join("plugin")).expect("symlink projection");
        assert_eq!(
            projection_errors(&root, &root.path().join("plugin"), &paths),
            Ok(vec![
                "runtime projection root must be a real directory".to_owned()
            ])
        );
        assert_eq!(
            sync(&root, &root.path().join("plugin"), &paths),
            Err("refusing to replace an unsafe plugin projection path".to_owned())
        );
    }

    #[test]
    fn rejects_missing_required_tracked_inputs() {
        let fixture = fixture();
        run_git(fixture.path(), ["rm", "--cached", "LICENSE"]);
        let root = repository_root(fixture.path());

        assert_eq!(
            runtime_paths(&root),
            Err("plugin runtime projection inputs are missing: LICENSE".to_owned())
        );
    }

    #[test]
    fn rejects_missing_required_security_entry_points() {
        let fixture = fixture();
        run_git(
            fixture.path(),
            ["rm", "--cached", "SECURITY.md", "docs/security/README.md"],
        );
        let root = repository_root(fixture.path());

        assert_eq!(
            runtime_paths(&root),
            Err(
                "plugin runtime projection inputs are missing: SECURITY.md, docs/security/README.md"
                    .to_owned()
            )
        );
    }

    #[test]
    fn rejects_missing_required_security_supporting_documents() {
        let fixture = fixture();
        run_git(
            fixture.path(),
            [
                "rm",
                "--cached",
                "docs/ci-latency-evidence.md",
                "docs/dev-hook-audit.md",
                "docs/progress-reporting.md",
                "docs/rust-async-runtime.md",
                "docs/rust-ci-selection-observation.md",
                "docs/rust-testing.md",
            ],
        );
        let root = repository_root(fixture.path());

        assert_eq!(
            runtime_paths(&root),
            Err(
                "plugin runtime projection inputs are missing: docs/ci-latency-evidence.md, docs/dev-hook-audit.md, docs/progress-reporting.md, docs/rust-async-runtime.md, docs/rust-ci-selection-observation.md, docs/rust-testing.md"
                    .to_owned()
            )
        );
    }

    #[test]
    fn rejects_missing_focused_security_references_from_shipped_skills() {
        let fixture = fixture();
        fs::write(
            fixture.path().join("skills/implement/SKILL.md"),
            "Read `${CLAUDE_PLUGIN_ROOT}/docs/security/missing.md` first.\n",
        )
        .expect("write missing security reference");
        let root = repository_root(fixture.path());

        assert_eq!(
            runtime_paths(&root),
            Err(
                "shipped skill security references are missing: skills/implement/SKILL.md -> docs/security/missing.md"
                    .to_owned()
            )
        );
    }

    #[test]
    fn extracts_focused_security_references_with_links_and_anchors() {
        assert_eq!(
            focused_security_references(
                "Read [the policy](../../docs/security/workflow.md#agents), docs/security/artifacts.md, and docs/security/case.MD."
            ),
            BTreeSet::from([
                "docs/security/artifacts.md".to_owned(),
                "docs/security/case.MD".to_owned(),
                "docs/security/workflow.md".to_owned(),
            ])
        );
    }

    #[test]
    fn preserves_invalid_suffixes_for_missing_reference_validation() {
        assert_eq!(
            focused_security_references("Read docs/security/workflow.md.backup."),
            BTreeSet::from(["docs/security/workflow.md.backup".to_owned()])
        );
    }

    fn fixture() -> TempDir {
        let fixture = tempfile::tempdir().expect("fixture directory");
        for path in DIRECT_FILES {
            let contents = if *path == ".claude-plugin/plugin.json" {
                "{\"name\":\"larch\"}\n"
            } else {
                "runtime\n"
            };
            write(fixture.path(), path, contents);
        }
        for (path, contents) in [
            ("agents/reviewer.md", "agent\n"),
            ("hooks/hooks.json", "{}\n"),
            ("skills/implement/SKILL.md", "skill\n"),
            ("skills/implement/test-helper.md", "test\n"),
            ("skills/design/scripts/tool.py", "development helper\n"),
            ("docs/security/workflow.md", "focused security\n"),
            ("plugin/ignored.txt", "ignored\n"),
        ] {
            write(fixture.path(), path, contents);
        }
        run_git(fixture.path(), ["init", "--quiet"]);
        run_git(
            fixture.path(),
            ["config", "user.email", "test@example.invalid"],
        );
        run_git(fixture.path(), ["config", "user.name", "Larch test"]);
        run_git(fixture.path(), ["add", "--all"]);
        run_git(fixture.path(), ["commit", "--quiet", "-m", "fixture"]);
        fixture
    }

    fn repository_root(path: &Path) -> RepositoryRoot {
        RepositoryRoot::resolve(Some(path)).expect("fixture repository root")
    }

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture parent");
        fs::write(path, contents).expect("write fixture file");
    }

    fn run_git<const N: usize>(root: &Path, arguments: [&str; N]) {
        let status = Command::new("git") // lint-subprocess-via-runner: ok test-only Git fixture creates the indexed projection inputs
            .arg("-C")
            .arg(root)
            .args(arguments)
            .output()
            .expect("run fixture git");
        assert!(
            status.status.success(),
            "fixture git command failed: {}",
            status.status
        );
    }
}
