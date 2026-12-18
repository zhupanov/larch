//! The whole run's repositories: each project of the fake forge served
//! from a local bare repository, and the owner's code changes written from
//! fixtures in its own clone, pushed, opened as a PR and given a green
//! pipeline (#9210 rule 2: git in local clones only, never by judgment).
use super::{super::check, harness::Harness};
use larch_core::implement_epic::{ci::Conclusion, forge::DefaultCi};
use larch_test_support::FakePipeline;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// `git` in `dir`, which must exit 0: its output, trimmed.
pub fn git(dir: &Path, arguments: &[&str]) -> String {
    let output = std::process::Command::new("git") // lint-subprocess-via-runner: ok test-only git in the whole run's local clones
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Owner", "-c", "user.email=owner@test"])
        .args(arguments)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Serve `project` from a new bare repository whose `main` holds one
/// commit, and add it to the fake forge with that clone URL.
pub fn serve(harness: &Harness, project: &str) {
    let name = project.replace('/', "-");
    let root = harness.world.scratch().join("served");
    let work = root.join(format!("{name}-seed"));
    fs::create_dir_all(&work).expect("seed");
    git(&work, &["init", "--quiet", "-b", "main"]);
    fs::write(work.join("README.md"), format!("# {project}\n")).expect("readme");
    // The reformat block's formatter: `make fmt` rewrites the README.
    fs::write(
        work.join("Makefile"),
        "fmt:\n\tprintf 'Formatted.\\n' > README.md\n",
    )
    .expect("makefile");
    git(&work, &["add", "README.md", "Makefile"]);
    git(&work, &["commit", "--quiet", "-m", "Start"]);
    let bare = bare_of(harness, project);
    let (work_text, bare_text) = (work.display().to_string(), bare.display().to_string());
    git(
        &root,
        &["clone", "--quiet", "--bare", &work_text, &bare_text],
    );
    harness.world.forge.add_project(project);
    harness
        .world
        .forge
        .state()
        .settings
        .get_mut(project)
        .expect("project")
        .clone_url = bare_text;
}

/// The bare repository `project` is served from.
pub fn bare_of(harness: &Harness, project: &str) -> PathBuf {
    harness
        .world
        .scratch()
        .join("served")
        .join(format!("{}.git", project.replace('/', "-")))
}

/// The project of a PR or issue reference.
pub fn project_of(reference: &str) -> &str {
    reference
        .rsplit_once(['#', '!'])
        .map_or(reference, |(project, _)| project)
}

/// The owner's step 1: a clone of `step` made by `clone`, a branch with
/// `file` holding `text`, pushed and opened as `pr` with `description`,
/// its pipeline green. The clone and the PR's head.
pub fn open_pr(
    harness: &Harness,
    run: &str,
    step: &str,
    pr: &str,
    file: &str,
    text: &str,
    description: &str,
) -> (PathBuf, String) {
    let cloned = harness.ok(&["clone", "--run", run, "--step", step]);
    let clone = PathBuf::from(cloned[0].split('\t').nth(1).expect("clone dir"));
    let branch = format!("{step}-work");
    git(&clone, &["checkout", "--quiet", "-b", &branch]);
    let base = git(&clone, &["rev-parse", "HEAD"]);
    commit(&clone, file, text);
    let head = git(&clone, &["rev-parse", "HEAD"]);
    harness.world.forge.add_change(pr, &branch, &head);
    let mut state = harness.world.forge.state();
    let change = state.changes.get_mut(pr).expect("pr");
    change.merge_base = Some(base);
    change.title = format!("Step {step}");
    description.clone_into(&mut change.description);
    drop(state);
    let head = push(harness, &clone, pr);
    (clone, head)
}

/// Commit `file` holding `text` in `clone`.
pub fn commit(clone: &Path, file: &str, text: &str) {
    fs::write(clone.join(file), text).expect("file");
    git(clone, &["add", "--", file]);
    git(
        clone,
        &["commit", "--quiet", "-m", &format!("Write {file}")],
    );
}

/// Push `clone`'s branch, give `pr` its new head, the forge the commit
/// and its parents, and make the pipeline there green. The head.
pub fn push(harness: &Harness, clone: &Path, pr: &str) -> String {
    git(clone, &["push", "--quiet", "origin", "HEAD"]);
    let head = git(clone, &["rev-parse", "HEAD"]);
    let parents = git(clone, &["rev-parse", "HEAD^@"]);
    let mut state = harness.world.forge.state();
    state.parents.insert(
        format!("{}@{head}", project_of(pr)),
        parents.lines().map(str::to_owned).collect(),
    );
    if let Some(change) = state.changes.get_mut(pr) {
        change.head.clone_from(&head);
    }
    drop(state);
    green(harness, pr, &head);
    head
}

/// A green pipeline for `pr` at `head`, as the forge reports it.
pub fn green(harness: &Harness, pr: &str, head: &str) {
    let project = project_of(pr);
    let mut state = harness.world.forge.state();
    state.contents.insert(
        format!("{project}:{head}:.gitlab-ci.yml"),
        b"test: {}".to_vec(),
    );
    drop(state);
    harness.world.forge.script_checks(
        project,
        head,
        vec![vec![check("test", Conclusion::Success)]],
    );
    let iid = project_of(pr).len() + 1;
    harness.world.forge.set_head_pipeline(
        pr,
        head.get(..8).unwrap_or(head),
        FakePipeline {
            change: pr.to_owned(),
            project: project.to_owned(),
            sha: Some(head.to_owned()),
            git_ref: format!("refs/merge-requests/{}/head", &pr[iid..]),
            seconds: Some(60),
            ..FakePipeline::default()
        },
    );
}

/// The default branch's pipeline at `commit` of `project`, green, as
/// `post-merge` reads it.
pub fn default_green(harness: &Harness, project: &str, commit: &str) {
    let read = DefaultCi {
        pipeline: "1".to_owned(),
        status: "success".to_owned(),
        url: format!("https://ci/{project}/pipelines/1"),
        checks: vec![check("test", Conclusion::Success)],
        retries: std::collections::BTreeMap::new(),
    };
    harness
        .world
        .forge
        .state()
        .default_ci
        .insert(format!("{project}@{commit}"), [Some(read)].into());
}
