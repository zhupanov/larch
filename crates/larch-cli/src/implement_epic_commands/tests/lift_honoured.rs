//! `lift_section_honoured` (#9201) on both fake forges: a section written
//! and kept only by accounts at `Maintain` or above is honoured; every other
//! case names its reason.
#[cfg(test)]
mod lift_honoured_tests {
    use larch_core::implement_epic::{
        forge::{AccessTier, Account, ForgeKind},
        lift::{Honoured, LIFT_MARKER, filed_by, lift_section_honoured},
    };
    use larch_test_support::FakeRunForge;

    const ISSUE: &str = "a/one#1";

    fn named(login: &str) -> Account {
        Account {
            id: format!("id-{login}"),
            login: login.to_owned(),
        }
    }

    fn body() -> String {
        format!(
            "Do it.\n\n{LIFT_MARKER}\n{}\n",
            filed_by("issue", "run-1", "1").expect("marker")
        )
    }

    /// An issue in `a/one` by `ann`, edited by `editors`, with `ann` and
    /// `max` at `Maintain` in `a/one` (or Admin), `wes` at `Write`.
    fn world(kind: ForgeKind, body: &str, editors: &[&str]) -> FakeRunForge {
        let forge = FakeRunForge::new(kind);
        forge.add_issue(ISSUE, "T", body);
        let mut state = forge.state();
        let issue = state.issues.get_mut(ISSUE).expect("issue");
        issue.author = Some(named("ann"));
        issue.edits = editors.iter().map(|login| Some(named(login))).collect();
        let tiers = state.tiers.entry("a/one".to_owned()).or_default();
        tiers.insert("ann".to_owned(), AccessTier::Maintain);
        tiers.insert("max".to_owned(), AccessTier::Admin);
        tiers.insert("wes".to_owned(), AccessTier::Write);
        drop(state);
        forge
    }

    fn honoured(forge: &FakeRunForge, project: &str) -> Honoured {
        larch_adapters::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(lift_section_honoured(forge, ISSUE, project))
    }

    fn not(why: &str) -> Honoured {
        Honoured::NotHonoured(why.to_owned())
    }

    #[test]
    fn maintainers_only_is_honoured() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let forge = world(kind, &body(), &["max", "ann"]);
            assert_eq!(honoured(&forge, "a/one"), Honoured::Honoured, "{kind:?}");
        }
    }

    #[test]
    fn each_failing_part_names_its_reason() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let forge = world(kind, "Do it.", &[]);
            assert_eq!(
                honoured(&forge, "a/one"),
                not("a/one#1 has no approvals-lift section")
            );
            let before = format!(
                "{}\n{LIFT_MARKER}\n",
                filed_by("epic", "r", "2").expect("marker")
            );
            let forge = world(kind, &before, &[]);
            assert_eq!(
                honoured(&forge, "a/one"),
                not("a/one#1's approvals-lift section has no filing marker after it")
            );
            let forge = world(kind, &body(), &[]);
            forge
                .state()
                .tiers
                .entry("a/one".to_owned())
                .or_default()
                .insert("ann".to_owned(), AccessTier::Write);
            assert_eq!(
                honoured(&forge, "a/one"),
                not("a/one#1's author, ann, is below Maintain in a/one")
            );
            let forge = world(kind, &body(), &["max", "wes", "ann"]);
            assert_eq!(
                honoured(&forge, "a/one"),
                not("a/one#1's description was changed by wes, below Maintain in a/one")
            );
            let forge = world(kind, &body(), &["max", "gone"]);
            assert_eq!(
                honoured(&forge, "a/one"),
                not("a/one#1's description was changed by gone, below Maintain in a/one"),
                "an editor who has left the project"
            );
            let forge = world(kind, &body(), &["max"]);
            forge
                .state()
                .issues
                .get_mut(ISSUE)
                .expect("issue")
                .edits_unreadable = true;
            assert_eq!(
                honoured(&forge, "a/one"),
                not("can't read a/one#1's edit history")
            );
            let forge = world(kind, &body(), &[]);
            forge.state().failing.insert("access_level".to_owned());
            assert_eq!(
                honoured(&forge, "a/one"),
                not("can't read ann's access in a/one")
            );
        }
    }

    #[test]
    fn the_prs_project_decides_not_the_issues() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let forge = world(kind, &body(), &[]);
            assert_eq!(
                honoured(&forge, "b/two"),
                not("a/one#1's author, ann, is below Maintain in b/two")
            );
        }
    }
}
