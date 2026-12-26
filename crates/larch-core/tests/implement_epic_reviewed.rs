//! The `reviewed` gate (#9191) on both fake forges: rules 4 to 7 on the step's
//! round files, then the heads read, the same change, and a capped step's
//! last fix.

use larch_core::implement_epic::{
    checks::{Files, merge},
    cost::cli::USAGE_HEADER,
    forge::{ChangeState, ForgeKind},
    inputs::{Inputs, PrInput, assignment, ended_call},
    reformat::{Recheck, instructions, parse_command},
    reviewed::{Step, Verdict, judge},
    rounds::finding_heading,
    table::{StepKind, list},
};
use larch_test_support::FakeRunForge;
use std::{
    fmt::Write as _,
    future::Future,
    task::{Context, Poll, Waker},
};

const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test future unexpectedly yielded"),
    }
}

/// A full SHA of one repeated hex digit.
fn sha(digit: char) -> String {
    digit.to_string().repeat(40)
}

/// One step on one fake forge.
struct World {
    forge: FakeRunForge,
    project: &'static str,
    separator: char,
    files: Files,
    usage: Option<String>,
    prs: Vec<String>,
    kind: StepKind,
    recheck: Option<String>,
}

impl World {
    fn new(kind: ForgeKind) -> Self {
        let forge = FakeRunForge::new(kind);
        let (project, separator) = match kind {
            ForgeKind::GitHub => ("o/r", '#'),
            ForgeKind::GitLab => ("g/p", '!'),
        };
        let pr = format!("{project}{separator}1");
        forge.add_project(project);
        forge.add_change(&pr, "a", &sha('a'));
        Self {
            forge,
            project,
            separator,
            files: Files::new(),
            usage: None,
            prs: vec![pr],
            kind: StepKind::Issue,
            recheck: None,
        }
    }

    fn pr(&self, number: u32) -> String {
        format!("{}{}{number}", self.project, self.separator)
    }

    fn file(&mut self, name: &str, text: &str) {
        self.files.insert(name.to_owned(), text.to_owned());
    }

    /// A first review at `heads` by codex with its session file, its triage
    /// accepting each heading of `findings` as raised, and the compiled list.
    fn review(&mut self, heads: &str, findings: &str) {
        self.review_round(1, heads, findings);
        self.file("session-codex.md", "thread-0123456789\n");
    }

    fn review_round(&mut self, n: u32, heads: &str, findings: &str) {
        let mut raised = format!("heads: {heads}\n");
        let mut triage = format!("heads: {heads}\nreviewers: codex\n");
        let mut list = format!("heads: {heads}\n");
        let headings = findings.lines().filter(|line| line.starts_with("## "));
        for (at, line) in (1..).zip(headings) {
            let (_, rest) = line.split_once(". ").expect("heading");
            let (severity, title) = rest.split_once(": ").expect("severity");
            let _ = write!(raised,"\n## {at}. {rest}\n\ntext\n");
            let _ = write!(triage,
                "\n## {at}. accepted: {title}\nraised: codex-{at}\nseverity: {severity}\nfix {at}a (codex-{at}): mend it\n"
            );
            let _ = write!(list,"\n## {at}. {rest}\nFix {at}a: mend it\nsettled: accepted\n");
        }
        if findings.is_empty() {
            raised += "result: none\n";
        }
        self.file(&format!("findings-{n}-codex.md"), &raised);
        self.file(&format!("triage-{n}.md"), &triage);
        self.file(&format!("findings-{n}.md"), &list);
    }

    /// A check in round `m` at `heads` of the newest list's findings before
    /// it, holding `open` open and settling the rest.
    fn check(&mut self, m: u32, heads: &str, open: &str) {
        let numbers = |text: &str| -> Vec<u32> {
            let headings = text.lines().filter_map(finding_heading);
            headings.map(|(number, _)| number).collect()
        };
        let (source, given) = (1..m)
            .rev()
            .filter_map(|n| Some((n, numbers(self.files.get(&format!("findings-{n}.md"))?))))
            .find(|(_, given)| !given.is_empty())
            .expect("a list to check");
        let held = numbers(open);
        let settled: Vec<String> = given
            .iter()
            .filter(|number| !held.contains(number))
            .map(u32::to_string)
            .collect();
        let settled = if settled.is_empty() {
            "none".to_owned()
        } else {
            settled.join(",")
        };
        self.file(
            &format!("findings-{m}-codex.md"),
            &format!("heads: {heads}\nsettled: {settled}\nlater: none\n{open}"),
        );
        self.files.remove(&format!("findings-{m}.md"));
        let made = merge(source, m, &["codex".to_owned()], &self.files).expect("merged");
        self.file(&format!("findings-{m}.md"), &made.text);
    }

    /// The change `head` makes against its target: one line `line`.
    fn change(&self, head: &str, line: &str) {
        self.forge.state().trees.insert(head.to_owned(), line.to_owned());
    }

    /// A commit and its parents.
    fn commit(&self, id: &str, parents: &[&str]) {
        self.forge.state().parents.insert(
            format!("{}@{id}", self.project),
            parents.iter().map(|parent| (*parent).to_owned()).collect(),
        );
    }

    fn merge_base(&self, left: &str, right: &str, base: &str) {
        self.forge
            .state()
            .merge_bases
            .insert(format!("{}:{left}:{right}", self.project), base.to_owned());
    }

    fn judge(&self, heads: &[&str]) -> Verdict {
        self.try_judge(heads).expect("judged")
    }

    fn try_judge(
        &self,
        heads: &[&str],
    ) -> Result<Verdict, larch_core::implement_epic::forge::Failure> {
        let heads: Vec<String> = heads.iter().map(|head| (*head).to_owned()).collect();
        let issue = format!("{}#2", self.project);
        let step = Step {
            name: "s1",
            kind: self.kind,
            files: &self.files,
            usage: self.usage.as_deref(),
            prs: &self.prs,
            heads: &heads,
            migrated: false,
            recheck: self.recheck.as_deref(),
            issue: Some(&issue),
        };
        block_on(judge(&self.forge, &step))
    }
}

fn reviewed(verdict: &Verdict) -> &str {
    match verdict {
        Verdict::Reviewed(how) => how,
        Verdict::Blocked { why, .. } => panic!("blocked: {why}"),
    }
}

fn blocked(verdict: &Verdict) -> &str {
    match verdict {
        Verdict::Blocked { why, .. } => why,
        Verdict::Reviewed(how) => panic!("reviewed: {how}"),
    }
}

const READ: &str = "its heads read by a review or check, nothing blocking open";

fn usage_row(status: &str) -> String {
    let at = "2026-01-01T00:00:00Z";
    format!(
        "{USAGE_HEADER}\ns1\treview\t1\tcodex\t1\tgpt-6.3-astra\t6\t4\t0\t3\t0\t9\t{at}\t{at}\t{status}\t0\tsubscription\n"
    )
}

#[test]
fn a_review_and_its_compiled_list_with_nothing_blocking_is_reviewed() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "\n## 1. not blocking: a nit\n\ntext\n");
        let verdict = world.judge(&[&sha('a')]);
        assert_eq!(reviewed(&verdict), READ);
        assert_eq!(verdict.line("s1"), format!("reviewed\ts1\t{READ}"));
    }
}

#[test]
fn a_step_with_no_review_round_or_no_call_or_no_compiled_list_is_blocked() {
    for kind in KINDS {
        let world = World::new(kind);
        let verdict = world.judge(&[&sha('a')]);
        assert!(blocked(&verdict).starts_with("no review round ran"), "{verdict:?}");
        assert_eq!(
            verdict,
            Verdict::Blocked {
                head: sha('a'),
                why: blocked(&verdict).to_owned()
            }
        );

        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        world.files.remove("session-codex.md");
        assert!(blocked(&world.judge(&[&sha('a')])).starts_with("no review call recorded"));
        world.file("session-codex.md", "thread-0123456789\n");
        world.usage = Some(usage_row("failed"));
        let why = world.judge(&[&sha('a')]);
        assert!(
            blocked(&why).contains("review calls ended failed, none ok or kept"),
            "a failed review row beside a session file: {why:?}"
        );
        world.files.remove("session-codex.md");
        world.usage = Some(usage_row("kept"));
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ, "a kept row");

        world.files.remove("findings-1.md");
        assert_eq!(
            blocked(&world.judge(&[&sha('a')])),
            "round 1's review or check has no findings-1.md, its compiled or merged list"
        );
    }
}

#[test]
fn a_landed_head_neither_read_nor_the_same_change_is_blocked() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        world.change(&sha('a'), "one");
        world.change(&sha('b'), "two");
        world.change(&sha('c'), "one");
        let verdict = world.judge(&[&sha('b')]);
        assert_eq!(
            verdict,
            Verdict::Blocked {
                head: sha('b'),
                why: format!(
                    "findings-1-codex.md read {} at {}, whose change {} doesn't make",
                    world.prs[0],
                    sha('a'),
                    sha('b')
                )
            }
        );
        assert_eq!(
            reviewed(&world.judge(&[&sha('c')])),
            "its heads make the change of those findings-1-codex.md read",
            "a rebased head of the same change"
        );
    }
}

#[test]
fn the_head_an_older_review_read_is_blocked_once_a_check_read_a_later_one() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "\n## 1. blocking: a bug\n\ntext\nsettled: accepted\n");
        world.file("answers-1.md", &format!("## 1. fixed in {}\n", sha('b')));
        world.check(2, &sha('b'), "");
        world.change(&sha('a'), "one");
        world.change(&sha('b'), "two");
        let why = world.judge(&[&sha('a')]);
        assert!(
            blocked(&why).starts_with("findings-2.md read"),
            "the check's merged file reads the agreed heads: {why:?}"
        );
        assert_eq!(reviewed(&world.judge(&[&sha('b')])), READ, "a check at the fixed head");
    }
}

#[test]
fn a_check_s_open_blocking_finding_blocks_until_decided() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "\n## 1. blocking: a bug\n\ntext\nsettled: accepted\n");
        world.file("answers-1.md", &format!("## 1. fixed in {}\n", sha('b')));
        world.check(2, &sha('b'), "\n## 1. blocking: a bug (open after round 2)\n\nstill\n");
        world.file("answers-2.md", &format!("## 1. fixed in {}\n", sha('c')));
        let why = world.judge(&[&sha('b')]);
        assert!(
            blocked(&why).starts_with("finding 1 of findings-2.md blocks, and no decided-2.md decides it"),
            "even answered fixed: {why:?}"
        );
        world.file("decided-2.md", "## 1. the panel's fix holds\n");
        assert_eq!(
            reviewed(&world.judge(&[&sha('b')])),
            format!("{READ}; finding 1 was decided in round 2 by an earlier larch, its last fix not verified"),
            "a decision with no fix line is an earlier larch's"
        );
    }
}

#[test]
fn an_after_agreement_file_with_no_first_review_is_blocked_by_rule_four() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.file("findings-1.md", "heads: x\n\n## 1. blocking: the job test failed\nu\n");
        world.file("after-2.md", "after: 1\n");
        world.file(
            "findings-2.md",
            &format!("settled: 1\nlater: none\nheads: {}\nafter: 1\n", sha('a')),
        );
        world.file("findings-2-codex.md", &format!("heads: {}\nsettled: 1\nlater: none\n", sha('a')));
        world.file("session-codex.md", "thread-0123456789\n");
        assert_eq!(
            blocked(&world.judge(&[&sha('a')])),
            "no review round ran: only the check after agreement, which is no review"
        );
    }
}

/// Agreed at `a`, then a red pipeline's round 2 fixed in `b`, and its check
/// after agreement reserved as round 3.
fn red_after_agreement(kind: ForgeKind) -> World {
    let mut world = World::new(kind);
    world.review(&sha('a'), "");
    world.file(
        "findings-2.md",
        "## 1. blocking: the job test failed\nhttps://ci/test\n",
    );
    world.file("answers-2.md", &format!("## 1. fixed in {}\n", sha('b')));
    world.file("after-3.md", "after: 2\n");
    world.commit(&sha('b'), &[&sha('a')]);
    world.commit(&sha('c'), &[&sha('b')]);
    world.change(&sha('b'), "fixed");
    world.change(&sha('c'), "fixed");
    world.change(&sha('d'), "pushed");
    world
}

#[test]
fn a_check_after_agreement_must_end_merged_or_exhausted() {
    for kind in KINDS {
        let mut world = red_after_agreement(kind);
        let why = world.judge(&[&sha('b')]);
        assert!(blocked(&why).contains("was begun and not ended"), "{why:?}");
        world.file(
            "findings-3-codex.md",
            &format!("heads: {}\nsettled: 1\nlater: none\n", sha('b')),
        );
        assert!(blocked(&world.judge(&[&sha('b')])).contains("a checker's file and no findings-3.md"));
        world.files.remove("findings-3-codex.md");
        world.file("exhausted-3.md", "exhausted: 2\n");
        assert_eq!(
            reviewed(&world.judge(&[&sha('b')])),
            "past its review rounds after agreement (exhausted-3.md): its last fix unchecked"
        );
        let why = world.judge(&[&sha('d')]);
        assert!(
            blocked(&why).contains("a push after the last fix"),
            "a push after the unread fix: {why:?}"
        );
    }
}

#[test]
fn a_merged_check_after_agreement_binds_its_answered_fix() {
    for kind in KINDS {
        let mut world = red_after_agreement(kind);
        world.check(3, &sha('b'), "\n## 1. blocking: still red\n\nwhy\n");
        let why = world.judge(&[&sha('b')]);
        assert!(
            blocked(&why).starts_with("finding 1 of findings-3.md blocks, and nothing decides it or answers it fixed"),
            "open and unanswered: {why:?}"
        );
        world.file("answers-3.md", &format!("## 1. fixed in {}\n", sha('c')));
        assert_eq!(
            reviewed(&world.judge(&[&sha('c')])),
            "past its review rounds after agreement (findings-3.md): its last fix unchecked"
        );
        assert!(blocked(&world.judge(&[&sha('d')])).contains("a push after the last fix"));
    }
}

/// A step at the cap: a review and two checks at `a`, then a panel round 4
/// whose blocking finding is answered by `answers`.
fn capped(kind: ForgeKind, heads: &str) -> World {
    let mut world = World::new(kind);
    world.review(heads, "\n## 1. blocking: a bug\n\nx\nsettled: accepted\n");
    world.check(2, heads, "\n## 1. blocking: a bug (open after round 2)\n\nx\n");
    world.check(3, heads, "\n## 1. blocking: a bug (open after round 3)\n\nx\n");
    world.file(
        "triage-4.md",
        "reviewers: codex\n\n## 1. contested: a bug\nraised: check-1\nseverity: blocking\nfix 1a (check-1): mend it\n",
    );
    for party in ["owner", "codex"] {
        world.file(
            &format!("vote-4-1-{party}.md"),
            "## 1. keep: it is real\nseverity: blocking\n",
        );
    }
    world.file(
        "findings-4.md",
        &format!("heads: {heads}\n\n## 1. blocking: a bug\nFix 1a: mend it\nsettled: agreed in round 1\n"),
    );
    world
}

#[test]
fn a_capped_two_pr_step_holds_the_fixed_pr_to_its_fix_and_the_other_to_its_read_head() {
    for kind in KINDS {
        for order in [false, true] {
            for listed in [false, true] {
                let heads = format!("{},{}", sha('a'), sha('b'));
                let mut world = capped(kind, &heads);
                let lower = world.prs[0].clone();
                let upper = world.pr(2);
                world.forge.add_change(&upper, "b", &sha('b'));
                world.forge.state().changes.get_mut(&upper).expect("upper").base = "a".to_owned();
                world.file("answers-4.md", &format!("## 1. fixed in {}\n", sha('f')));
                world.commit(&sha('f'), &[&sha('a')]);
                let mut both = vec![lower.clone(), upper.clone()];
                if listed {
                    both.reverse();
                }
                world
                    .forge
                    .state()
                    .commit_changes
                    .insert(format!("{}@{}", world.project, sha('f')), both);
                let mut landing = [sha('f'), sha('b')];
                world.prs = vec![lower, upper];
                if order {
                    world.prs.reverse();
                    // Round 3's one reading, its PRs in this order.
                    let turned = format!("{},{}", sha('b'), sha('a'));
                    for name in ["findings-3-codex.md", "findings-3.md"] {
                        let text = world.files[name].replace(&heads, &turned);
                        world.file(name, &text);
                    }
                    landing.reverse();
                }
                let refs: Vec<&str> = landing.iter().map(String::as_str).collect();
                assert_eq!(
                    reviewed(&world.judge(&refs)),
                    "its 3 review rounds ran, the cap",
                    "order {order} listed {listed}"
                );

                // A new head on the upper PR, which no fix names: held to the
                // head round 3 read.
                world.change(&sha('b'), "read");
                world.change(&sha('c'), "pushed");
                let upper_at = usize::from(!order);
                let mut pushed = landing.clone();
                pushed[upper_at] = sha('c');
                let refs: Vec<&str> = pushed.iter().map(String::as_str).collect();
                let why = world.judge(&refs);
                assert!(
                    blocked(&why).contains(&format!(
                        "read {} at {}, whose change {} doesn't make, nor that of a stack's PR merged into it",
                        world.pr(2),
                        sha('b'),
                        sha('c')
                    )),
                    "order {order} listed {listed}: {why:?}"
                );

                // A head past the fix on the lower PR: held to its last fix.
                world.change(&sha('f'), "the fix");
                world.change(&sha('e'), "something else");
                let mut pushed = landing.clone();
                pushed[1 - upper_at] = sha('e');
                let refs: Vec<&str> = pushed.iter().map(String::as_str).collect();
                let why = world.judge(&refs);
                assert!(
                    blocked(&why).contains(&format!(
                        "fixed {} at {}, the last fix, whose change {} doesn't make, nor that of a stack's PR merged into it: a push after the last fix",
                        world.pr(1),
                        sha('f'),
                        sha('e')
                    )),
                    "order {order} listed {listed}: {why:?}"
                );
            }
        }
    }
}

#[test]
fn a_capped_fix_in_no_pr_or_in_two_neither_under_the_other_is_blocked() {
    for kind in KINDS {
        let heads = format!("{},{}", sha('a'), sha('b'));
        let mut world = capped(kind, &heads);
        let other = world.pr(2);
        world.forge.add_change(&other, "b", &sha('b'));
        world.prs.push(other.clone());
        world.file("answers-4.md", &format!("## 1. fixed in {}\n", sha('f')));
        world.commit(&sha('f'), &[&sha('a')]);
        let why = world.judge(&[&sha('f'), &sha('b')]);
        assert!(blocked(&why).contains("its PR can't be told: the forge lists none"), "{why:?}");
        world.forge.state().commit_changes.insert(
            format!("{}@{}", world.project, sha('f')),
            vec![world.prs[0].clone(), other],
        );
        let why = world.judge(&[&sha('f'), &sha('b')]);
        assert!(blocked(&why).contains("none under the others"), "{why:?}");
    }
}

/// A capped one-PR step whose panel round 4 is answered by `answers-4.md`
/// and a later list round 5 by `answers-5.md`.
fn two_fix_rounds(kind: ForgeKind, first: &str, second: &str) -> World {
    let mut world = capped(kind, &sha('a'));
    world.file("answers-4.md", &format!("## 1. fixed in {first}\n"));
    world.file(
        "findings-5.md",
        &format!("heads: {first}\n\n## 2. blocking: the job lint failed\nu\n"),
    );
    world.file("answers-5.md", &format!("## 2. fixed in {second}\n"));
    world
}

#[test]
fn a_capped_step_lands_at_its_last_fix() {
    for kind in KINDS {
        // The second of two fixes of one PR, by their merge base.
        let world = two_fix_rounds(kind, &sha('1'), &sha('2'));
        world.commit(&sha('1'), &[&sha('a')]);
        world.commit(&sha('2'), &[&sha('1')]);
        world.merge_base(&sha('1'), &sha('2'), &sha('1'));
        world.change(&sha('1'), "first");
        world.change(&sha('2'), "second");
        assert_eq!(reviewed(&world.judge(&[&sha('2')])), "its 3 review rounds ran, the cap");
        let why = world.judge(&[&sha('1')]);
        assert!(blocked(&why).contains("a push after the last fix"), "the first fix: {why:?}");

        // A short sha of 7 or more; two abbreviated shas that read as the
        // same number are told apart.
        let first = format!("1234567e2{}", "0".repeat(31));
        let second = format!("123456700{}", "0".repeat(31));
        let world = two_fix_rounds(kind, "1234567e2", "123456700");
        world.commit(&first, &[&sha('a')]);
        world.commit(&second, &[&first]);
        world.merge_base(&first, &second, &first);
        assert_eq!(reviewed(&world.judge(&[&second])), "its 3 review rounds ran, the cap");

        let world = two_fix_rounds(kind, "123456", &sha('2'));
        assert!(blocked(&world.judge(&[&sha('2')])).contains("fix 123456 of answers-4.md is no sha"));
    }
}

#[test]
fn a_later_round_s_fix_holds_an_earlier_one_rebased_unchanged() {
    for kind in KINDS {
            let world = two_fix_rounds(kind, &sha('1'), &sha('2'));
            // The first fix, on `a`; rebased as `r` on `p`; the second on `r`.
            world.commit(&sha('1'), &[&sha('a')]);
            world.commit(&sha('7'), &[&sha('6')]);
            world.commit(&sha('2'), &[&sha('7')]);
            world.change(&sha('a'), "parent");
            world.change(&sha('6'), "parent");
            world.change(&sha('1'), "whole");
            world.change(&sha('7'), "whole");
            world.change(&sha('2'), "second");
            world
                .forge
                .state()
                .histories
                .insert(format!("{}:main...{}", world.project, sha('2')), vec![sha('7'), sha('2')]);
            assert_eq!(
                reviewed(&world.judge(&[&sha('2')])),
                "its 3 review rounds ran, the cap"
            );
    }
}

#[test]
fn fixes_with_no_last_one_are_blocked() {
    for kind in KINDS {
        // The later fix of the same answers file: no ancestry, one round.
        let mut world = capped(kind, &sha('a'));
        world.file(
            "answers-4.md",
            &format!("## 1. fixed in {}\n## 2. fixed in {}\n", sha('1'), sha('2')),
        );
        world.commit(&sha('1'), &[&sha('a')]);
        world.commit(&sha('2'), &[&sha('a')]);
        assert!(blocked(&world.judge(&[&sha('2')])).starts_with("no fix of"));

        // A rebase that dropped the first fix, and a commit whose whole
        // change only equals the first fix's (a revert's parent).
        for history in ["dropped", "revert"] {
            let world = two_fix_rounds(kind, &sha('1'), &sha('2'));
            world.commit(&sha('1'), &[&sha('a')]);
            world.commit(&sha('7'), &[&sha('6')]);
            world.commit(&sha('2'), &[&sha('7')]);
            world.change(&sha('a'), "parent");
            world.change(&sha('6'), "other");
            world.change(&sha('2'), "second");
            world.change(&sha('1'), "whole");
            world.change(&sha('7'), if history == "revert" { "whole" } else { "less" });
            world
                .forge
                .state()
                .histories
                .insert(format!("{}:main...{}", world.project, sha('2')), vec![sha('7'), sha('2')]);
            let why = world.judge(&[&sha('2')]);
            assert!(blocked(&why).starts_with("no fix of"), "{history}: {why:?}");
        }
    }
}

#[test]
fn a_red_job_answered_disputed_passes_and_other_disputes_block() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        world.file("findings-2.md", "## 1. blocking: the job test failed\nhttps://ci/1\n");
        world.file("answers-2.md", "## 1. disputed: runner lost\n");
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
        world.file("findings-2.md", "## 1. blocking: a real bug\nx\n");
        assert!(blocked(&world.judge(&[&sha('a')])).contains("disputes it"));
        world.file(
            "findings-2.md",
            "## 1. blocking: the job test failed\nx\nsettled: majority\n",
        );
        assert!(
            blocked(&world.judge(&[&sha('a')])).contains("disputes it"),
            "a panel finding headed as a job but settled"
        );
    }
}

#[test]
fn a_conflict_s_equivalent_rebase_is_compared_with_its_own_round_s_heads() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('0'), "");
        world.file(
            "findings-2.md",
            &format!("heads: {}\n\n## 1. blocking: a conflict with main in src/x.rs\n", sha('a')),
        );
        world.file("answers-2.md", &format!("## 1. fixed in {}\n", sha('b')));
        world.change(&sha('0'), "older");
        world.change(&sha('a'), "agreed");
        world.change(&sha('b'), "agreed");
        assert_eq!(
            reviewed(&world.judge(&[&sha('b')])),
            "its heads make the change of those findings-2.md read"
        );
    }
}

#[test]
fn a_merged_pr_is_compared_from_its_recorded_base() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        let mut state = world.forge.state();
        let change = state.changes.get_mut(&world.prs[0]).expect("pr");
        change.state = ChangeState::Merged;
        change.base_commit = Some(sha('9'));
        change.head = sha('b');
        drop(state);
        world.change(&sha('a'), "one");
        world.change(&sha('b'), "one");
        assert_eq!(
            reviewed(&world.judge(&["-"])),
            "its heads make the change of those findings-1-codex.md read"
        );
    }
}

#[test]
fn a_forge_read_that_fails_is_an_error_not_a_verdict() {
    for kind in KINDS {
        let mut world = capped(kind, &sha('a'));
        world.file("answers-4.md", &format!("## 1. fixed in {}\n", sha('f')));
        world.forge.state().failing.insert("commit".to_owned());
        assert!(world.try_judge(&[&sha('f')]).is_err());
    }
}

#[test]
fn other_kinds_ask_no_review() {
    for kind in KINDS {
        let mut world = World::new(kind);
        for (step_kind, how) in [
            (StepKind::Skill, "a skill step, which asks no review"),
            (StepKind::Chore, "a chore step, which asks no review"),
            (StepKind::Person, "a person step, which asks no review"),
        ] {
            world.kind = step_kind;
            assert_eq!(reviewed(&world.judge(&[&sha('a')])), how);
        }
    }
}

/// Round 1's record: PR 1 (`a` on `main`), then PR 2 (`b` on `a`) and PR 3
/// (`c` on `a`) for as many heads, each open at its head from its base,
/// which the forge gives too, or `-` as merged at `c`s.
fn asked(world: &mut World, prs: &[(&str, &str)]) {
    let of = |(index, (head, base)): (usize, &(&str, &str))| PrInput {
        reference: world.prs[index].clone(),
        merged: *head == "-",
        head: (*head).to_owned(),
        base: (*base).to_owned(),
        source_project: world.project.to_owned(),
        source_branch: ["a", "b", "c"][index].to_owned(),
        target: ["main", "a", "a"][index].to_owned(),
        target_revision: "-".to_owned(),
        merge_commit: if *head == "-" { sha('c') } else { "-".to_owned() },
    };
    let inputs = Inputs {
        step: "s1".to_owned(),
        round: 1,
        role: "review".to_owned(),
        prs: prs.iter().enumerate().map(of).collect(),
        ..Inputs::default()
    };
    world.file("inputs-1.md", &inputs.text());
    for (reference, (_, base)) in world.prs.iter().zip(prs) {
        let mut state = world.forge.state();
        state.changes.get_mut(reference).expect("change").merge_base = Some((*base).to_owned());
    }
}

/// PR `number`'s target is now `base`, its diff from `merge_base`.
fn retarget(world: &World, number: u32, base: &str, merge_base: &str) {
    let pr = world.pr(number);
    let mut state = world.forge.state();
    let change = state.changes.get_mut(&pr).expect("change");
    base.clone_into(&mut change.base);
    change.merge_base = Some(merge_base.to_owned());
    drop(state);
}

fn merged(world: &World, number: u32, commit: &str) {
    let pr = world.pr(number);
    let mut state = world.forge.state();
    let change = state.changes.get_mut(&pr).expect("change");
    change.state = ChangeState::Merged;
    change.merge_commit = Some(commit.to_owned());
    drop(state);
}

/// #9764 acceptance 1: the same head blocks when its diff starts elsewhere, on
/// another target or on the same one reset, whatever base the forge reported
/// earlier; it passes from where the round's did, or from past it.
#[test]
fn a_retarget_at_the_same_head_passes_only_from_the_same_diff_base() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        asked(&mut world, &[(&sha('a'), "b0")]);
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
        retarget(&world, 1, "release", "b0");
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
        retarget(&world, 1, "release", "c0");
        assert_eq!(
            world.judge(&[&sha('a')]).line("s1"),
            format!("blocked\tno review of {}: {} retargeted", sha('a'), world.pr(1))
        );
        for base in ["release", "main"] {
            retarget(&world, 1, base, "c0");
            assert!(blocked(&world.judge(&[&sha('a')])).ends_with(" retargeted"), "{base}");
            // GitLab's diff refs still name the old base.
            retarget(&world, 1, base, "b0");
            world.merge_base(base, &sha('a'), "c0");
            assert!(blocked(&world.judge(&[&sha('a')])).ends_with(" retargeted"), "{base}");
            // The target took in commits already read.
            world.merge_base(base, &sha('a'), "d0");
            world.merge_base("b0", "d0", "b0");
            assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
        }
    }
}

/// #9764 acceptance 1: the upper PR of a stack is retargeted onto the branch
/// its lower PR merged into. It passes only while the lower PR, as read, held
/// what the upper one was read from, and merged the change read, rebased or not.
#[test]
fn an_upper_pr_retargeted_as_its_lower_merged_passes() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.prs.push(world.pr(2));
        world.forge.add_change(&world.pr(2), "b", &sha('b'));
        world.review(&format!("{},{}", sha('a'), sha('b')), "");
        asked(&mut world, &[(&sha('a'), "b0"), (&sha('b'), "e0")]);
        world.merge_base("e0", &sha('a'), "e0");
        retarget(&world, 2, "main", "b0");
        let blocked_at = format!("{} retargeted", world.pr(2));
        let judge = |world: &World| world.judge(&["-", &sha('b')]);
        merged(&world, 1, &sha('c'));
        assert_eq!(reviewed(&judge(&world)), READ);
        retarget(&world, 2, "release", "b0");
        assert_eq!(blocked(&judge(&world)), blocked_at);
        retarget(&world, 2, "main", "b0");
        // Rebased by the landing: another head of the same change.
        {
            let mut state = world.forge.state();
            let lower = state.changes.get_mut(&world.pr(1)).expect("lower");
            lower.head = sha('f');
            lower.base_commit = Some("m0".to_owned());
            drop(state);
        }
        world.change(&sha('a'), "one");
        world.change(&sha('f'), "one");
        assert!(reviewed(&judge(&world)).starts_with("its heads make the change"));
        // A head that holds the one read, its change reverted since.
        world.merge_base(&sha('a'), &sha('f'), &sha('a'));
        world.merge_base("e0", &sha('f'), "e0");
        world.change(&sha('f'), "reverted");
        assert_eq!(blocked(&judge(&world)), blocked_at);
        // The lower PR read did not hold what the upper was read from.
        world.change(&sha('f'), "one");
        world.merge_base("e0", &sha('a'), "b0");
        assert_eq!(blocked(&judge(&world)), blocked_at);
    }
}

/// #9764: the landing rebased the lower PR of a stack and ended before its
/// merge, so the upper one's unchanged target no longer holds the lower head it
/// was read on. It passes on that head's reading; the lower PR is held to its
/// own, open or merged since. Once it merged, its branch must hold what merged.
#[test]
fn an_upper_pr_passes_on_its_rebased_lower_one() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.prs.push(world.pr(2));
        world.forge.add_change(&world.pr(2), "b", &sha('b'));
        world.review(&format!("{},{}", sha('a'), sha('b')), "");
        asked(&mut world, &[(&sha('a'), "b0"), (&sha('b'), &sha('a'))]);
        retarget(&world, 2, "a", "b0");
        world.forge.state().changes.get_mut(&world.pr(1)).expect("lower").head = sha('f');
        world.change(&sha('a'), "one");
        world.change(&sha('f'), "one");
        let judge = |world: &World| world.judge(&[&sha('f'), &sha('b')]);
        assert!(reviewed(&judge(&world)).starts_with("its heads make the change"));
        world.change(&sha('f'), "another");
        assert!(blocked(&judge(&world)).contains(&format!("read {} at", world.pr(1))));
        // Merged since, the upper one not retargeted yet.
        merged(&world, 1, &sha('c'));
        world.forge.state().changes.get_mut(&world.pr(1)).expect("lower").base_commit =
            Some("b0".to_owned());
        let blocked_at = format!("{} retargeted", world.pr(2));
        assert_eq!(blocked(&judge(&world)), blocked_at);
        // Its branch, still in place, holds the head that merged.
        world.merge_base("a", &sha('f'), &sha('f'));
        assert_eq!(blocked(&judge(&world)), blocked_at);
        world.change(&sha('f'), "one");
        assert!(reviewed(&judge(&world)).starts_with("its heads make the change"));
        // Reset since, or made again with no history in common.
        world.merge_base("a", &sha('f'), "b0");
        assert_eq!(blocked(&judge(&world)), blocked_at);
        world.forge.state().merge_bases.clear();
        assert_eq!(blocked(&judge(&world)), blocked_at);
        // The upper one merged too: the base of its merge counts, whatever its
        // target's branch holds now.
        merged(&world, 2, &sha('d'));
        world.forge.state().changes.get_mut(&world.pr(2)).expect("upper").base_commit =
            Some("m1".to_owned());
        assert_eq!(blocked(&judge(&world)), blocked_at);
        world.merge_base("a", &sha('f'), &sha('f'));
        assert_eq!(blocked(&judge(&world)), blocked_at);
        world.merge_base("a", &sha('f'), "b0");
        world.merge_base("m1", &sha('f'), &sha('f'));
        assert!(reviewed(&judge(&world)).starts_with("its heads make the change"));
        world.forge.state().changes.get_mut(&world.pr(2)).expect("upper").state = ChangeState::Open;
        // A lower PR that as read did not hold what the upper one was read from.
        world.forge.state().changes.get_mut(&world.pr(1)).expect("lower").state = ChangeState::Open;
        asked(&mut world, &[(&sha('a'), "b0"), (&sha('b'), "e0")]);
        retarget(&world, 2, "a", "b0");
        assert_eq!(blocked(&judge(&world)), blocked_at);
    }
}

/// #9764: the lower PR of a stack merged the change of another PR merged into
/// it, not its own as read: the upper one's reading does not hold.
#[test]
fn a_lower_pr_that_merged_another_change_carries_no_retarget() {
    for kind in KINDS {
        let mut world = World::new(kind);
        for (number, branch) in [(2, "b"), (3, "c")] {
            world.prs.push(world.pr(number));
            world.forge.add_change(&world.pr(number), branch, &sha(['b', 'e'][number as usize - 2]));
        }
        world.review(&format!("{},{},{}", sha('a'), sha('b'), sha('e')), "");
        let (low, up, side) = (sha('a'), sha('b'), sha('e'));
        asked(&mut world, &[(&low, "b0"), (&up, &low), (&side, &low)]);
        retarget(&world, 2, "main", "b0");
        retarget(&world, 3, "a", &low);
        world.merge_base(&low, &side, &low);
        for number in [1, 3] {
            merged(&world, number, &sha('c'));
            let mut state = world.forge.state();
            let change = state.changes.get_mut(&world.pr(number)).expect("merged");
            change.base_commit = Some("b0".to_owned());
            drop(state);
        }
        world.forge.state().changes.get_mut(&world.pr(1)).expect("lower").head = sha('f');
        world.change(&low, "one");
        world.change(&side, "one and two");
        world.change(&sha('f'), "one and two");
        let judge = |world: &World| world.judge(&["-", &sha('b'), "-"]);
        assert_eq!(blocked(&judge(&world)), format!("{} retargeted", world.pr(2)));
        world.change(&sha('f'), "one");
        assert!(reviewed(&judge(&world)).starts_with("its heads make the change"));
    }
}

/// #9764 acceptance 2: a slot read as merged takes only the PR the forge
/// says merged, as the commit read, with a record and without one.
#[test]
fn a_merged_slot_holds_only_the_merged_pr_read() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.prs.push(world.pr(2));
        world.forge.add_change(&world.pr(2), "b", &sha('b'));
        retarget(&world, 2, "a", &sha('a'));
        world.review(&format!("-,{}", sha('b')), "");
        let open = format!("{} is not merged", world.pr(1));
        assert_eq!(blocked(&world.judge(&["-", &sha('b')])), open);
        assert_eq!(blocked(&world.judge(&[&sha('a'), &sha('b')])), open);
        asked(&mut world, &[("-", "-"), (&sha('b'), &sha('a'))]);
        assert_eq!(blocked(&world.judge(&["-", &sha('b')])), open);
        merged(&world, 1, &sha('d'));
        assert!(blocked(&world.judge(&["-", &sha('b')])).contains("was read as merged at"));
        merged(&world, 1, &sha('c'));
        assert_eq!(reviewed(&world.judge(&["-", &sha('b')])), READ);
        // A merge no commit is named of, at the reading or since, shows nothing.
        world.forge.state().changes.get_mut(&world.pr(1)).expect("lower").merge_commit = None;
        assert!(blocked(&world.judge(&["-", &sha('b')])).ends_with("the forge has no merge commit"));
        let record = world.files["inputs-1.md"].clone();
        world.file("inputs-1.md", &record.replace(&sha('c'), "-"));
        for commit in [None, Some("-".to_owned()), Some(sha('c'))] {
            world.forge.state().changes.get_mut(&world.pr(1)).expect("lower").merge_commit = commit;
            assert!(blocked(&world.judge(&["-", &sha('b')])).contains("was read as merged at -"));
        }
        world.prs.reverse();
        assert!(blocked(&world.judge(&["-", &sha('b')])).starts_with("round 1 read "));
    }
}

/// #9764 acceptance 3: two reviewers that read different heads agree on none.
#[test]
fn readings_of_different_heads_block() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        world.file("findings-1-cursor.md", &format!("heads: {}\n", sha('b')));
        for head in [sha('a'), sha('b')] {
            let verdict = world.judge(&[&head]);
            assert!(blocked(&verdict).contains("readings disagree"), "{verdict:?}");
        }
        // One good answer, one whose heads are not the PRs'.
        for heads in [format!("heads: {},{}\n", sha('b'), sha('c')), "result: none\n".to_owned()] {
            world.file("findings-1-cursor.md", &heads);
            let verdict = world.judge(&[&sha('a')]);
            assert!(blocked(&verdict).starts_with("findings-1-cursor.md has no"), "{verdict:?}");
        }
        world.files.remove("findings-1-cursor.md");
        asked(&mut world, &[(&sha('a'), "b0")]);
        let record = world.files["inputs-1.md"].replace("step: s1", "step: s2");
        world.file("inputs-1.md", &record);
        assert_eq!(blocked(&world.judge(&[&sha('a')])), "inputs-1.md is step s2's");
    }
}

/// #9765, acceptance 1: neither a red job's repair and its check nor a session
/// file stands for a review, and a clean review does.
#[test]
fn only_a_full_review_establishes_agreement() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.file("session-codex.md", "thread-0123456789\n");
        world.file("findings-1.md", "## 1. blocking: the job test failed\nu\n");
        world.check(2, &sha('a'), "");
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).starts_with("no full review ran"), "{why:?}");
        world.review_round(3, &sha('a'), "");
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
        world.file("findings-3-codex.md", &format!("heads: {}\n", sha('a')));
        assert!(blocked(&world.judge(&[&sha('a')])).contains("neither a finding nor `result: none`"));
    }
}

/// #9765: a call that answered owes its file, and one that failed is no review.
#[test]
fn a_review_is_held_to_its_calls() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        let row = |round: &str, reviewer: &str, status: &str| {
            call_row(round, reviewer, 1, status)
        };
        world.usage = Some(format!(
            "{USAGE_HEADER}\n{}{}",
            row("1", "codex", "ok"),
            row("1", "cursor", "ok")
        ));
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).contains("findings-1-cursor.md is missing"), "{why:?}");
        world.usage = Some(format!(
            "{USAGE_HEADER}\n{}{}",
            row("1", "codex", "ok"),
            row("7", "cursor", "ok")
        ));
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).contains("findings-7-cursor.md is missing"), "{why:?}");
        // Cursor's answer was set aside, and its retry failed: nothing to fetch.
        world.usage = Some(format!(
            "{USAGE_HEADER}\n{}{}{}",
            row("1", "codex", "ok"),
            row("1", "cursor", "ok"),
            call_row("1", "cursor", 2, "failed")
        ));
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
    }
}

/// A usage row of a review call.
fn call_row(round: &str, reviewer: &str, attempt: u8, status: &str) -> String {
    format!("s1\treview\t{round}\t{reviewer}\t{attempt}\tgpt-6.3-astra\t6\t4\t0\t3\t0\t9\t2026-01-01T00:00:00Z\t2026-01-01T00:01:00Z\t{status}\t0\tsubscription\n")
}

/// #9765: every reviewer a recorded round was given is accounted for, by its
/// file or by a failure after its retry, by either record of its calls.
#[test]
fn a_recorded_review_accounts_for_its_whole_panel() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        asked(&mut world, &[(&sha('a'), "main")]);
        let passes = |world: &World| reviewed(&world.judge(&[&sha('a')])).to_owned();
        passes(&world);
        let record = world.files["inputs-1.md"].replace("panel: -", "panel: codex,cursor");
        world.file("inputs-1.md", &record);
        let call = |world: &mut World, by: &str, attempt: u8, result: &str| {
            let at = "2026-01-01T00:00:00Z";
            let (name, text) = ended_call(&record, (1, by), (by, attempt), (at, at), result);
            world.file(&name, &text);
        };
        let given = "round 1 was given to cursor, and neither its review nor a call";
        assert!(blocked(&world.judge(&[&sha('a')])).starts_with(given));
        let (name, part) = assignment(&record, 1, "cursor", &[]);
        world.file(&name, &part);
        assert!(blocked(&world.judge(&[&sha('a')])).starts_with(given), "a reservation");
        call(&mut world, "cursor", 1, "failed");
        assert!(blocked(&world.judge(&[&sha('a')])).starts_with(given), "one failed attempt");
        call(&mut world, "cursor", 2, "failed");
        passes(&world);

        // The usage table is missing, and codex's only recorded calls failed.
        call(&mut world, "codex", 1, "failed");
        call(&mut world, "codex", 2, "failed");
        let why = world.judge(&[&sha('a')]);
        let unled = "round 1 has no codex and no cursor left, and neither opus's";
        assert!(blocked(&why).starts_with(unled), "{why:?}");
        // Fable, added to the panel, reviews beside Opus, not in its place.
        let mut added = world.files.clone();
        std::mem::swap(&mut added, &mut world.files);
        world.file("inputs-1.md", &record.replace("codex,cursor", "codex,cursor,fable"));
        for name in ["findings-1.md", "triage-1.md"] {
            let text = world.files[name].replace("codex", "fable");
            world.file(name, &text);
        }
        let review = world.files.remove("findings-1-codex.md").expect("review");
        world.file("findings-1-fable.md", &review);
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).starts_with(unled), "{why:?}");
        world.files = added;
        // Opus stood in for both.
        for name in ["findings-1.md", "triage-1.md"] {
            let text = world.files[name].replace("codex", "opus");
            world.file(name, &text);
        }
        let review = world.files.remove("findings-1-codex.md").expect("review");
        world.file("findings-1-opus.md", &review);
        call(&mut world, "opus", 1, "ok");
        passes(&world);
        // The table has the failed calls alone: opus's file shows it answered.
        let rows = ["codex", "cursor"].map(|by| call_row("1", by, 2, "failed")).concat();
        world.usage = Some(format!("{USAGE_HEADER}\n{rows}"));
        passes(&world);
        world.usage = None;
        world.files.remove("findings-1-opus.md");
        world.review_round(3, &sha('a'), "");
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).contains("findings-1-opus.md is missing"), "{why:?}");
    }
}

/// #9765: a reviewer's newest call decides, also over a file of an earlier one.
#[test]
fn a_file_is_no_review_once_a_newer_call_failed() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        let rows = call_row("1", "codex", 1, "ok") + &call_row("1", "codex", 2, "failed");
        world.usage = Some(format!("{USAGE_HEADER}\n{rows}"));
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).starts_with("no full review ran"), "{why:?}");
    }
}

/// #9765: the heads to land are read by a file that is still a review, not by
/// one whose reviewer's newest call failed, though an earlier round reviewed.
#[test]
fn a_file_of_an_earlier_call_reads_no_heads() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        world.review_round(2, &sha('b'), "");
        world.change(&sha('a'), "read");
        world.change(&sha('b'), "more");
        assert_eq!(reviewed(&world.judge(&[&sha('b')])), READ, "no recorded outcome");
        let calls = |last: &str| {
            let rows = [("1", 1, "ok"), ("2", 1, "ok"), ("2", 2, last)];
            let rows = rows.map(|(round, attempt, status)| call_row(round, "codex", attempt, status));
            Some(format!("{USAGE_HEADER}\n{}", rows.concat()))
        };
        world.usage = calls("ok");
        assert_eq!(reviewed(&world.judge(&[&sha('b')])), READ);
        world.usage = calls("failed");
        blocked(&world.judge(&[&sha('b')]));
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
    }
}

/// #9765: a check after agreement that ended exhausted is held to its record,
/// and one that read nothing is no reading limited to some paths.
#[test]
fn an_exhausted_check_is_held_to_its_record() {
    for kind in KINDS {
        let mut world = red_after_agreement(kind);
        world.file("exhausted-3.md", "exhausted: 2\n");
        let passes = |world: &World| {
            let verdict = world.judge(&[&sha('b')]);
            assert!(reviewed(&verdict).contains("(exhausted-3.md)"), "{verdict:?}");
        };
        passes(&world);
        asked(&mut world, &[(&sha('a'), "main")]);
        let record = world.files.remove("inputs-1.md").expect("record");
        let record = record
            .replace("round: 1", "round: 3")
            .replace("role: review", "role: after")
            .replace("source: -", "source: 2")
            .replace(&sha('a'), &sha('b'));
        world.file("inputs-3.md", &record);
        passes(&world);
        world.file("inputs-3.md", &record.replace("paths: -", "paths: src/a.rs"));
        passes(&world);
        for (had, other) in [
            ("source: 2", "source: 1"),
            ("role: after", "role: check"),
            ("role: after", "role: review"),
        ] {
            world.file("inputs-3.md", &record.replace(had, other));
            let why = world.judge(&[&sha('b')]);
            assert!(blocked(&why).starts_with("round 3's files are not of the"), "{why:?}");
        }
    }
}

/// #9765: a round left unfinished as a PR moved, whose missing reviewer can no
/// longer be called, is covered by a later full review.
#[test]
fn a_later_full_review_covers_an_unfinished_round() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('b'), "");
        asked(&mut world, &[(&sha('b'), "main")]);
        let record = world.files["inputs-1.md"].replace("panel: -", "panel: codex,cursor");
        world.file("inputs-1.md", &record);
        let at = "2026-01-01T00:00:00Z";
        let (name, text) = ended_call(&record, (1, "cursor"), ("cursor", 1), (at, at), "failed");
        world.file(&name, &text);
        let given = "round 1 was given to cursor";
        assert!(blocked(&world.judge(&[&sha('b')])).starts_with(given));

        world.review_round(2, &sha('a'), "");
        let second = record.replace("round: 1", "round: 2").replace(&sha('b'), &sha('a'));
        world.file("inputs-2.md", &second);
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).starts_with("round 2 was given to cursor"), "{why:?}");
        let clean = world.files["findings-2-codex.md"].clone();
        world.file("findings-2-cursor.md", &clean);
        let triage = world.files["triage-2.md"].replace("reviewers: codex", "reviewers: codex cursor");
        world.file("triage-2.md", &triage);
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
        // The unfinished round's own files are still held to its triage.
        world.files.remove("triage-1.md");
        blocked(&world.judge(&[&sha('a')]));
    }
}

/// #9765: a round's record says whether it reviewed or checked, whatever its
/// files hold.
#[test]
fn a_record_s_role_decides_what_a_round_is() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        asked(&mut world, &[(&sha('a'), "main")]);
        let record = world.files["inputs-1.md"].clone();
        for role in ["check", "after", "panel"] {
            world.file("inputs-1.md", &record.replace("role: review", &format!("role: {role}")));
            let why = world.judge(&[&sha('a')]);
            assert!(
                blocked(&why).ends_with(&format!("files are not of the `{role}` its inputs-1.md records")),
                "{why:?}"
            );
        }
        world.file("inputs-1.md", &record.replace("role: review", "role: other"));
        assert!(blocked(&world.judge(&[&sha('a')])).contains("role `other` is none of"));
        world.file("inputs-1.md", &record);
        world.file("after-1.md", "after: 1\n");
        world.review_round(3, &sha('a'), "");
        assert!(blocked(&world.judge(&[&sha('a')])).contains("not of the `review`"));
        world.files.remove("after-1.md");

        // The check after agreement has its mark, and its list names the same source.
        world.review(&sha('a'), "\n## 1. blocking: a bug\n\ntext\n");
        world.files.retain(|name, _| !name.contains("-3"));
        world.file("answers-1.md", "## 1. fixed in 1234567\n");
        world.check(2, &sha('a'), "");
        let of = |role: &str| {
            record
                .replace("round: 1", "round: 2")
                .replace("role: review", &format!("role: {role}"))
                .replace("source: -", "source: 1")
        };
        world.file("inputs-2.md", &of("check"));
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), READ);
        world.file("inputs-2.md", &of("after"));
        let unmarked = "round 2's files are not of the `after`";
        assert!(blocked(&world.judge(&[&sha('a')])).starts_with(unmarked), "no mark");
        world.file("after-2.md", "after: 1\n");
        assert!(blocked(&world.judge(&[&sha('a')])).starts_with(unmarked), "an ordinary list");
        let list = world.files["findings-2.md"].replacen('\n', "\nafter: 1\n", 1);
        world.file("findings-2.md", &list);
        reviewed(&world.judge(&[&sha('a')]));
        world.file("inputs-2.md", &of("after").replace("source: 1", "source: 2"));
        assert!(blocked(&world.judge(&[&sha('a')])).starts_with(unmarked), "another source");
    }
}

/// #9765: a review of one PR and a check of both are no full review of both.
#[test]
fn a_full_review_reads_every_pr() {
    for kind in KINDS {
        let mut world = World::new(kind);
        let both = format!("{},{}", sha('a'), sha('b'));
        world.review(&sha('a'), "\n## 1. blocking: a bug\n");
        world.prs.push(world.pr(2));
        world.forge.add_change(&world.pr(2), "b", &sha('b'));
        world.check(2, &both, "");
        for recorded in [false, true] {
            if recorded {
                asked(&mut world, &[(&sha('a'), "main"), (&sha('b'), &sha('a'))]);
                let of_both = world.files["inputs-1.md"].replace("round: 1", "round: 2");
                world.file("inputs-2.md", &of_both.replace("role: review", "role: check"));
                asked(&mut world, &[(&sha('a'), "main")]);
            }
            let why = world.judge(&[&sha('a'), &sha('b')]);
            assert!(
                blocked(&why).starts_with("no full review ran: round 1's did not read every PR"),
                "{why:?}"
            );
        }
        world.review_round(3, &both, "");
        reviewed(&world.judge(&[&sha('a'), &sha('b')]));
    }
}

/// #9765, acceptance 2: a list without its settled blocker fails, also after a
/// later check.
#[test]
fn a_list_that_omits_a_settled_blocker_is_blocked() {
    const TWO: &str = "\n## 1. blocking: a bug\n\n## 2. blocking: b\n";
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), TWO);
        let list = world.files["findings-1.md"].clone();
        world.file("findings-1.md", &format!("heads: {}\n", sha('a')));
        let omitted = "item 1 settled fix 1a has no heading";
        assert!(blocked(&world.judge(&[&sha('a')])).contains(omitted));
        let (one, _) = list.split_once("\n## 2.").expect("two findings");
        world.file("findings-1.md", &format!("{one}\n"));
        world.check(2, &sha('b'), "");
        let why = world.judge(&[&sha('b')]);
        assert!(blocked(&why).contains("item 2 settled fix 2a has no heading"), "{why:?}");
        world.file("findings-1.md", &list);
        let why = world.judge(&[&sha('b')]);
        assert!(blocked(&why).contains("gives finding 2 no disposition"), "{why:?}");
        world.check(2, &sha('b'), "");
        assert_eq!(reviewed(&world.judge(&[&sha('b')])), READ);
    }
}

/// #9765, acceptance 3: a merged list without the checker that holds a shared
/// finding open is no list of the round; a substitute's complete answer is.
#[test]
fn a_merged_list_owes_every_checker_s_answer() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "\n## 1. blocking: a bug\n");
        let raised = world.files["findings-1-codex.md"].clone();
        world.file("findings-1-cursor.md", &raised);
        world.file(
            "triage-1.md",
            "reviewers: codex cursor\n\n## 1. accepted: a bug\nraised: codex-1, cursor-1\nseverity: blocking\nfix 1a (codex-1, cursor-1): mend it\n",
        );
        let settles = format!("heads: {}\nsettled: 1\nlater: none\n", sha('b'));
        world.file("findings-2-codex.md", &settles);
        world.file("findings-2.md", &settles);
        let codex = ["codex".to_owned()];
        assert!(merge(1, 2, &codex, &world.files).is_err());
        let why = world.judge(&[&sha('b')]);
        assert!(blocked(&why).contains("reviewer cursor has no findings-2-cursor.md"), "{why:?}");
        let held = format!(
            "heads: {}\nsettled: none\nlater: none\n## 1. blocking: a bug (open after round 1)\nx\n",
            sha('b')
        );
        world.file("findings-2-cursor.md", &held);
        let why = world.judge(&[&sha('b')]);
        assert!(blocked(&why).contains("is not what `checks merge` makes"), "{why:?}");
        let by = |by: &str| settles.replace("settled:", &format!("checked by: {by}\nsettled:"));
        world.file("findings-2-cursor.md", &by("opus"));
        assert!(blocked(&world.judge(&[&sha('b')])).contains("none of the step's reviewers"));
        world.file("findings-2-cursor.md", &by("codex"));
        assert_eq!(reviewed(&world.judge(&[&sha('b')])), READ);
    }
}

/// A recheck of the step's first PR at `head`, which found `paths` beyond the
/// output of `make fmt`.
fn recheck(world: &World, head: &str, base: &str, paths: &str) -> String {
    recheck_of(world, "s1", (head, base, paths))
}

fn recheck_of(world: &World, step: &str, (head, base, paths): (&str, &str, &str)) -> String {
    let commands = [parse_command("make fmt").expect("command")];
    let recheck = Recheck {
        step: step.to_owned(),
        pr: world.prs[0].clone(),
        head: head.to_owned(),
        target: "main".to_owned(),
        base: base.to_owned(),
        commands: instructions(&commands),
        rest: "rest".to_owned(),
        paths: list(paths),
    };
    format!("{}\n", recheck.line())
}

/// #9789: a reformat step lands only what its recheck found to be the
/// formatters' output, by the issue's block as it is, from the PR's merge base
/// onto its target.
#[test]
fn a_reformat_step_lands_only_the_head_its_recheck_matched() {
    const BASE: &str = "ba5e000";
    const BLOCK: &str = "```reformat\nmake fmt\n```\n";
    for kind in KINDS {
        let mut world = World::new(kind);
        world.kind = StepKind::Reformat;
        let issue = format!("{}#2", world.project);
        world.forge.add_issue(&issue, "Format", BLOCK);
        let why = |world: &World, head: char| blocked(&world.judge(&[&sha(head)])).to_owned();
        assert!(why(&world, 'a').starts_with("no recheck shows"));
        for none in [
            format!("match {} {}\n", world.prs[0], sha('a')),
            recheck(&world, &sha('a'), BASE, "src/a.rs"),
            recheck_of(&world, "s2", (&sha('a'), BASE, "-")),
        ] {
            world.recheck = Some(none);
            assert!(why(&world, 'a').starts_with("no recheck shows"));
        }
        world.recheck = Some(recheck(&world, &sha('a'), BASE, "-"));
        let own = "a reformat step: its own recheck is its gate";
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), own);

        // A push past the recheck lands only as the same change.
        world.change(&sha('a'), "formatted");
        world.change(&sha('b'), "formatted");
        world.change(&sha('c'), "more");
        for head in ['b', 'c'] {
            world.merge_base("main", &sha(head), BASE);
        }
        world.merge_base("main", &sha('a'), BASE);
        assert!(reviewed(&world.judge(&[&sha('b')])).contains("makes the change its recheck found"));
        assert!(why(&world, 'c').starts_with("its recheck was at"));

        // Another block, target or merge base than the recheck's.
        world.forge.add_issue(&issue, "Format", &BLOCK.replace("fmt", "format"));
        assert!(why(&world, 'a').contains("block is not the one"));
        world.forge.add_issue(&issue, "Format", BLOCK);
        let pr = world.prs[0].clone();
        let set = |edit: &dyn Fn(&mut larch_test_support::FakeChange)| {
            edit(world.forge.state().changes.get_mut(&pr).expect("change"));
        };
        set(&|change| change.base = "other".to_owned());
        assert!(why(&world, 'a').contains("target is not the one"));
        set(&|change| change.base = "main".to_owned());
        set(&|change| change.merge_base = Some("0ld".to_owned()));
        assert!(why(&world, 'a').contains("merge base is not the one"));

        // A push that makes the same change, with the target taken back past
        // the recheck's merge base, and then moved on from it.
        set(&|change| change.head = sha('b'));
        assert!(why(&world, 'a').contains("merge base is not the one"));
        assert!(why(&world, 'b').contains("merge base is not the one"));
        world.merge_base(BASE, "newer", BASE);
        set(&|change| change.merge_base = Some("newer".to_owned()));
        assert_eq!(reviewed(&world.judge(&[&sha('a')])), own);
        assert!(reviewed(&world.judge(&[&sha('b')])).contains("makes the change its recheck found"));

        // Once it merged at the agreed head, GitHub gives no merge base, and
        // no recheck can be made any more: the landing only records it.
        set(&|change| {
            change.state = ChangeState::Merged;
            change.merge_base = None;
        });
        world.recheck = None;
        let merged = "a reformat step: its PR is merged at the agreed head";
        assert_eq!(reviewed(&world.judge(&[&sha('b')])), merged);
        assert!(why(&world, 'a').starts_with("no recheck shows"));
    }
}

/// #9765: a round limited to some paths reads the change whole only by the
/// scripted reformat's recheck.
#[test]
fn a_path_limit_needs_the_recheck_of_a_scripted_reformat() {
    for kind in KINDS {
        let mut world = World::new(kind);
        world.review(&sha('a'), "");
        let pr = world.prs[0].clone();
        asked(&mut world, &[(&sha('a'), "main")]);
        let record = world.files["inputs-1.md"].replace("paths: -", "paths: src/a.rs");
        world.file("inputs-1.md", &record);
        let why = world.judge(&[&sha('a')]);
        assert!(blocked(&why).starts_with("round 1 read only the paths"), "{why:?}");
        for none in [
            format!("differs {pr} {} src/a.rs\n", sha('a')),
            recheck(&world, &sha('a'), "main", "src/a.rs,src/b.rs"),
            recheck(&world, &sha('a'), "main", "-"),
            recheck(&world, &sha('a'), "older", "src/a.rs"),
            recheck_of(&world, "s2", (&sha('a'), "main", "src/a.rs")),
        ] {
            world.recheck = Some(none);
            assert!(blocked(&world.judge(&[&sha('a')])).starts_with("round 1 read only"));
        }
        let first = recheck(&world, &sha('a'), "main", "src/a.rs");
        world.recheck = Some(first.clone());
        let verdict = world.judge(&[&sha('a')]);
        assert!(matches!(verdict, Verdict::Reviewed(_)), "{verdict:?}");
        // The rest was verified at that head alone: a limited reading of
        // another needs its own recheck.
        let other = record.replace(&sha('a'), &sha('b')).replace("round: 1", "round: 3");
        world.review_round(3, &sha('b'), "");
        world.file("inputs-3.md", &other);
        let why = world.judge(&[&sha('b')]);
        assert!(blocked(&why).starts_with("round 3 read only the paths"), "{why:?}");
        world.recheck = Some(first + &recheck(&world, &sha('b'), "main", "src/a.rs"));
        let verdict = world.judge(&[&sha('b')]);
        assert!(matches!(verdict, Verdict::Reviewed(_)), "{verdict:?}");
    }
}
