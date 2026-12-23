//! `larch audit-epic-run thread` over run directories made from both fake
//! forges (#9238).
#[cfg(test)]
pub mod thread_verb_tests {
    use super::super::{
        DecisionsArgs, read_decisions,
        thread::{ThreadArgs, thread},
    };
    use crate::implement_epic_commands::{Verb, binding::set_test_forge};
    use larch_core::{
        audit_epic_run::{Destination, RUN_FILE, RunFacts},
        implement_epic::forge::{AccessTier, Account, ForgeKind, RunForge},
    };
    use larch_test_support::FakeRunForge;
    use std::{fs, sync::Arc};

    const PLACE: &str = "acme/audits";
    pub const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const PROPOSAL: &str = "\
# What the runs of `acme/widgets#12` say to change in the skills

## What the runs show

### 9. A pattern, not a change

## Proposed changes

<!-- A change is
### 7. <the change, in a line>
-->

### 1. Cut the poll

```text
### 8. A heading the change quotes
```

<!-- An example starts with
```
-->

### 2. Drain at 180k

```text
<!-- A comment the example opens
### 6. Another the change quotes
```

## The anomalies

None.
";
    const NO_CHANGE: &str = "# What the runs show\n\n## Proposed changes\n\nNone.\n";
    /// The placeholder `REF` is the counted audit item on each forge.
    const LIST: &str = "\
# The list

## 1. Cut the poll
from: proposal-1, codex-1
prior: none
form a: Wait on the job alone

A note the thread leaves out.

## 2. Drain at 180k
from: proposal-2,opus-1
prior: REF: not taken: Drain early; new since: two sessions
form a: Drain at 180k

## 3. Name the setting
from: cursor-1
prior: none
form a: Name it in the refusal
";
    const THREAD: &str = "\
# Round 1 of the vote

## 1. Cut the poll
prior: none
form a: Wait on the job alone

## 2. Drain at 180k
prior: REF: not taken: Drain early; new since: two sessions
form a: Drain at 180k

## 3. Name the setting
prior: none
form a: Name it in the refusal
";
    const NO_REVIEW: &str = "head: 0123456\n";

    /// A text of `LIST`, what stands there instead, and the faults of that.
    type Case<'a> = (&'a str, &'a str, &'a [&'a str]);

    pub struct World {
        pub reference: &'static str,
        pub run: tempfile::TempDir,
    }

    impl World {
        /// A run directory after the reviews: two proposed changes, three
        /// findings, and fable out after two failures.
        pub fn new(kind: ForgeKind) -> Self {
            let reference = match kind {
                ForgeKind::GitHub => "acme/audits#3",
                ForgeKind::GitLab => "acme/audits&3",
            };
            let run = tempfile::tempdir().expect("run"); // lint-tempfile-dir: ok a disposable run directory per test
            let world = Self { reference, run };
            let facts = RunFacts {
                audit: "20261213T101500Z-9f3a".to_owned(),
                epic: "acme/widgets#12".to_owned(),
                forge: kind,
                host: "forge.test".to_owned(),
                open: true,
                url: "-".to_owned(),
                title: "-".to_owned(),
                started: 0,
                larch: "-".to_owned(),
                dry_run: false,
                destination: Destination {
                    place: Some(PLACE.to_owned()),
                    key: None,
                },
                read: None,
            };
            world.write(RUN_FILE, &facts.render());
            world.decide(kind);
            world.write("proposal.md", PROPOSAL);
            world.write(
                "review-codex.md",
                "head: 0123456\n## 1. cost: it polls\nwhere: a.rs:1\n",
            );
            world.write(
                "review-cursor.md",
                "head: 0123456\n## 1. bug: it stalls\nwhere: b.rs:2\n",
            );
            world.write(
                "review-opus.md",
                "head: 0123456\n## 1. cost: it drains late\n",
            );
            world.fail("fable", 2);
            world.list(LIST);
            world
        }

        /// `decisions.md`, read from an audit item that has one counted
        /// section and one item whose section doesn't count.
        fn decide(&self, kind: ForgeKind) {
            let forge = Arc::new(FakeRunForge::new(kind));
            for (number, login, tier) in [
                ("3", "op", AccessTier::Write),
                ("4", "eve", AccessTier::Read),
            ] {
                let item = self.reference.replace('3', number);
                forge.add_issue(
                    &item,
                    "/audit-epic-run: acme/widgets#7: 2 included",
                    "<!-- larch:audit-epic-run-decisions:start 20261101T000000Z-00aa -->\n## The operator's decisions (2026-11-01)\n\n1. not taken: Drain early\n   words: -\n<!-- larch:audit-epic-run-decisions:end 20261101T000000Z-00aa -->\n",
                );
                let mut state = forge.state();
                state.issues.get_mut(&item).expect("item").author = Some(Account {
                    login: login.to_owned(),
                    id: login.to_owned(),
                });
                state
                    .tiers
                    .entry(PLACE.to_owned())
                    .or_default()
                    .insert(login.to_owned(), tier);
            }
            set_test_forge(Some(forge as Arc<dyn RunForge>));
            let read = read_decisions(
                &DecisionsArgs {
                    run: self.run.path().to_path_buf(),
                    count: "5".to_owned(),
                },
                |_| None,
            );
            set_test_forge(None);
            assert_eq!(
                read.expect("decisions").lines[1..3],
                [
                    format!("audits 1: {}", self.reference),
                    "not-counted 1".to_owned()
                ]
            );
        }

        pub fn write(&self, name: &str, text: &str) {
            fs::write(self.run.path().join(name), text).expect(name);
        }

        pub fn remove(&self, name: &str) {
            fs::remove_file(self.run.path().join(name)).expect(name);
        }

        pub fn list(&self, text: &str) {
            self.write("list.md", &text.replace("REF", self.reference));
        }

        /// `reviewer` with no review and `times` failed calls.
        fn fail(&self, reviewer: &str, times: usize) {
            let _ = fs::remove_file(self.run.path().join(format!("review-{reviewer}.md")));
            let dir = self.run.path().join("panel").join(reviewer);
            fs::create_dir_all(&dir).expect("panel");
            fs::write(dir.join("review-1.failed"), "timed out\n".repeat(times)).expect("failed");
        }

        pub fn text(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.run.path().join(name)).ok()
        }

        /// `thread --round <round>`, its paths relative to the run directory,
        /// and the faults it printed.
        fn thread(&self, round: &str) -> (Verb, Vec<String>) {
            let mut errors = Vec::new();
            let args = ThreadArgs {
                run: self.run.path().to_path_buf(),
                round: round.to_owned(),
            };
            let root = format!("{}/", self.run.path().display());
            let verb = thread(&args, &mut errors)
                .map(|mut outcome| {
                    for line in &mut outcome.lines {
                        *line = line.replace(&root, "");
                    }
                    outcome
                })
                .map_err(|why| why.replace(&root, ""));
            let errors = String::from_utf8(errors).expect("text");
            (verb, errors.lines().map(str::to_owned).collect())
        }

        pub fn lines(&self, round: &str) -> Vec<String> {
            let (verb, faults) = self.thread(round);
            assert!(faults.is_empty(), "{faults:?}");
            let outcome = verb.expect("thread");
            assert_eq!(outcome.code, 0);
            outcome.lines
        }

        /// The reason of a refusal that wrote nothing.
        fn refused(&self, round: &str) -> String {
            let before = self.names();
            let (verb, faults) = self.thread(round);
            assert!(faults.is_empty(), "{faults:?}");
            assert_eq!(self.names(), before);
            verb.expect_err("refused")
        }

        /// The list with each case's change is refused with its faults, and
        /// nothing is written.
        fn faulty(&self, cases: &[Case<'_>]) {
            for (from, to, want) in cases {
                assert!(LIST.contains(from), "{from}");
                self.list(&LIST.replacen(from, to, 1));
                let before = self.names();
                let (verb, faults) = self.thread("1");
                assert_eq!(faults, *want, "{from} -> {to}");
                assert_eq!(verb, Err(format!("list.md: {} fault(s)", want.len())));
                assert_eq!(self.names(), before);
            }
        }

        pub fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.run.path())
                .expect("run")
                .map(|entry| entry.expect("entry").file_name().display().to_string())
                .collect();
            names.sort();
            names
        }
    }

    #[test]
    fn round_one_holds_every_item_of_the_list() {
        for kind in KINDS {
            let world = World::new(kind);
            assert_eq!(world.lines("1"), ["wrote thread-1.md", "items 3"]);
            assert_eq!(
                world.text("thread-1.md"),
                Some(THREAD.replace("REF", world.reference))
            );
            // Until a ballot is written, the thread follows the list.
            world.list(
                &LIST
                    .replace("Name it in the refusal", "Name it twice")
                    .replace('\n', "\r\n"),
            );
            assert_eq!(world.lines("1"), ["wrote thread-1.md", "items 3"]);
            assert_eq!(
                world.text("thread-1.md"),
                Some(
                    THREAD
                        .replace("REF", world.reference)
                        .replace("Name it in the refusal", "Name it twice")
                )
            );
        }
    }

    #[test]
    fn a_change_or_finding_not_in_exactly_one_item_is_named() {
        for kind in KINDS {
            let world = World::new(kind);
            let cases: &[Case] = &[
                (
                    "proposal-2,opus-1",
                    "opus-1",
                    &["proposal-2 is in no item's from: line"],
                ),
                ("codex-1\n", "\n", &["codex-1 is in no item's from: line"]),
                (
                    "from: cursor-1",
                    "from: cursor-1, codex-1",
                    &["codex-1 is in item 1 and item 3"],
                ),
                (
                    "from: cursor-1",
                    "from: cursor-1, codex-2",
                    &[
                        "item 3: from: codex-2, which is no change of the proposal and no finding of a review",
                    ],
                ),
                (
                    "from: cursor-1",
                    "from: cursor-1, proposal-9",
                    &[
                        "item 3: from: proposal-9, which is no change of the proposal and no finding of a review",
                    ],
                ),
                (
                    "from: cursor-1",
                    "from: cursor-1, proposal-8, proposal-7, proposal-6",
                    &[
                        "item 3: from: proposal-8, which is no change of the proposal and no finding of a review",
                        "item 3: from: proposal-7, which is no change of the proposal and no finding of a review",
                        "item 3: from: proposal-6, which is no change of the proposal and no finding of a review",
                    ],
                ),
            ];
            world.faulty(cases);
        }
    }

    #[test]
    fn a_line_out_of_the_lists_grammar_is_named_and_nothing_is_written() {
        for kind in KINDS {
            let world = World::new(kind);
            let other = match kind {
                ForgeKind::GitHub => "acme/audits#4",
                ForgeKind::GitLab => "acme/audits&4",
            };
            let unlisted =
                format!("item 2: prior: {other}, which decisions.md lists no decision of");
            let cases: &[Case] = &[
                (
                    "from: cursor-1",
                    "from: cursor-1\nfrom: cursor-1",
                    &["item 3: 2 from: lines, want one"],
                ),
                (
                    "from: cursor-1\n",
                    "",
                    &[
                        "item 3: 0 from: lines, want one",
                        "cursor-1 is in no item's from: line",
                    ],
                ),
                (
                    "from: cursor-1",
                    "from: ,",
                    &[
                        "item 3: from: names nothing",
                        "cursor-1 is in no item's from: line",
                    ],
                ),
                (
                    "prior: none\nform a: Name",
                    "form a: Name",
                    &["item 3: 0 prior: lines, want one"],
                ),
                (
                    "prior: none\nform a: Name",
                    "prior: none\nprior: none\nform a: Name",
                    &["item 3: 2 prior: lines, want one"],
                ),
                (
                    "prior: none\nform a: Name",
                    "prior: \nform a: Name",
                    &["item 3: an empty prior: line"],
                ),
                ("prior: REF:", &format!("prior: {other}:"), &[&unlisted]),
                (
                    "prior: REF:",
                    "prior: REF0:",
                    &[&format!(
                        "item 2: prior: {}0, which decisions.md lists no decision of",
                        world.reference
                    )],
                ),
                (
                    "form a: Name it in the refusal\n",
                    "",
                    &["item 3: no form a: line"],
                ),
                (
                    "form a: Name it in the refusal",
                    "form a:",
                    &[
                        "item 3: no form a: line",
                        "item 3: form a out of turn: want b",
                    ],
                ),
                (
                    "in the refusal\n",
                    "in the refusal\nform c (opus, round 1): Drop it\n",
                    &["item 3: form c out of turn: want b"],
                ),
                (
                    "## 3. Name",
                    "## 4. Name",
                    &["item 4 is numbered out of turn: want 3"],
                ),
                (
                    "# The list",
                    "## Notes",
                    &["a heading that is no item: ## Notes"],
                ),
            ];
            world.faulty(cases);
            world.list("Nothing yet.\n");
            assert_eq!(
                world.thread("1").1,
                ["no item: each is a heading ## <m>. <the item>"]
            );
        }
    }

    #[test]
    fn a_later_form_without_its_attribution_or_text_is_named() {
        let world = World::new(ForgeKind::GitHub);
        let after = "in the refusal\n";
        for form in [
            "form b",
            "form b:",
            "form b Replacement",
            "form b: Replacement",
            "form b(codex, round 1): Replacement",
            "form b (unknown): Replacement",
            "form b (codex): Replacement",
            "form b (unknown, round 1): Replacement",
            "form b (codex, unknown, round 1): Replacement",
            "form b (, round 1): Replacement",
            "form b (codex, round 0): Replacement",
            "form b (codex, round x): Replacement",
            "form b (codex, round 1) Replacement",
            "form b (codex, round 1):",
            "form b (session, combining, round 1): Replacement",
            "form b (session, combining a, round 1): Replacement",
            "form b (session, combining a and 2, round 1): Replacement",
            "form b (codex, combining a and b, round 1): Replacement",
        ] {
            world.faulty(&[(
                after,
                &format!("{after}{form}\n"),
                &[&format!(
                    "item 3: a form that is not form <letter> (<who>, round <k>): <text>: {form}"
                )],
            )]);
        }
        // The forms the tally and the session add, and a note.
        world.list(&LIST.replace(
            after,
            &format!(
                "{after}form b (codex, cursor, round 1): 180k (at most): no more\nform c (session, round 1): 160k\nform d (session, combining b and c, round 1): 170k\nform e (session, combining b, c and d, round 2): 175k\nform is a word a note may begin with\n"
            ),
        ));
        assert_eq!(world.lines("1"), ["wrote thread-1.md", "items 3"]);
    }

    #[test]
    fn a_file_beside_the_output_stays_as_it_was() {
        let world = World::new(ForgeKind::GitHub);
        for name in ["thread-1.md.tmp", "voted.md.tmp"] {
            world.write(name, "mine\n");
        }
        world.lines("1");
        world.write("proposal.md", NO_CHANGE);
        for reviewer in ["codex", "cursor", "opus"] {
            world.write(&format!("review-{reviewer}.md"), NO_REVIEW);
        }
        world.write("list.md", "");
        assert_eq!(world.lines("1")[0], "wrote voted.md");
        for name in ["thread-1.md.tmp", "voted.md.tmp"] {
            assert_eq!(world.text(name).as_deref(), Some("mine\n"));
        }
    }

    #[test]
    fn a_missing_input_is_refused() {
        for kind in KINDS {
            let world = World::new(kind);
            for round in ["0", "x", ""] {
                assert_eq!(
                    world.refused(round),
                    "--round must be a whole number above 0"
                );
            }
            world.remove("list.md");
            let no_list = "no list.md, or it is empty: the session writes it";
            assert_eq!(world.refused("1"), no_list);
            world.write("list.md", " \n");
            assert_eq!(world.refused("1"), no_list);
            for (text, why) in [
                (
                    "# What\n",
                    "proposal.md has no `## Proposed changes` heading",
                ),
                (
                    "## Proposed changes\n### 1. A\n### 1. B\n",
                    "proposal.md numbers two sections 1",
                ),
                ("\n", "no proposal.md, or it is empty"),
            ] {
                world.write("proposal.md", text);
                assert_eq!(world.refused("1"), why);
            }
            world.write("proposal.md", PROPOSAL);
            world.remove("decisions.md");
            assert_eq!(world.refused("1"), "no decisions.md, or it is empty");
            world.remove(RUN_FILE);
            assert!(world.refused("1").contains("has no run.tsv"));
        }
    }

    #[test]
    fn a_vote_waits_for_every_review() {
        for kind in KINDS {
            let world = World::new(kind);
            world.fail("cursor", 1);
            assert_eq!(world.refused("1"), "the reviews of cursor are not done");
            // Nothing proposed and nothing found so far is still no vote.
            world.write("proposal.md", NO_CHANGE);
            world.write("review-codex.md", NO_REVIEW);
            world.remove("review-opus.md");
            world.remove("list.md");
            assert_eq!(
                world.refused("1"),
                "the reviews of cursor, opus are not done"
            );
            for reviewer in ["codex", "cursor", "opus"] {
                world.fail(reviewer, 2);
            }
            assert_eq!(
                world.refused("1"),
                "no review written: every reviewer failed twice"
            );
        }
    }

    #[test]
    fn with_nothing_proposed_and_nothing_found_there_is_no_vote() {
        for kind in KINDS {
            let world = World::new(kind);
            world.write("proposal.md", NO_CHANGE);
            world.write("review-codex.md", NO_REVIEW);
            world.write("review-cursor.md", NO_REVIEW);
            world.fail("opus", 2);
            for list in [None, Some(""), Some("# The list\n\nNone.\n")] {
                world.remove("list.md");
                if let Some(list) = list {
                    world.write("list.md", list);
                }
                assert_eq!(
                    world.lines("1"),
                    [
                        "wrote voted.md",
                        "items 0",
                        "done included 0 discarded 0 undecided 0"
                    ]
                );
                assert_eq!(
                    world.text("voted.md").as_deref(),
                    Some(
                        "# The voted list\n\nNone: the proposal proposes no change, and no review found anything.\n"
                    )
                );
                assert_eq!(world.text("thread-1.md"), None);
                world.remove("voted.md");
                world.write("list.md", "");
            }
            world.write("review-codex.md", "head: 0123456\n## 1. bug: it stalls\n");
            assert_eq!(
                world.refused("1"),
                "no list.md, or it is empty: the session writes it"
            );
        }
    }

    /// Round 1's ballots leave item 2 open; `list.md` has the forms since.
    fn after_round_one(world: &World) {
        world.write(
            "tally-1.md",
            "# Round 1 of the vote: 4 voters (codex, cursor, opus, session), 3 for one form to include, 2 against to discard\n\n## 1. included form a: Cut the poll\nfor: a 4   against: 0   amend: 0\n\n## 2. open: Drain at 180k\nfor: a 1   against: 1   amend: 2\n\n## 3. discarded: open: Name the setting\nfor: none   against: 4   amend: 0\n",
        );
        for (voter, vote) in [
            (
                "codex",
                "head: 0123456\n## 1. for a: yes\n## 2. amend: too low\r\nprior: runs drained at 190k\r\nfix: Drain at 200k\r\n## 3. against: no\n",
            ),
            (
                "cursor",
                "## 1. for a: yes\n\n## 2. for a: it held\n\nform a: held in 3 of 3 sessions\n\n## 3. against: no\n",
            ),
            (
                "opus",
                "## 2. against: no figure\n## 1. for a: yes\n## 3. against: no\n",
            ),
            ("fable", "\r\nnone: timed out after 900s\r\n"),
            (
                "session",
                "## 1. for a: yes\n## 2. amend: too high\nfix: Drain at 160k\n## 3. against: no\n",
            ),
        ] {
            world.write(&format!("vote-1-{voter}.md"), vote);
        }
        world.list(&LIST.replace(
            "form a: Drain at 180k\n",
            "form a: Drain at 180k\nform b (codex, round 1): Drain at 200k\nform c (session, round 1): Drain at 160k\nform d (session, combining b and c, round 1): Drain between 160k and 200k\n",
        ));
    }

    #[test]
    fn a_later_round_holds_the_open_items_with_the_ballots_so_far() {
        for kind in KINDS {
            let world = World::new(kind);
            world.lines("1");
            assert_eq!(world.refused("2"), "no tally-1.md: tally 1 comes first");
            after_round_one(&world);
            assert_eq!(world.lines("2"), ["wrote thread-2.md", "items 1"]);
            let second = "\
# Round 2 of the vote

## 2. Drain at 180k
prior: REF: not taken: Drain early; new since: two sessions
form a: Drain at 180k
form b (codex, round 1): Drain at 200k
form c (session, round 1): Drain at 160k
form d (session, combining b and c, round 1): Drain between 160k and 200k
ballots in round 1:
- codex: amend: too low
  prior: runs drained at 190k
  fix: Drain at 200k
- cursor: for a: it held
  form a: held in 3 of 3 sessions
- opus: against: no figure
- fable: timed out after 900s (no vote)
- session: amend: too high
  fix: Drain at 160k
"
            .replace("REF", world.reference);
            assert_eq!(world.text("thread-2.md"), Some(second.clone()));

            // Round 3 shows both rounds; a voter with no file shows nothing.
            world.write("vote-2-codex.md", "## 2. for d: both\n");
            world.write("tally-2.md", "# Round 2\n\n## 2. open: Drain at 180k\n");
            assert_eq!(world.lines("3"), ["wrote thread-3.md", "items 1"]);
            assert_eq!(
                world.text("thread-3.md"),
                Some(format!(
                    "{}ballots in round 2:\n- codex: for d: both\n",
                    second.replace("Round 2", "Round 3")
                ))
            );

            // With nothing open, or an open item the list lost, no round 3.
            world.write("tally-2.md", "# Round 2\n\n## 4. open: Gone\n");
            assert_eq!(
                world.refused("3"),
                "item 4 is open, and list.md has no such item"
            );
            world.write(
                "tally-2.md",
                "# Round 2\n\n## 2. included form d: Drain at 180k\n",
            );
            assert_eq!(
                world.refused("3"),
                "round 2 left no item open: the vote is done"
            );
        }
    }

    #[test]
    fn a_thread_is_frozen_once_a_ballot_is_written() {
        for kind in KINDS {
            let world = World::new(kind);
            world.lines("1");
            let first = world.text("thread-1.md");
            // Another round's ballot freezes nothing.
            world.write("vote-10-codex.md", "## 1. for a: yes\n");
            assert_eq!(world.lines("1"), ["wrote thread-1.md", "items 3"]);
            world.write("vote-1-session.md", "## 1. for a: yes\n");
            world.list("## 1. Another list\n");
            assert_eq!(world.lines("1"), ["kept thread-1.md", "items 3"]);
            assert_eq!(world.text("thread-1.md"), first);
            let no_list = "no list.md, or it is empty: the session writes it";
            world.remove("list.md");
            assert_eq!(world.refused("1"), no_list);

            // Nor does a vote that has begun turn into nothing to vote on.
            world.write("proposal.md", NO_CHANGE);
            for reviewer in ["codex", "cursor", "opus"] {
                world.write(&format!("review-{reviewer}.md"), NO_REVIEW);
            }
            assert_eq!(world.refused("1"), no_list);
            world.write("list.md", "\n");
            assert_eq!(world.refused("1"), no_list);
            world.write("list.md", "Only a note.\n");
            assert_eq!(world.lines("1"), ["kept thread-1.md", "items 3"]);
            assert_eq!(world.text("thread-1.md"), first);
            assert_eq!(world.text("voted.md"), None);
        }
    }
}
