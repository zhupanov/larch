//! `audit-epic-run check` over run directories read from the in-memory forge
//! (#9235). The two tables other leaves write, *Anomalies* and *Session
//! against session*, are set by hand.

#[cfg(test)]
mod audit_epic_run_check_tests {
    use super::super::{
        CheckArgs, check,
        figures_tests::audit_epic_run_figures_tests::{
            Fixture, PROTOCOL_1, TWO_SESSIONS, args, on_each_forge, printed,
        },
        read_tests::audit_epic_run_read_tests::World,
    };
    use std::{fs, path::Path};

    const FIRST: &str = "20260106T080000Z-00a1";
    const SECOND: &str = "20260107T080000Z-00b2";
    /// `PROTOCOL_1`'s first session.
    const OLD: &str = "20251220T080000Z";
    const BY_HAND: [&str; 2] = ["Anomalies\t", "Session against session\t"];

    fn proposal(epic: &str, sources: &str, scope: &str, key: &str) -> String {
        format!(
            "# What the runs of `{epic}` say to change in the skills\n
## What the runs show\n
The epic is {epic}.\n
## Proposed changes\n
### 1. Ask fewer reviewers\n
- **The skill's text**: `skills/implement-epic/SKILL.md`: \"ask them all\"
- **The figures it rests on**: {sources}
- **What it would have saved**: `10.00` (Session against session; Total, dollars; {key})
- **What it would cost in quality**: nothing a check caught
- **How to tell, in the next run**: *Total, dollars*
- **Scope**: {scope}\n
## The anomalies\n
- `{key}` `A1`: proposed here (1.): the first change\n
## What the audit couldn't see\n
None.\n
## What the figures can't tell\n
None.\n
## What not to change\n
None.\n
## For the next run\n
None.\n"
        )
    }

    /// The fixture's figures on each forge, with an open anomaly of `keys`'
    /// last session and a total of $10.00 for each.
    fn on_figures(fixture: Fixture, keys: &[&str], test: impl Fn(&World)) {
        on_each_forge(fixture, |world| {
            printed(&args(world));
            let mut cells: String = world
                .file("figures.tsv")
                .lines()
                .filter(|line| !BY_HAND.iter().any(|table| line.starts_with(table)))
                .flat_map(|line| [line, "\n"])
                .collect();
            for key in keys {
                cells.extend([
                    "Session against session\tTotal, dollars\t",
                    key,
                    "\t10.00\t",
                    key,
                    "\t-\n",
                ]);
            }
            let last = keys.last().expect("a session");
            cells.extend(["Anomalies\t", last, " / A1\tState\topen\t", last, "\t-\n"]);
            fs::write(world.path().join("figures.tsv"), cells).expect("the cell index");
            test(world);
        });
    }

    /// `check` of `text`: its exit code and lines.
    fn checked(world: &World, text: &str) -> (u8, Vec<String>) {
        let file = world.path().join("proposal.md");
        fs::write(&file, text).expect("a proposal");
        let outcome = check(&CheckArgs {
            run: world.path(),
            proposal: file,
        })
        .expect("a verdict");
        (outcome.code, outcome.lines)
    }

    fn passes(world: &World, text: &str) {
        let lines = ["changes 1", "check ok"].map(str::to_owned).to_vec();
        assert_eq!(checked(world, text), (0, lines));
    }

    #[test]
    fn a_trend_quotes_two_sessions_cells() {
        on_figures(TWO_SESSIONS, &[FIRST, SECOND], |world| {
            let one = format!("`10.00` (Session against session; Total, dollars; {SECOND})");
            let both = format!("{one}, `19.54` (Sessions; {FIRST}; Total)");
            let ids = format!("`costs:{FIRST}`, `costs:{SECOND}`");
            let text = |sources: &str, scope| proposal(world.epic(), sources, scope, SECOND);
            passes(world, &text(&one, "single session"));
            passes(world, &text(&both, "trend"));
            passes(world, &text(&ids, "trend"));
            let faults = [
                "check invalid",
                "fault change 1: rests on 1 session, so its scope is `single session`, not `trend`",
            ];
            assert_eq!(
                checked(world, &text(&one, "trend")),
                (2, faults.map(str::to_owned).to_vec())
            );
        });
    }

    #[test]
    fn a_protocol_1_epic_is_checked_the_same_way() {
        on_figures(PROTOCOL_1, &[OLD], |world| {
            let sources = format!("`costs:{OLD}`, `10.00` (Sessions; {OLD}; Total)");
            passes(
                world,
                &proposal(world.epic(), &sources, "single session", OLD),
            );
        });
    }

    #[test]
    fn a_round_file_that_was_copied_is_evidence() {
        on_figures(TWO_SESSIONS, &[SECOND], |world| {
            let sources = format!("`costs:{SECOND}`, `round:s1:findings-1.md`");
            let text = proposal(world.epic(), &sources, "single session", SECOND);
            let faults = [
                "check invalid",
                "fault change 1: `round:s1:findings-1.md` is not in the evidence",
            ];
            assert_eq!(
                checked(world, &text),
                (2, faults.map(str::to_owned).to_vec())
            );
            let dir = world.path().join("rounds/s1");
            fs::create_dir_all(&dir).expect("the step's directory");
            fs::write(dir.join("findings-1.md"), "x").expect("a round file");
            passes(world, &text);
            // What `rounds` could not have written is no round file.
            fs::write(dir.join("notes.txt"), "x").expect("another file");
            fs::create_dir(dir.join("findings-2.md")).expect("a directory");
            let odd = world.path().join("rounds/-s1");
            fs::create_dir(&odd).expect("no step's directory");
            fs::write(odd.join("findings-1.md"), "x").expect("a file of no step");
            for id in [
                "round:s1:notes.txt",
                "round:s1:findings-2.md",
                "round:-s1:findings-1.md",
            ] {
                let fault = format!("fault change 1: `{id}` is not in the evidence");
                assert_eq!(
                    checked(world, &text.replace("round:s1:findings-1.md", id)),
                    (2, vec!["check invalid".to_owned(), fault])
                );
            }
        });
    }

    #[test]
    fn a_table_with_no_row_is_known_by_its_heading() {
        on_figures(TWO_SESSIONS, &[SECOND], |world| {
            let page = world.path().join("figures.md");
            fs::write(&page, "## Empty\n").expect("the figures");
            let text = proposal(
                world.epic(),
                &format!("`costs:{SECOND}`"),
                "single session",
                SECOND,
            )
            .replace("nothing a check caught", "`35.50` (Empty)");
            let faults = [
                "check invalid",
                "fault change 1: `35.50` (Empty) names no row and column: quote it as `<value>` (<table>; <row>; <column>)",
            ];
            assert_eq!(
                checked(world, &text),
                (2, faults.map(str::to_owned).to_vec())
            );
            // An audit without the page is checked by the index alone.
            fs::remove_file(page).expect("removed");
            passes(world, &text);
        });
    }

    #[test]
    fn a_missing_file_is_a_refusal() {
        on_figures(TWO_SESSIONS, &[SECOND], |world| {
            let run = world.path();
            let refused = |run: &Path| {
                check(&CheckArgs {
                    run: run.to_owned(),
                    proposal: world.path().join("proposal.md"),
                })
                .expect_err("a refusal")
            };
            let why = refused(&run);
            assert!(why.contains("proposal.md: "), "{why}");
            assert!(refused(&run.join("none")).contains("has no run.tsv"));
            for (file, verb) in [("figures.tsv", "figures"), ("evidence.tsv", "read")] {
                fs::remove_file(run.join(file)).expect("removed");
                let why = refused(&run);
                let first = format!(": run larch audit-epic-run {verb} first");
                assert!(why.contains(file) && why.ends_with(&first), "{why}");
            }
        });
    }
}
