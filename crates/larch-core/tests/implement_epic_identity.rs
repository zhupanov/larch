//! Comparing a head with the reviewed one, over both kinds of the fake forge
//! (#9147, #9761).

use larch_core::implement_epic::{
    forge::{ChangeState, ForgeKind},
    identity::{ObjectSource, StackResult, StepPr, Target, first_same, same_change, stack_change},
};
use larch_test_support::FakeRunForge;
use std::task::{Context, Poll, Waker};

fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test future unexpectedly yielded"),
    }
}

fn tree(forge: &FakeRunForge, head: &str, change: &str) {
    forge.state().trees.insert(head.to_owned(), change.to_owned());
}

#[test]
fn an_equal_head_needs_no_read_and_an_unreadable_one_is_an_error() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    // No such change is on the forge: nothing was read.
    assert!(block_on(same_change(&forge, "o/r#1", "ABC", "abc")).expect("equal"));
    forge.add_project("o/r");
    forge.add_change("o/r#1", "a", "h1");
    tree(&forge, "h0", "x");
    assert!(block_on(same_change(&forge, "o/r#1", "h0", "h1")).is_err());
}

#[test]
fn an_open_change_is_read_from_its_target_branch_and_a_merged_one_from_its_base() {
    fn judge(source: &ObjectSource, _: &[(String, String)]) -> Result<Option<usize>, String> {
        match &source.target {
            Target::Branch(name) if name == "main" => Ok(None),
            Target::Commit(base) if base == "base-0" => Ok(Some(0)),
            _ => Err(format!("{source:?}")),
        }
    }
    for (kind, change) in [(ForgeKind::GitHub, "o/r#1"), (ForgeKind::GitLab, "o/r!1")] {
        let forge = FakeRunForge::new(kind);
        forge.add_project("o/r");
        forge.add_change(change, "a", "h0");
        let pairs = [("h0".to_owned(), "h1".to_owned())];
        forge.state().tree_judge = Some(judge);
        assert_eq!(block_on(first_same(&forge, change, &pairs)).expect("open"), None);
        let mut state = forge.state();
        let item = state.changes.get_mut(change).expect("change");
        item.state = ChangeState::Merged;
        drop(state);
        assert!(block_on(first_same(&forge, change, &pairs)).is_err(), "no base recorded");
        let mut state = forge.state();
        state.changes.get_mut(change).expect("change").base_commit = Some("base-0".into());
        drop(state);
        assert_eq!(block_on(first_same(&forge, change, &pairs)).expect("merged"), Some(0));
    }
}

/// A lower PR A on `a`, an upper PR B on `b` targeting `a`; A's head `ha`
/// took B in and was rebased, making both changes.
fn stack(forge: &FakeRunForge, upper: &str, upper_project: &str) -> Vec<StepPr> {
    forge.add_project("o/r");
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
    tree(forge, "ra", "x");
    tree(forge, "rb", "x y");
    tree(forge, "ha", "x y");
    vec![
        StepPr {
            change: "o/r#1".to_owned(),
            reviewed: "ra".to_owned(),
        },
        StepPr {
            change: upper.to_owned(),
            reviewed: "rb".to_owned(),
        },
    ]
}

fn stacked(forge: &FakeRunForge, step: &[StepPr]) -> StackResult {
    block_on(stack_change(forge, step, "o/r#1", "ra", "ha")).expect("stack")
}

#[test]
fn a_lower_head_that_took_in_its_upper_pr_is_stacked() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    let step = stack(&forge, "o/r#2", "o/r");
    assert_eq!(stacked(&forge, &step), StackResult::Stacked("o/r#2".into()));
    tree(&forge, "ra2", "x");
    assert_eq!(
        block_on(stack_change(&forge, &step, "o/r#1", "ra", "ra2")).expect("same"),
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
fn a_merge_base_the_forge_cannot_give_is_no_answer_and_a_pr_unreviewed_joins_nothing() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
    let mut step = stack(&forge, "o/r#2", "o/r");
    // B's reviewed commit is known not to hold A's.
    let key = "o/r:ra:rb".to_owned();
    forge.state().merge_bases.insert(key.clone(), "old".into());
    assert_eq!(stacked(&forge, &step), StackResult::Differs);
    // The forge can't show one of them.
    forge.state().merge_bases.remove(&key);
    let why = block_on(stack_change(&forge, &step, "o/r#1", "ra", "ha")).expect_err("unread");
    assert!(why.to_string().contains("the merge base of ra and rb can't be read"), "{why}");
    // `-`: merged before any review read it.
    "-".clone_into(&mut step[1].reviewed);
    assert_eq!(stacked(&forge, &step), StackResult::Differs);
}

#[test]
fn an_unmerged_upper_pr_counts_once_the_forge_reads_it_merged() {
    let forge = FakeRunForge::new(ForgeKind::GitHub);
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
    tree(&forge, "rc", "x y z");
    tree(&forge, "ha", "x y z");
    step.push(StepPr {
        change: "o/r#3".to_owned(),
        reviewed: "rc".to_owned(),
    });
    assert_eq!(stacked(&forge, &step), StackResult::Differs);
    forge
        .state()
        .merge_bases
        .insert("o/r:rb:rc".into(), "rb".into());
    assert_eq!(stacked(&forge, &step), StackResult::Stacked("o/r#3".into()));
}
