//! Whose epic comments count on GitHub (#9819): a per-session comment or an
//! overflow part counts only when the forge says that its author can write to
//! the epic's repository, and a failed read refuses.
#[cfg(test)]
mod comment_writers_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::checkpoint::{carry_costs, clean_parts, write_comments};
    use larch_core::implement_epic::{
        blocks::{compose_publication, parts::part_marker},
        forge::{AccessTier, Comment, ForgeKind},
    };

    const KEY: &str = "20261201T100000Z-00aa";
    const OTHER: &str = "20261130T100000Z-00aa";

    /// A world with one comment of `body` on the epic by `ann`, whose access
    /// to the epic's repository is `tier`.
    fn world(tier: AccessTier, body: &str) -> World {
        let epic = names(ForgeKind::GitHub).epic;
        let world = World::new(ForgeKind::GitHub, epic);
        world.forge.add_issue(epic, "Epic", "");
        let (project, _) = epic.split_once('#').expect("an epic reference");
        world.forge.set_tier(project, "ann", tier);
        let comment = Comment {
            id: "77".to_owned(),
            author: "ann".to_owned(),
            author_id: "7".to_owned(),
            trusted: true,
            body: body.to_owned(),
            created_at: String::new(),
            system: false,
        };
        world
            .forge
            .state()
            .issues
            .get_mut(epic)
            .expect("epic")
            .comments
            .push(comment);
        world
    }

    fn unread(world: &World) {
        let failing = "access_level".to_owned();
        world.forge.state().failing.insert(failing);
    }

    fn bodies(world: &World) -> Vec<String> {
        world.forge.state().issues[names(ForgeKind::GitHub).epic]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    fn publication(key: &str) -> String {
        compose_publication("timeline", key, &"a".repeat(32), "old\n").remove(0)
    }

    fn write(world: &World) -> Result<(), String> {
        let epic = names(ForgeKind::GitHub).epic;
        block_on(write_comments(
            world.dyn_forge(),
            epic,
            "timeline",
            KEY,
            "new\n",
        ))
    }

    #[test]
    fn a_session_comment_counts_by_its_authors_access() {
        let old = publication(KEY);
        for tier in [AccessTier::None, AccessTier::Read] {
            let world = world(tier, &old);
            write(&world).expect("written");
            let bodies = bodies(&world);
            assert_eq!(bodies.len(), 2, "{tier:?}: a new comment beside it");
            assert_eq!(bodies[0], old, "{tier:?}: left alone");
        }
        for tier in [AccessTier::Write, AccessTier::Maintain, AccessTier::Admin] {
            let world = world(tier, &old);
            write(&world).expect("written");
            let bodies = bodies(&world);
            assert_eq!(bodies.len(), 1, "{tier:?}: edited in place");
            assert!(bodies[0].contains("new\n"), "{tier:?}: {bodies:?}");
        }

        let world = world(AccessTier::Write, &old);
        unread(&world);
        let refused = write(&world).expect_err("unread");
        assert!(refused.contains("ann's access to"), "{refused}");
        assert_eq!(bodies(&world), [old], "nothing is written");
    }

    #[test]
    fn a_part_is_cleaned_up_by_its_authors_access() {
        let epic = names(ForgeKind::GitHub).epic;
        let part = format!("{}\nstate\n```text\nx\n```\n", part_marker("state", 1, 1));
        let clean = |world: &World| block_on(clean_parts(world.dyn_forge(), epic, "Body.\n"));
        for (tier, left) in [
            (AccessTier::None, 1),
            (AccessTier::Read, 1),
            (AccessTier::Write, 0),
        ] {
            let world = world(tier, &part);
            assert_eq!(clean(&world), Vec::<String>::new());
            assert_eq!(bodies(&world).len(), left, "{tier:?}");
        }

        let world = world(AccessTier::Write, &part);
        unread(&world);
        let lines = clean(&world);
        assert!(
            lines.len() == 1 && lines[0].starts_with("parts left: ann's access to"),
            "{lines:?}"
        );
        assert_eq!(bodies(&world), [part], "nothing is deleted");
    }

    #[test]
    fn costs_are_carried_by_their_authors_access() {
        let epic = names(ForgeKind::GitHub).epic;
        // A timeline with no costs comment is named, once its author counts.
        let timeline = publication(OTHER);
        let carried = |world: &World| {
            block_on(carry_costs(world.dyn_forge(), epic, &world.run, KEY, None)).join("\n")
        };
        let of = |tier| carried(&world(tier, &timeline));
        assert!(!of(AccessTier::Read).contains(OTHER));
        assert!(of(AccessTier::Write).contains(OTHER));

        let world = world(AccessTier::Write, &timeline);
        unread(&world);
        let lines = carried(&world);
        assert!(
            lines.starts_with("carried unread ann's access to"),
            "{lines}"
        );
    }
}
