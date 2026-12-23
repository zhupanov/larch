//! The whole run's repositories: each project of the fake forge served
//! from a local bare repository, and the owner's code changes written from
//! fixtures in its own clone, pushed, opened as a PR and given a green
//! pipeline (#9210 rule 2: git in local clones only, never by judgment).
use super::{super::check, harness::Harness};
use larch_core::implement_epic::{
    ci::Conclusion,
    forge::{DefaultCi, Mergeability},
    identity::{CompareFile, Comparison, Patch},
};
use larch_test_support::FakePipeline;
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// The `git` program itself. macOS's `/usr/bin/git` is a stub that starts
/// it, so a run by that name is two programs, and a whole run makes hundreds.
#[cfg(test)]
static GIT: LazyLock<PathBuf> = LazyLock::new(|| {
    let output = std::process::Command::new("git") // lint-subprocess-via-runner: ok test-only git in the whole run's local clones
        .arg("--exec-path")
        .output()
        .expect("git --exec-path");
    let git = Path::new(String::from_utf8_lossy(&output.stdout).trim()).join("git");
    if git.is_file() { git } else { "git".into() }
});

thread_local! {
    static GIT_RUNS: Cell<usize> = const { Cell::new(0) };
}

/// How many times this thread ran [`git`].
pub fn git_runs() -> usize {
    GIT_RUNS.get()
}

/// `git` in `dir`, which must exit 0: its output, trimmed. It starts no
/// maintenance of its own.
#[cfg(test)]
pub fn git(dir: &Path, arguments: &[&str]) -> String {
    GIT_RUNS.set(GIT_RUNS.get() + 1);
    let output = std::process::Command::new(&*GIT) // lint-subprocess-via-runner: ok test-only git in the whole run's local clones
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Owner", "-c", "user.email=owner@test"])
        .args(["-c", "maintenance.auto=false"])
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
        &[
            "clone",
            "--quiet",
            "--bare",
            "-c",
            "receive.autogc=false",
            &work_text,
            &bare_text,
        ],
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

/// Another change on `project`'s default branch: `file` holding `text`,
/// committed in a clone of its own and pushed to `main`.
pub fn advance(harness: &Harness, project: &str, file: &str, text: &str) {
    let bare = bare_of(harness, project);
    let root = harness.world.scratch().join("served");
    let mut k = 1;
    while root
        .join(format!("{}-main-{k}", project.replace('/', "-")))
        .exists()
    {
        k += 1;
    }
    let work = root.join(format!("{}-main-{k}", project.replace('/', "-")));
    let (bare_text, work_text) = (bare.display().to_string(), work.display().to_string());
    git(&root, &["clone", "--quiet", &bare_text, &work_text]);
    if let Some(dir) = Path::new(file).parent() {
        fs::create_dir_all(work.join(dir)).expect("directory");
    }
    commit(&work, file, text);
    git(&work, &["push", "--quiet", "origin", "HEAD:main"]);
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

/// Push `clone`'s branch, give `pr` its new head, the forge the commits
/// pushed (`register`), and make the pipeline there green. The head.
pub fn push(harness: &Harness, clone: &Path, pr: &str) -> String {
    git(clone, &["push", "--quiet", "origin", "HEAD"]);
    let head = git(clone, &["rev-parse", "HEAD"]);
    register(harness, clone, project_of(pr), &head);
    let mut state = harness.world.forge.state();
    // The forge reads a pushed head as mergeable: a conflict's merge
    // commit holds the target.
    if let Some(change) = state.changes.get_mut(pr) {
        change.head.clone_from(&head);
        change.mergeable = Mergeability::Clean;
    }
    drop(state);
    green(harness, pr, &head);
    head
}

/// What the forge answers about the commits `head` adds to `project`'s
/// default branch, read from `clone` with git: each one's parents, its
/// comparison against `main` and against its first parent, and the
/// history `main...head`.
fn register(harness: &Harness, clone: &Path, project: &str, head: &str) {
    git(clone, &["fetch", "--quiet", "origin", "main"]);
    // Each commit oldest first, then its parents.
    let listed = git(
        clone,
        &[
            "rev-list",
            "--reverse",
            "--parents",
            &format!("origin/main..{head}"),
        ],
    );
    let mut commits = Vec::new();
    let mut known = Vec::new();
    for line in listed.lines() {
        let mut ids = line.split(' ').map(str::to_owned);
        let commit = ids.next().expect("commit");
        commits.push(commit.clone());
        let parents: Vec<String> = ids.collect();
        // An earlier push gave the forge this commit.
        let key = format!("{project}@{commit}");
        if harness.world.forge.state().parents.contains_key(&key) {
            continue;
        }
        let base = git(clone, &["merge-base", "origin/main", &commit]);
        let mut compared = vec![(
            format!("{project}:main...{commit}"),
            compare(clone, &base, &commit),
        )];
        // A parent is its own merge base with the commit.
        if let Some(parent) = parents.first() {
            compared.push((
                format!("{project}:{parent}...{commit}"),
                compare(clone, parent, &commit),
            ));
        }
        known.push((key, parents, compared));
    }
    let mut state = harness.world.forge.state();
    for (key, parents, compared) in known {
        state.parents.insert(key, parents);
        state.comparisons.extend(compared);
    }
    state
        .histories
        .insert(format!("{project}:main...{head}"), commits);
    drop(state);
}

/// `head` against `base`, its merge base, as a forge's comparison gives
/// it: each file's paths, modes, kind and patch from its first hunk, all
/// read by one `git diff`.
fn compare(clone: &Path, base: &str, head: &str) -> Comparison {
    let diff = git(
        clone,
        &[
            "diff",
            "--patch-with-raw",
            "--no-color",
            "--no-renames",
            "--no-abbrev",
            base,
            head,
        ],
    );
    let (raw, patches) = diff.split_once("\n\n").unwrap_or((&diff, ""));
    let mut sections = patches.split("\ndiff --git ").map(|section| {
        section
            .find("@@")
            .map_or("", |start| section[start..].trim_end())
    });
    let files = raw
        .lines()
        .map(|line| {
            let (meta, path) = line.split_once('\t').expect("raw line");
            let fields: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let hunks = sections.next().expect("a patch for each file");
            CompareFile {
                old_path: path.to_owned(),
                new_path: path.to_owned(),
                old_mode: fields[0].to_owned(),
                new_mode: fields[1].to_owned(),
                new: fields[4] == "A",
                deleted: fields[4] == "D",
                renamed: false,
                patch: Patch::Text(format!("{hunks}\n").into_bytes()),
                blob: None,
            }
        })
        .collect();
    Comparison {
        merge_base: Some(base.to_owned()),
        files,
    }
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
/// `post-merge` reads it: protocol 2 reads the default branch's pipeline,
/// protocol 1 (version 58) the commit's checks.
pub fn default_green(harness: &Harness, project: &str, commit: &str) {
    harness.world.forge.script_checks(
        project,
        commit,
        vec![vec![check("test", Conclusion::Success)]],
    );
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
