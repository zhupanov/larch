//! The operator's rules in the epic (#9160), on both fake forges: `rule`
//! puts the entry into the description under the epic's write lock, again
//! on a changed body and at most 5 times, folds as a checkpoint folds,
//! writes nothing for an entry already there, and reads the entry back.
#[cfg(test)]
mod operator_rules_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        RuleArgs,
        locks::EpicLocks,
        rule::{CHANGED_FIVE_TIMES, NEEDS_PUBLIC_WORDING, rule, write_failed},
    };
    use larch_core::implement_epic::{
        blocks::{self, parts},
        forge::ForgeKind,
        rules,
    };
    use larch_test_support::{BodyEdit, CallHook, LostWrite};
    use std::{fs, path::PathBuf};

    const PLAN: &str = "<!-- implement-epic:plan:begin -->\n| Step | Status | Issue | Blocked by | What |\n|---|---|---|---|---|\n<!-- implement-epic:plan:end -->\n";
    const STATE: &str = "<!-- implement-epic:state:begin -->\nProtocol: 2\n\n```state.tsv\nstep\tkind\n```\n<!-- implement-epic:state:end -->\n";
    const PROPOSAL: &str =
        "<!-- larch:epic-proposal:start -->\n{\"leaves\":[1]}\n<!-- larch:epic-proposal:end -->\n";
    const RULE: &str = "merge acme/widgets#12 by hand\n";

    fn world(kind: ForgeKind, body: &str) -> World {
        let world = World::new(kind, names(kind).epic);
        world.forge.add_issue(names(kind).epic, "[EPIC] Big", body);
        world
    }

    fn body(world: &World, kind: ForgeKind) -> String {
        world.forge.state().issues[names(kind).epic].body.clone()
    }

    fn writes(world: &World) -> usize {
        world
            .forge
            .state()
            .calls
            .iter()
            .filter(|call| call.starts_with("write-body "))
            .count()
    }

    fn file(world: &World, text: &str) -> PathBuf {
        let path = world.scratch().join("rule.md");
        fs::write(&path, text).expect("rule file");
        path
    }

    fn args(world: &World, kind: ForgeKind, text: &str) -> RuleArgs {
        RuleArgs {
            epic: names(kind).epic.to_owned(),
            scope: "step s4".to_owned(),
            question: "q3".to_owned(),
            date: Some("2026-01-02".to_owned()),
            file: Some(file(world, text)),
        }
    }

    fn entry(text: &str) -> Vec<String> {
        rules::entry("2026-01-02", "step s4", "q3", text).expect("entry")
    }

    fn printed(kind: ForgeKind, word: &str) -> Vec<String> {
        vec![format!("rule\t{word}\t{}", names(kind).epic)]
    }

    /// Acceptance 2 and 4: between the plan and state blocks; the same rule
    /// again writes nothing; `/epic`'s record comes through byte for byte.
    fn written_once(kind: ForgeKind) {
        let start = format!("Goal.\n\n{PLAN}{STATE}\n{PROPOSAL}");
        let world = world(kind, &start);
        assert_eq!(
            lines(rule(&args(&world, kind, RULE))),
            printed(kind, "written")
        );
        let after = body(&world, kind);
        assert_eq!(
            after,
            rules::insert_entry(&start, &entry(RULE)).expect("insert")
        );
        let section = after.find(rules::HEADING).expect("section");
        assert!(after.find(PLAN).expect("plan") < section);
        assert!(section < after.find(STATE).expect("state"));
        assert!(after.ends_with(&format!("{STATE}\n{PROPOSAL}")));
        assert_eq!(
            larch_core::epic_proposal_block(&after),
            larch_core::epic_proposal_block(&start)
        );
        assert_eq!(writes(&world), 1);
        assert_eq!(
            lines(rule(&args(&world, kind, RULE))),
            printed(kind, "there")
        );
        assert_eq!(writes(&world), 1);
        assert_eq!(body(&world, kind), after);
        // The lock is let go.
        let lock = EpicLocks::new(
            &world.scratch().join("locks"),
            kind,
            "forge.test",
            names(kind).epic,
        );
        assert!(!lock.write.exists());
    }

    /// A rule the description's redaction would change is refused before any
    /// call, again as often as it is run (#9784).
    #[test]
    fn a_rule_that_needs_public_wording_writes_nothing() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let start = format!("Goal.\n\n{PLAN}{STATE}\n{PROPOSAL}");
            let world = world(kind, &start);
            for private in [
                "use /Users/me/tools/run.sh\n".to_owned(),
                "run /Users/me/run.sh now\n".to_owned(),
                "run `/home/me/run.sh` now\n".to_owned(),
                format!("log in with ghp_{}\n", "a".repeat(24)),
                "-----BEGIN RSA PRIVATE KEY-----\n".to_owned(),
            ] {
                for _ in 0..2 {
                    let why = rule(&args(&world, kind, &private)).expect_err("private");
                    assert_eq!(why, NEEDS_PUBLIC_WORDING);
                }
            }
            assert_eq!(body(&world, kind), start);
            assert_eq!(world.forge.state().calls, Vec::<String>::new());
            assert_eq!(
                lines(rule(&args(&world, kind, RULE))),
                printed(kind, "written")
            );
        }
    }

    /// Acceptance 9: each refusal leaves the epic as it is.
    fn refusals(kind: ForgeKind) {
        let start = format!("Goal.\n\n{PLAN}{STATE}");
        let world = world(kind, &start);
        let mut cases = Vec::new();
        let mut date = args(&world, kind, RULE);
        date.date = Some("2026-13-01".to_owned());
        cases.push(date);
        let mut scope = args(&world, kind, RULE);
        scope.scope = "step | s4".to_owned();
        cases.push(scope);
        let mut question = args(&world, kind, RULE);
        question.question = "q 3".to_owned();
        cases.push(question);
        let mut missing = args(&world, kind, RULE);
        missing.file = Some(world.scratch().join("no such file"));
        cases.push(missing);
        for case in &cases {
            assert!(rule(case).is_err());
        }
        assert!(rule(&args(&world, kind, " \n\n")).is_err());
        assert_eq!(body(&world, kind), start);
        assert_eq!(writes(&world), 0);
    }

    /// Acceptance 10: a change between the read and the write is kept, and
    /// the entry put in again on a fresh read; 5 changes refuse.
    fn changed_between(kind: ForgeKind) {
        let start = format!("Goal.\n\n{PLAN}{STATE}");
        let world = world(kind, &start);
        let person = "\nA person's line.\n";
        world
            .forge
            .state()
            .body_edits
            .push_back(BodyEdit::Append(person.to_owned()));
        assert_eq!(
            lines(rule(&args(&world, kind, RULE))),
            printed(kind, "written")
        );
        let after = body(&world, kind);
        assert!(after.ends_with(person), "{after}");
        assert!(rules::holds(&after, &entry(RULE)).expect("holds"));
        assert_eq!(writes(&world), 1);

        let world = self::world(kind, &start);
        for _ in 0..5 {
            world
                .forge
                .state()
                .body_edits
                .push_back(BodyEdit::Append("x\n".to_owned()));
        }
        assert_eq!(
            rule(&args(&world, kind, RULE)),
            Err(CHANGED_FIVE_TIMES.to_owned())
        );
        assert_eq!(writes(&world), 0);
    }

    /// Acceptance 11: a write the forge drops is refused at the read-back; a
    /// write whose answer was lost and that applied nothing is made again.
    fn read_back(kind: ForgeKind) {
        let start = format!("Goal.\n\n{PLAN}{STATE}");
        let world = world(kind, &start);
        world
            .forge
            .state()
            .lost_writes
            .push_back(LostWrite::Unapplied);
        assert_eq!(
            rule(&args(&world, kind, RULE)),
            Err(format!(
                "the rule isn't read back from {}: run rule again, which writes it where it isn't there",
                names(kind).epic
            ))
        );
        assert_eq!(body(&world, kind), start);
        assert_eq!(
            lines(rule(&args(&world, kind, RULE))),
            printed(kind, "written")
        );

        for lost in [LostWrite::Dropped, LostWrite::Applied] {
            let world = self::world(kind, &start);
            world.forge.state().lost_writes.push_back(lost);
            assert_eq!(
                lines(rule(&args(&world, kind, RULE))),
                printed(kind, "written")
            );
            assert_eq!(writes(&world), 1, "{lost:?}");
        }
    }

    /// #9322: a forge that fails every body write, applying nothing, is
    /// named as failing, with its last error; a server error whose next read
    /// finds another writer's body keeps the changed refusal.
    fn writes_fail(kind: ForgeKind) {
        let start = format!("Goal.\n\n{PLAN}{STATE}");
        let world = world(kind, &start);
        world
            .forge
            .state()
            .failing
            .insert("write_epic_body".to_owned());
        assert_eq!(
            rule(&args(&world, kind, RULE)),
            Err(write_failed("failed: write_epic_body returned 502"))
        );
        assert_eq!(body(&world, kind), start);

        let world = self::world(kind, &start);
        let forge = world.forge.clone();
        {
            let mut state = world.forge.state();
            state.failing.insert("write_epic_body".to_owned());
            state.before.insert(
                "write_epic_body".to_owned(),
                CallHook(Box::new(move || {
                    forge
                        .state()
                        .issues
                        .get_mut(names(kind).epic)
                        .expect("epic")
                        .body
                        .push_str("x\n");
                })),
            );
        }
        assert_eq!(
            rule(&args(&world, kind, RULE)),
            Err(CHANGED_FIVE_TIMES.to_owned())
        );
        assert_eq!(writes(&world), 0);
    }

    /// A protocol-2 body of exactly `size` on `kind`'s forge: `prose`, then
    /// a state block whose table fills the rest.
    fn sized(prose: &str, size: usize) -> String {
        let head = format!(
            "{prose}\n\n<!-- implement-epic:state:begin -->\nProtocol: 2\n\n```state.tsv\n"
        );
        let tail = "```\n<!-- implement-epic:state:end -->\n";
        let mut fill = String::new();
        let room = size - head.len() - tail.len();
        while fill.len() + 100 <= room {
            fill.push_str(&"x".repeat(99));
            fill.push('\n');
        }
        let left = room - fill.len();
        if left > 0 {
            fill.push_str(&"y".repeat(left - 1));
            fill.push('\n');
        }
        format!("{head}{fill}{tail}")
    }

    /// Acceptance 12: near the limit the body folds as a checkpoint folds
    /// it, the entry in place; over it even folded, the epic is unchanged; a
    /// protocol-1 epic is never folded.
    fn near_the_limit(kind: ForgeKind) {
        let (limit, _) = parts::limit(kind);
        let start = sized("Goal.", limit - 10);
        let world = world(kind, &start);
        assert_eq!(
            lines(rule(&args(&world, kind, RULE))),
            printed(kind, "written")
        );
        let after = body(&world, kind);
        assert!(parts::size(&after, kind) <= limit);
        assert_eq!(parts::listings(&after).expect("listed")[0].name, "state");
        assert!(rules::holds(&after, &entry(RULE)).expect("holds"));
        let unfolded =
            block_on(parts::unfold(world.dyn_forge(), names(kind).epic, &after)).expect("unfold");
        assert_eq!(
            unfolded,
            rules::insert_entry(&start, &entry(RULE)).expect("insert")
        );

        let over = format!("{}\n\n{STATE}", "p".repeat(limit));
        let world = self::world(kind, &over);
        let refused = rule(&args(&world, kind, RULE)).expect_err("over");
        assert!(refused.contains("the epic is left as it is"), "{refused}");
        assert_eq!(body(&world, kind), over);
        assert_eq!(writes(&world), 0);

        let one = sized("Goal.", limit - 10).replace("Protocol: 2\n\n", "");
        let world = self::world(kind, &one);
        let refused = rule(&args(&world, kind, RULE)).expect_err("protocol 1");
        assert!(refused.contains("never folded"), "{refused}");
        assert_eq!(body(&world, kind), one);
        assert!(blocks::read_block(&one, "state").is_some());
    }

    /// Acceptance 1 and 3 end to end: a bare description gets the section at
    /// its end; a second rule goes at the end of the section.
    fn appended(kind: ForgeKind) {
        let world = world(kind, "Goal.\n");
        assert_eq!(
            lines(rule(&args(&world, kind, RULE))),
            printed(kind, "written")
        );
        let mut second = args(&world, kind, "then land\n");
        second.question = "-".to_owned();
        second.scope = "the run".to_owned();
        assert_eq!(lines(rule(&second)), printed(kind, "written"));
        assert_eq!(
            body(&world, kind),
            format!(
                "Goal.\n\n{}\n\n{}\n\n{}\n\n(2026-01-02, the run):\n\n> then land\n",
                rules::HEADING,
                rules::INTRO,
                entry(RULE).join("\n")
            )
        );
    }

    fn all(kind: ForgeKind) {
        written_once(kind);
        refusals(kind);
        changed_between(kind);
        read_back(kind);
        writes_fail(kind);
        near_the_limit(kind);
        appended(kind);
    }

    #[test]
    fn operator_rules_on_github() {
        all(ForgeKind::GitHub);
    }

    #[test]
    fn operator_rules_on_gitlab() {
        all(ForgeKind::GitLab);
    }
}
