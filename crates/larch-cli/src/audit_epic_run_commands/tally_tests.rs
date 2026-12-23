//! `larch audit-epic-run tally` over run directories made from both fake
//! forges (#9239).
#[cfg(test)]
mod tally_verb_tests {
    use super::super::{
        tally::{TallyArgs, tally},
        thread_tests::thread_verb_tests::{KINDS, World},
    };
    use crate::implement_epic_commands::Outcome;
    use larch_core::audit_epic_run::filing::voted_items;
    use std::collections::BTreeMap;

    const VOTERS: [&str; 5] = ["codex", "cursor", "opus", "fable", "session"];
    const TALLY: &str = "\
# Round 1 of the vote: 5 voters (codex, cursor, opus, fable, session), 4 for one form to include, 2 against to discard

## 1. included form a: Cut the poll
for: a 4   against: 1   amend: 0

## 2. open: Drain at 180k
for: a 1   against: 1   amend: 3

## 3. included form a: Name the setting
for: a 5   against: 0   amend: 0
";
    const ADDED: &str = "form a: Drain at 180k
form b (codex, cursor, round 1): 180k
form c (opus, round 1): 160k
";
    const VOTED: &str = "\
# The voted list

Voted by codex, cursor, opus, fable and the audit's session, through round 2 of 3 at most: included at every voter but one for a form (3 at least), discarded at 2 against.

## Included
### 1. Cut the poll
included form a (round 1)
from: proposal-1, codex-1
prior: none
form a: Wait on the job alone

### 2. Drain at 180k
included form d (round 2)
from: proposal-2,opus-1
prior: REF: not taken: Drain early; new since: two sessions
form d (session, combining b and c, round 1): 180k, or 160k with three owners

### 3. Name the setting
included form a (round 1)
from: cursor-1
prior: none
form a: Name it in the refusal
";
    const OUT: &str = "none: timed out after 900s\n";

    impl World {
        /// `tally --round <round>` under a cap, with the faults it printed.
        fn tally(&self, round: &str, cap: &str) -> (Result<Outcome, String>, Vec<String>) {
            let args = TallyArgs {
                run: self.run.path().to_path_buf(),
                round: round.to_owned(),
            };
            let lookup =
                |name: &str| (name == "LARCH_AUDIT_EPIC_RUN_VOTE_ROUNDS").then(|| cap.to_owned());
            let mut errors = Vec::new();
            let root = format!("{}/", self.run.path().display());
            let verb = tally(&args, lookup, &mut errors).map_err(|why| why.replace(&root, ""));
            let errors = String::from_utf8(errors).expect("text");
            (verb, errors.lines().map(str::to_owned).collect())
        }

        /// The lines of a tally that exits with `code`.
        fn counted(&self, round: &str, cap: &str, code: u8) -> Vec<String> {
            let (verb, faults) = self.tally(round, cap);
            assert!(faults.is_empty(), "{faults:?}");
            let outcome = verb.expect("tally");
            assert_eq!(outcome.code, code);
            outcome.lines
        }

        /// The faults and the reason of a tally that changed nothing.
        fn uncounted(&self, round: &str, cap: &str) -> (Vec<String>, String) {
            let before = self.files();
            let (verb, faults) = self.tally(round, cap);
            assert_eq!(self.files(), before);
            (faults, verb.expect_err("refused"))
        }

        fn files(&self) -> BTreeMap<String, Option<String>> {
            self.names()
                .into_iter()
                .map(|name| {
                    let text = self.text(&name);
                    (name, text)
                })
                .collect()
        }

        fn vote(&self, round: usize, voter: &str, text: &str) {
            self.write(&format!("vote-{round}-{voter}.md"), text);
        }

        /// Round 1 as the acceptance has it, its ballots written.
        fn first_round(kind: larch_core::implement_epic::forge::ForgeKind) -> Self {
            let world = Self::new(kind);
            world.lines("1");
            for (voter, one, two) in [
                ("codex", "for a", "amend: late\nfix: 180k"),
                ("cursor", "for a", "amend: late too\r\nfix: 180k \r"),
                ("opus", "against", "amend: later\nfix: 160k"),
                ("fable", "for a", "against: no"),
                ("session", "for a", "for a: enough"),
            ] {
                world.vote(
                    1,
                    voter,
                    &format!("## 1. {one}: why\n## 2. {two}\n## 3. for a: why\n"),
                );
            }
            world
        }

        /// Round 1 counted, the session's combination added, and round 2's
        /// thread written.
        fn second_round(kind: larch_core::implement_epic::forge::ForgeKind) -> Self {
            let world = Self::first_round(kind);
            world.counted("1", "", 0);
            let list = world.text("list.md").expect("list");
            let combined = format!(
                "{ADDED}form d (session, combining b and c, round 1): 180k, or 160k with three owners\n"
            );
            world.write("list.md", &list.replace(ADDED, &combined));
            assert_eq!(world.lines("2"), ["wrote thread-2.md", "items 1"]);
            world
        }
    }

    #[test]
    fn round_one_decides_what_it_can_and_adds_the_amendments_once() {
        for kind in KINDS {
            let world = World::first_round(kind);
            let list = world.text("list.md").expect("list");
            let lines = [
                "1 included form a",
                "2 open",
                "3 included form a",
                "due vote 2",
            ];
            assert_eq!(world.counted("1", "", 0), lines);
            assert_eq!(world.text("tally-1.md").as_deref(), Some(TALLY));
            assert_eq!(
                world.text("list.md"),
                Some(list.replace("form a: Drain at 180k\n", ADDED))
            );
            let voted = world.text("voted.md").expect("voted");
            let open = format!(
                "\n## Still open\n### 2. Drain at 180k\nopen (round 1)\nfrom: proposal-2,opus-1\nprior: {}: not taken: Drain early; new since: two sessions\n{ADDED}",
                world.reference
            );
            assert!(voted.ends_with(&open), "{voted}");
            assert!(!voted.contains("The panel read"), "{voted}");

            let files = world.files();
            assert_eq!(world.counted("1", "", 0), lines);
            assert_eq!(world.files(), files);
        }
    }

    #[test]
    fn a_later_round_counts_without_the_voter_that_is_out() {
        for kind in KINDS {
            let world = World::second_round(kind);
            world.vote(2, "fable", OUT);
            for voter in ["codex", "cursor", "session"] {
                world.vote(2, voter, "## 2. for d: both hold\n");
            }
            world.vote(2, "opus", "## 2. against: no\n");
            // Round 1 decided items 1 and 3 as its thread had them.
            let list = world.text("list.md").expect("list");
            world.write(
                "list.md",
                &list
                    .replace("Wait on the job alone", "Poll twice")
                    .replace("## 1. Cut the poll", "## 1. Poll")
                    .replace("Name it in the refusal", "Leave it"),
            );
            assert_eq!(
                world.counted("2", "", 0),
                [
                    "2 included form d",
                    "done included 3 discarded 0 undecided 0"
                ]
            );
            assert_eq!(
                world.text("tally-2.md").as_deref(),
                Some(
                    "# Round 2 of the vote: 4 voters (codex, cursor, opus, session), 3 for one form to include, 2 against to discard\n\n## 2. included form d: Drain at 180k\nfor: d 3   against: 1   amend: 0\n"
                )
            );
            let voted = VOTED.replace("REF", world.reference);
            assert_eq!(world.text("voted.md"), Some(voted.clone()));
            // `file` reads the items as they are here.
            let items = voted_items(&voted).expect("items");
            let numbers: Vec<_> = items.iter().map(|(number, _)| *number).collect();
            assert_eq!(numbers, [1, 2, 3]);

            // What the panel read is said after the voter line.
            world.write(
                "panel/snapshot",
                "snapshot shipped 58.2.0 no source commit is known\n",
            );
            world.counted("2", "", 0);
            assert_eq!(
                world.text("voted.md"),
                Some(voted.replace(
                    "2 against.\n",
                    "2 against.\nThe panel read the shipped skill text: the Rust was not read.\n"
                ))
            );
            // An earlier round can't be counted over a later one.
            assert_eq!(
                world.uncounted("1", ""),
                (vec![], "round 1 is closed: tally-2.md is there".to_owned())
            );
        }
    }

    #[test]
    fn a_ballots_forms_are_the_threads() {
        for kind in KINDS {
            let world = World::second_round(kind);
            for voter in VOTERS {
                world.vote(2, voter, "## 2. for d: both hold\n");
            }
            let list = world.text("list.md").expect("list");
            let gained = list.replace(
                "with three owners\n",
                "with three owners\nform e (session, combining a and b, round 1): more\n",
            );
            world.write("list.md", &gained);
            world.vote(2, "opus", "## 2. for e: more\n");
            assert_eq!(
                world.uncounted("2", ""),
                (
                    vec!["vote-2-opus.md: item 2: for e, a form the item has not".to_owned()],
                    "round 2: 1 fault(s)".to_owned()
                )
            );
            // `d` is gone from the list, and the thread still has it.
            let without: String = list
                .split_inclusive('\n')
                .filter(|line| !line.starts_with("form d"))
                .collect();
            world.write("list.md", &without);
            world.vote(2, "opus", "## 2. for d: both hold\n");
            assert_eq!(world.counted("2", "", 0)[0], "2 included form d");
            let voted = world.text("voted.md").expect("voted");
            assert!(voted.contains("\nform d (session,"), "{voted}");
        }
    }

    #[test]
    fn the_last_round_leaves_an_open_item_to_the_person_with_every_form() {
        for kind in KINDS {
            let world = World::first_round(kind);
            assert_eq!(
                world.counted("1", "1", 0),
                [
                    "1 included form a",
                    "2 undecided",
                    "3 included form a",
                    "done included 2 discarded 0 undecided 1"
                ]
            );
            let voted = world.text("voted.md").expect("voted");
            assert!(voted.contains("through round 1 of 1 at most"), "{voted}");
            let (_, undecided) = voted
                .split_once(
                    "\n\n## Undecided: for the person\n### 2. Drain at 180k\nundecided (round 1)\n",
                )
                .unwrap_or_else(|| panic!("{voted}"));
            assert!(undecided.ends_with(ADDED), "{undecided}");
        }
    }

    #[test]
    fn two_against_discard_and_the_item_keeps_its_forms() {
        for kind in KINDS {
            let world = World::first_round(kind);
            world.vote(
                1,
                "session",
                "## 1. against: no\n## 2. against: no\n## 3. for a: y\n",
            );
            assert_eq!(
                world.counted("1", "", 0),
                [
                    "1 discarded",
                    "2 discarded",
                    "3 included form a",
                    "done included 1 discarded 2 undecided 0"
                ]
            );
            // A decided item takes no amendment.
            assert!(!world.text("list.md").expect("list").contains("form b"));
            let voted = world.text("voted.md").expect("voted");
            assert!(
                voted.contains("\n\n## Discarded\n### 1. Cut the poll\ndiscarded (round 1)\nfrom: proposal-1, codex-1\nprior: none\nform a: Wait on the job alone\n\n### 2. "),
                "{voted}"
            );
        }
    }

    #[test]
    fn missing_ballots_and_too_few_voters_are_said_apart_and_write_nothing() {
        for kind in KINDS {
            let world = World::first_round(kind);
            for voter in ["opus", "fable", "session"] {
                world.remove(&format!("vote-1-{voter}.md"));
            }
            let before = world.files();
            assert_eq!(world.counted("1", "", 0), ["due vote 1 opus fable session"]);
            assert_eq!(world.files(), before);

            let world = World::second_round(kind);
            for voter in ["codex", "session"] {
                world.vote(2, voter, "## 2. for d: both hold\n");
            }
            for voter in ["cursor", "opus", "fable"] {
                world.vote(2, voter, OUT);
            }
            let before = world.files();
            assert_eq!(
                world.counted("2", "", 3),
                ["no quorum 2 2 voter(s): codex session"]
            );
            assert_eq!(world.files(), before);
        }
    }

    #[test]
    fn a_faulty_file_is_refused_by_name_and_the_sessions_vote_is_never_none() {
        for kind in KINDS {
            let world = World::first_round(kind);
            world.vote(1, "cursor", "none:\r\n\r\n");
            world.vote(
                1,
                "opus",
                "## 1. for a | amend: x\r\n## 2. amend: x\r\nfix: \r\n",
            );
            world.vote(1, "session", "\r\nnone: busy\r\n");
            assert_eq!(
                world.uncounted("1", ""),
                (
                    [
                        "vote-1-cursor.md: a none: line with no why: a voter out has none: <why> as its file's sole line",
                        "vote-1-opus.md: item 1: a ballot that is none of for <form>:, against: or amend:",
                        "vote-1-opus.md: item 2: amend with no fix: line",
                        "vote-1-opus.md: no ballot for item 3",
                        "vote-1-session.md: the session's own vote is never none:",
                    ]
                    .map(str::to_owned)
                    .to_vec(),
                    "round 1: 5 fault(s)".to_owned()
                )
            );
        }
    }

    #[test]
    fn a_round_out_of_turn_a_bad_cap_and_a_missing_file_are_refused() {
        for kind in KINDS {
            let world = World::second_round(kind);
            let refused = |round: &str, cap: &str| {
                let (faults, why) = world.uncounted(round, cap);
                assert!(faults.is_empty(), "{faults:?}");
                why
            };
            assert_eq!(refused("0", ""), "--round must be a whole number above 0");
            assert_eq!(
                refused("4", ""),
                "round 4 is past the cap of 3 (LARCH_AUDIT_EPIC_RUN_VOTE_ROUNDS)"
            );
            for cap in ["0", "three", "2.5", "-1"] {
                assert_eq!(
                    refused("1", cap),
                    "LARCH_AUDIT_EPIC_RUN_VOTE_ROUNDS must be a whole number above 0"
                );
            }
            assert_eq!(refused("3", ""), "no thread-3.md, or it is empty");
            let tally = world.text("tally-1.md").expect("tally");
            world.remove("tally-1.md");
            assert_eq!(refused("2", ""), "no tally-1.md: tally 1 comes first");
            let (cut, _) = tally.split_once("\n## 3. ").expect("item 3");
            let twice = format!("{tally}\n## 3. open: Name the setting\n");
            for text in [cut, twice.as_str()] {
                world.write("tally-1.md", text);
                assert_eq!(
                    refused("2", ""),
                    "tally-1.md has not one outcome for each item of thread-1.md"
                );
            }
            world.write("tally-1.md", &tally);
            let list = world.text("list.md").expect("list");
            world.remove("list.md");
            assert_eq!(refused("2", ""), "no list.md, or it is empty");
            // An item that never was in the vote.
            for voter in VOTERS {
                world.vote(2, voter, "## 2. for d: both hold\n");
            }
            world.write("list.md", &format!("{list}\n## 4. New\nform a: x\n"));
            assert_eq!(
                refused("2", ""),
                "list.md's items are not the ones thread-1.md has"
            );
        }
    }

    #[test]
    fn a_form_after_z_is_refused_and_a_known_text_adds_none() {
        for kind in KINDS {
            let world = World::first_round(kind);
            let list = world.text("list.md").expect("list");
            let full = |last: char| -> String {
                let forms: Vec<String> = ('b'..=last)
                    .map(|letter| format!("form {letter} (opus, round 1): text {letter}\r\n"))
                    .collect();
                let forms = forms.concat();
                list.replace(
                    "form a: Drain at 180k\n",
                    &format!("form a: Drain at 180k\r\n{forms}"),
                )
            };
            world.write("list.md", &full('y'));
            assert_eq!(
                world.uncounted("1", "").1,
                "item 2 has no letter left after z for a new form: 160k"
            );
            let known = full('z')
                .replace("text c", "180k")
                .replace("text z", "160k");
            world.write("list.md", &known);
            world.counted("1", "", 0);
            assert_eq!(world.text("list.md"), Some(known));
        }
    }
}
