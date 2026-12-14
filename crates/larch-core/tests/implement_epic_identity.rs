//! A change's identity and the stacked-head rule (#9147), on the fake forge.

use larch_core::implement_epic::{
    forge::{ChangeState, ForgeKind, RunForge},
    identity::{
        Blob, CompareFile, Comparison, Identity, Patch, StackResult, StepPr, same_change,
        stack_change,
    },
};
use larch_test_support::FakeRunForge;
use std::{
    future::Future,
    task::{Context, Poll, Waker},
};

fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test future unexpectedly yielded"),
    }
}

fn file(path: &str, text: &str) -> CompareFile {
    CompareFile {
        old_path: path.to_owned(),
        new_path: path.to_owned(),
        old_mode: "100644".to_owned(),
        new_mode: "100644".to_owned(),
        new: false,
        deleted: false,
        renamed: false,
        patch: Patch::Text(text.as_bytes().to_vec()),
        blob: None,
    }
}

fn compare(forge: &FakeRunForge, key: &str, files: Vec<CompareFile>) {
    forge.state().comparisons.insert(
        key.to_owned(),
        Comparison {
            merge_base: None,
            files,
        },
    );
}

fn identity(forge: &FakeRunForge, change: &str, head: &str) -> Identity {
    block_on(forge.change_identity(change, head, None)).expect("identity")
}

const EDIT: &str = "@@ -1 +1 @@\n-a\n+b\n";

#[test]
fn a_dropped_executable_bit_is_another_change() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    forge.add_change("o/r#1", "a", "h0");
    let executable = |mode: &str| CompareFile {
        old_mode: "100755".to_owned(),
        new_mode: mode.to_owned(),
        ..file("run.sh", EDIT)
    };
    compare(&forge, "o/r:main...h0", vec![executable("100755")]);
    compare(&forge, "o/r:main...h1", vec![executable("100644")]);
    compare(&forge, "o/r:main...h2", vec![executable("100755")]);
    let reviewed = identity(&forge, "o/r#1", "h0");
    assert!(!same_change(&reviewed, &identity(&forge, "o/r#1", "h1")));
    assert!(same_change(&reviewed, &identity(&forge, "o/r#1", "h2")));
}

#[test]
fn binaries_compare_by_blob_and_a_deleted_one_by_its_blob_at_the_merge_base() {
    let forge = FakeRunForge::new(ForgeKind::GitLab);
    forge.add_change("g/p!1", "a", "h0");
    let binary = file("logo.png", "Binary files a/logo.png and b/logo.png differ\n");
    for head in ["h0", "h1", "h2"] {
        compare(&forge, &format!("g/p:main...{head}"), vec![binary.clone()]);
    }
    {
        let mut state = forge.state();
        state.blobs.insert("g/p:h0:logo.png".into(), "blob-1".into());
        state.blobs.insert("g/p:h1:logo.png".into(), "blob-2".into());
        state.blobs.insert("g/p:h2:logo.png".into(), "blob-1".into());
        drop(state);
    }
    let reviewed = identity(&forge, "g/p!1", "h0");
    assert_eq!(
        reviewed.files()[0].blob,
        Some(Blob::Id("blob-1".to_owned()))
    );
    assert!(!same_change(&reviewed, &identity(&forge, "g/p!1", "h1")));
    assert!(same_change(&reviewed, &identity(&forge, "g/p!1", "h2")));

    let deleted = CompareFile {
        deleted: true,
        new_mode: "0".to_owned(),
        ..file("logo.png", "")
    };
    for head in ["d0", "d1", "d2"] {
        compare(&forge, &format!("g/p:main...{head}"), vec![deleted.clone()]);
    }
    {
        let mut state = forge.state();
        for (head, base, blob) in [
            ("d0", "base-0", "blob-1"),
            ("d1", "base-1", "blob-1"),
            ("d2", "base-2", "blob-9"),
        ] {
            state
                .merge_bases
                .insert(format!("g/p:main:{head}"), base.into());
            state
                .blobs
                .insert(format!("g/p:{base}:logo.png"), blob.into());
        }
        drop(state);
    }
    let removed = identity(&forge, "g/p!1", "d0");
    assert!(same_change(&removed, &identity(&forge, "g/p!1", "d1")));
    assert!(!same_change(&removed, &identity(&forge, "g/p!1", "d2")));
}

#[test]
fn a_forge_patch_with_a_replacement_character_compares_by_blob() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    forge.add_change("o/r#1", "a", "h0");
    let lossy = |blob: &str| CompareFile {
        blob: Some(blob.to_owned()),
        ..file("latin1.txt", "@@ -1 +1 @@\n-a\n+caf\u{FFFD}\n")
    };
    compare(&forge, "o/r:main...h0", vec![lossy("blob-1")]);
    compare(&forge, "o/r:main...h1", vec![lossy("blob-2")]);
    compare(&forge, "o/r:main...h2", vec![lossy("blob-1")]);
    let reviewed = identity(&forge, "o/r#1", "h0");
    assert_eq!(
        reviewed.files()[0].blob,
        Some(Blob::Id("blob-1".to_owned()))
    );
    assert_eq!(reviewed.files()[0].lines, Vec::<String>::new());
    assert!(
        !same_change(&reviewed, &identity(&forge, "o/r#1", "h1")),
        "equal lossy text with other bytes behind it differs"
    );
    assert!(same_change(&reviewed, &identity(&forge, "o/r#1", "h2")));
}

fn numbered(range: std::ops::Range<u32>) -> String {
    range.fold(String::new(), |mut table, line| {
        table.push_str("| row ");
        table.push_str(&line.to_string());
        table.push_str(" |\n");
        table
    })
}

#[test]
fn a_collapsed_file_is_rebuilt_from_raw_content() {
    let forge = FakeRunForge::new(ForgeKind::GitLab);
    forge.add_change("g/p!1", "a", "h0");
    let collapsed = CompareFile {
        patch: Patch::Collapsed,
        ..file("table.md", "")
    };
    let base = numbered(0..300);
    let head = base.replace("| row 200 |\n", "| row 200 edited |\n");
    let rebased_base = base.replace("| row 5 |\n", "| row 5 upstream |\n");
    let rebased_head = head.replace("| row 5 |\n", "| row 5 upstream |\n");
    let other = head.replace("| row 200 edited |\n", "| row 200 other |\n");
    {
        let mut state = forge.state();
        for (head_sha, base_sha, old, new) in [
            ("h0", "b0", &base, &head),
            ("h1", "b1", &rebased_base, &rebased_head),
            ("h2", "b0", &base, &other),
        ] {
            state
                .merge_bases
                .insert(format!("g/p:main:{head_sha}"), base_sha.into());
            state
                .contents
                .insert(format!("g/p:{base_sha}:table.md"), old.as_bytes().to_vec());
            state
                .contents
                .insert(format!("g/p:{head_sha}:table.md"), new.as_bytes().to_vec());
        }
        state.merge_bases.insert("g/p:main:h3".into(), "b0".into());
        state
            .contents
            .insert("g/p:h3:table.md".into(), b"caf\xe9\n".to_vec());
        state.blobs.insert("g/p:h3:table.md".into(), "blob-3".into());
        drop(state);
    }
    for head_sha in ["h0", "h1", "h2", "h3"] {
        compare(
            &forge,
            &format!("g/p:main...{head_sha}"),
            vec![collapsed.clone()],
        );
    }
    let reviewed = identity(&forge, "g/p!1", "h0");
    assert_eq!(
        reviewed.files()[0].lines,
        ["-| row 200 |", "+| row 200 edited |"]
    );
    assert!(same_change(&reviewed, &identity(&forge, "g/p!1", "h1")));
    assert!(!same_change(&reviewed, &identity(&forge, "g/p!1", "h2")));
    let binary = identity(&forge, "g/p!1", "h3");
    assert_eq!(binary.files()[0].lines.len(), 0);
    assert_eq!(
        binary.files()[0].blob,
        Some(Blob::Id("blob-3".to_owned())),
        "non-UTF-8 content falls back to its blob"
    );
}

#[test]
fn a_blob_with_no_id_is_never_the_same_and_no_error() {
    let forge = FakeRunForge::new(ForgeKind::GitLab);
    forge.add_change("g/p!1", "a", "h0");
    compare(
        &forge,
        "g/p:main...h0",
        vec![CompareFile {
            patch: Patch::TooLarge,
            ..file("big.bin", "")
        }],
    );
    let unknown = identity(&forge, "g/p!1", "h0");
    assert_eq!(unknown.files()[0].blob, Some(Blob::Unknown));
    assert!(!same_change(&unknown, &unknown.clone()));
}

#[test]
fn paths_with_a_tab_or_a_backslash_keep_their_bounds() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    forge.add_change("o/r#1", "a", "h0");
    compare(
        &forge,
        "o/r:main...h0",
        vec![file("a\tb", EDIT), file("a\\b", EDIT), file("a", EDIT)],
    );
    compare(&forge, "o/r:main...h1", vec![file("a\tb", EDIT), file("a", EDIT)]);
    let paths: Vec<String> = identity(&forge, "o/r#1", "h0")
        .files()
        .iter()
        .map(|file| file.new_path.clone())
        .collect();
    assert_eq!(paths, ["a", "a\tb", "a\\b"]);
    assert!(!same_change(
        &identity(&forge, "o/r#1", "h0"),
        &identity(&forge, "o/r#1", "h1")
    ));
}

#[test]
fn a_merged_change_compares_from_its_recorded_base_commit() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    forge.add_change("o/r#1", "a", "h0");
    {
        let mut state = forge.state();
        let change = state.changes.get_mut("o/r#1").expect("change");
        change.state = ChangeState::Merged;
        change.base_commit = Some("base-0".into());
        drop(state);
    }
    compare(&forge, "o/r:main...h0", Vec::new());
    compare(&forge, "o/r:base-0...h0", vec![file("x", EDIT)]);
    let merged = identity(&forge, "o/r#1", "h0");
    assert_eq!(merged.files().len(), 1, "its own change, not an empty one");
    let given = block_on(forge.change_identity("o/r#1", "h0", Some("base-0"))).expect("identity");
    assert!(same_change(&merged, &given));
}

/// A lower PR A on `a`, an upper PR B on `b` targeting `a`; A's head `ha`
/// took B in and was rebased, making both changes.
fn stack(forge: &FakeRunForge, upper: &str, upper_project: &str) -> Vec<StepPr> {
    forge.add_change("o/r#1", "a", "ha");
    forge.add_change(upper, "b", "rb");
    {
        let mut state = forge.state();
        let lower = state.changes.get_mut("o/r#1").expect("lower");
        lower.source_project = Some(upper_project.to_owned());
        let item = state.changes.get_mut(upper).expect("upper");
        "a".clone_into(&mut item.base);
        item.state = ChangeState::Merged;
        state
            .merge_bases
            .insert(format!("{upper_project}:ra:rb"), "ra".into());
        drop(state);
    }
    compare(forge, "o/r:main...ra", vec![file("x", EDIT)]);
    let both = vec![file("x", EDIT), file("y", EDIT)];
    compare(forge, "o/r:main...rb", both.clone());
    compare(forge, "o/r:main...ha", both);
    vec![
        StepPr {
            change: "o/r#1".to_owned(),
            reviewed: "ra".to_owned(),
            merge_commit: None,
        },
        StepPr {
            change: upper.to_owned(),
            reviewed: "rb".to_owned(),
            merge_commit: None,
        },
    ]
}

fn stacked(forge: &FakeRunForge, step: &[StepPr]) -> StackResult {
    block_on(stack_change(forge, step, "o/r#1", "ra", "ha", None)).expect("stack")
}

#[test]
fn a_lower_head_that_took_in_its_upper_pr_is_stacked() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    let step = stack(&forge, "o/r#2", "o/r");
    assert_eq!(stacked(&forge, &step), StackResult::Stacked("o/r#2".into()));
    compare(&forge, "o/r:main...ra2", vec![file("x", EDIT)]);
    assert_eq!(
        block_on(stack_change(&forge, &step, "o/r#1", "ra", "ra2", None)).expect("same"),
        StackResult::Same
    );
}

#[test]
fn an_upper_pr_in_a_fork_with_the_same_number_is_read_in_the_fork() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    let step = stack(&forge, "f/r#1", "f/r");
    assert_eq!(stacked(&forge, &step), StackResult::Stacked("f/r#1".into()));
}

#[test]
fn an_unmerged_upper_pr_counts_once_the_forge_reads_it_merged() {
    let forge = FakeRunForge::new(ForgeKind::GitLab);
    let step = stack(&forge, "o/r#2", "o/r");
    forge
        .state()
        .changes
        .get_mut("o/r#2")
        .expect("upper")
        .state = ChangeState::Open;
    assert_eq!(stacked(&forge, &step), StackResult::Differs);
    forge
        .state()
        .changes
        .get_mut("o/r#2")
        .expect("upper")
        .state = ChangeState::Merged;
    assert_eq!(stacked(&forge, &step), StackResult::Stacked("o/r#2".into()));
}

#[test]
fn an_upper_head_that_lacks_a_middle_prs_reviewed_fix_differs() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    let mut step = stack(&forge, "o/r#2", "o/r");
    // M (#2) carries a fix after C (#3) branched from it: C lacks it.
    forge.add_change("o/r#3", "c", "rc");
    {
        let mut state = forge.state();
        let upper = state.changes.get_mut("o/r#3").expect("upper");
        "b".clone_into(&mut upper.base);
        upper.state = ChangeState::Merged;
        state.merge_bases.insert("o/r:rb:rc".into(), "rb-old".into());
        drop(state);
    }
    let all = vec![file("x", EDIT), file("y", EDIT), file("z", EDIT)];
    compare(&forge, "o/r:main...rc", all.clone());
    compare(&forge, "o/r:main...ha", all);
    step.push(StepPr {
        change: "o/r#3".to_owned(),
        reviewed: "rc".to_owned(),
        merge_commit: None,
    });
    assert_eq!(stacked(&forge, &step), StackResult::Differs);
    forge
        .state()
        .merge_bases
        .insert("o/r:rb:rc".into(), "rb".into());
    assert_eq!(stacked(&forge, &step), StackResult::Stacked("o/r#3".into()));
}
