#[cfg(test)]
mod proposal_tests {
    use super::super::{
        BULLETS, CHANGE_PATHS, HEADINGS, Known, UNKNOWN_ANOMALIES, check, names_path,
    };
    use std::collections::BTreeSet;

    const ONE: &str = "20260102T030405Z-9f3a";
    const TWO: &str = "20260103T030405Z-0b1c";
    /// A session of a protocol-1 epic.
    const OLD: &str = "20251202T030405Z";

    const FIGURES: &str = "\
table\trow\tcolumn\tvalue\tsessions\tevidence
Session against session\tTotal, dollars\t20260102T030405Z-9f3a\t35.50\t20260102T030405Z-9f3a\tcosts:20260102T030405Z-9f3a
Session against session\tTotal, dollars\t20260103T030405Z-0b1c\t20.00\t20260103T030405Z-0b1c\tcosts:20260103T030405Z-0b1c
Sessions\tall\tTotal\t55.50\t20260102T030405Z-9f3a,20260103T030405Z-0b1c\t-
Sessions\t20251202T030405Z\tTotal\t9.00\t20251202T030405Z\tcosts:20251202T030405Z
Steps\ts1 (2)\tNote; a (b\tnone ` here\t20260102T030405Z-9f3a\t-
Steps\tsummary\tReviewed\t-\t-\t-
Steps\ttwice\tRounds\t1\t-\t-
Steps\ttwice\tRounds\t1\t-\t-
";
    /// The headings of `figures.md`, that of a table with no row included.
    const PAGE: &str = "# Figures\n\n## Sessions\n\n## Anomalies\n\n| Session | Evidence |\n";
    const ANOMALY_ROWS: &str = "\
Anomalies\t20260102T030405Z-9f3a / A1\tIssue\tacme/w#1\t20260102T030405Z-9f3a\t-
Anomalies\t20260102T030405Z-9f3a / A1\tState\tclosed\t20260102T030405Z-9f3a\t-
Anomalies\t20260102T030405Z-9f3a / -1\tState\topen\t20260102T030405Z-9f3a\t-
";
    const EVIDENCE: &str = "\
id\tsession\tcomments
state\t-\t1
plan\t-\t1
costs:20260102T030405Z-9f3a\t20260102T030405Z-9f3a\t2
costs:20260103T030405Z-0b1c\t20260103T030405Z-0b1c\t3
timeline:20251202T030405Z\t20251202T030405Z\t4
anomalies:20260102T030405Z-9f3a\t20260102T030405Z-9f3a\t5
anomalies:20260102T030405Z-9f3a#A1\t20260102T030405Z-9f3a\t5
";

    const TOTAL_ONE: &str =
        "`35.50` (Session against session; Total, dollars; 20260102T030405Z-9f3a)";
    const TOTAL_TWO: &str =
        "`20.00` (Session against session; Total, dollars; 20260103T030405Z-0b1c)";

    fn known_with(evidence: &str, figures: &str) -> Known {
        let rounds = BTreeSet::from(["round:s1:findings-1.md".to_owned()]);
        Known::read("acme/widgets#7", evidence, figures, PAGE, rounds).expect("tables")
    }

    fn known() -> Known {
        known_with(EVIDENCE, &format!("{FIGURES}{ANOMALY_ROWS}"))
    }

    fn change(number: usize, sources: &str, scope: &str) -> String {
        format!(
            "### {number}. Ask fewer reviewers\n\n\
             - **The skill's text**: `skills/implement-epic/SKILL.md`: \"ask\n  them all\"\n\
             - **The figures it rests on**: {sources}\n\
             - **What it would have saved**: {TOTAL_ONE} × 2 = 71.00\n\
             - **What it would cost in quality**: one check\n\
             - **How to tell, in the next run**: *Total, dollars*\n\
             - **Scope**: {scope}\n"
        )
    }

    const ANSWERS: &str = "\
- `20260102T030405Z-9f3a` `A1`: fixed already: by #9
- `20260102T030405Z-9f3a` `-1`: proposed here (2.): the second change
";

    fn proposal(changes: &str, anomalies: &str) -> String {
        format!(
            "# What the runs of `acme/widgets#7` say to change in the skills\n\n\
             ## What the runs show\n\n`55.50` (Sessions; all; Total) in all.\n\n\
             ## Proposed changes\n\n{changes}\n\
             ## The anomalies\n\n{anomalies}\n\
             ## What the audit couldn't see\n\nNone.\n\n\
             ## What the figures can't tell\n\nNone.\n\n\
             ## What not to change\n\nThe `land` lock (one a branch).\n\n\
             ## For the next run\n\nNone.\n"
        )
    }

    /// A proposal that keeps every rule.
    fn whole() -> String {
        let first = change(1, &format!("{TOTAL_ONE}, `state`"), "single session");
        let second = change(2, &format!("{TOTAL_ONE}, {TOTAL_TWO}"), "trend");
        proposal(&format!("{first}\n{second}"), ANSWERS)
    }

    fn faults(text: &str) -> Vec<String> {
        check(text, &known()).expect_err("faults")
    }

    /// The faults of [`whole`] with `from` replaced by `to` once.
    fn broken(from: &str, to: &str) -> Vec<String> {
        let text = whole();
        assert!(text.contains(from), "{from}");
        faults(&text.replacen(from, to, 1))
    }

    /// The one fault of a proposal whose only change cites `sources`.
    fn cited(sources: &str, scope: &str) -> Result<usize, Vec<String>> {
        let answers = ANSWERS.replace("(2.)", "(1.)");
        check(&proposal(&change(1, sources, scope), &answers), &known())
    }

    #[test]
    fn a_proposal_that_keeps_the_rules_passes() {
        assert_eq!(check(&whole(), &known()), Ok(2));
        assert_eq!(check(&whole().replace('\n', "\r\n"), &known()), Ok(2));
    }

    #[test]
    fn a_change_rests_on_the_sessions_of_its_cells() {
        assert_eq!(cited(TOTAL_ONE, "single session"), Ok(1));
        assert_eq!(
            cited(TOTAL_ONE, "trend"),
            Err(vec![
                "change 1: rests on 1 session, so its scope is `single session`, not `trend`"
                    .to_owned()
            ])
        );
        assert_eq!(
            cited(&format!("{TOTAL_ONE},\n  {TOTAL_TWO}."), "trend"),
            Ok(1)
        );
        assert_eq!(cited("`55.50` (Sessions; all; Total)", "trend"), Ok(1));
        assert_eq!(
            cited("`55.50` (Sessions; all; Total)", "a trend"),
            Err(vec![
                "change 1: rests on 2 sessions, so its scope is `trend`, not `a trend`".to_owned()
            ])
        );
        // A protocol-1 session's key, by its evidence and by its cell.
        let old = format!("`timeline:{OLD}`, `9.00` (Sessions; {OLD}; Total)");
        assert_eq!(cited(&old, "single session"), Ok(1));
        let both = format!("`costs:{ONE}`, `costs:{TWO}`, `round:s1:findings-1.md`");
        assert_eq!(cited(&both, "trend"), Ok(1));
    }

    #[test]
    fn a_cells_own_marks_do_not_end_its_quote() {
        assert_eq!(
            cited(
                "`` none ` here `` (Steps; s1 (2); Note; a (b), `plan`",
                "single session"
            ),
            Ok(1)
        );
    }

    #[test]
    fn each_source_at_fault_is_named() {
        let one = |sources: &str| {
            cited(&format!("`costs:{ONE}`, {sources}"), "single session").expect_err("a fault")
        };
        for (sources, fault) in [
            ("`costs:x`", "`costs:x` is not in the evidence"),
            (
                "`round:s1:triage-1.md`",
                "`round:s1:triage-1.md` is not in the evidence",
            ),
            (
                "`1` (Nope; all; Total)",
                "`1` (Nope; all; Total) names no cell of figures.tsv: no table `Nope`",
            ),
            (
                "`1` (Sessions; none; Total)",
                "`1` (Sessions; none; Total) names no cell of figures.tsv: no row `none` in `Sessions`",
            ),
            (
                "`1` (Sessions; all; Sum)",
                "`1` (Sessions; all; Sum) names no cell of figures.tsv: no column `Sum` in the row `all` of `Sessions`",
            ),
            (
                "`1` (Steps; twice; Rounds)",
                "`1` (Steps; twice; Rounds) names 2 cells of figures.tsv",
            ),
            (
                "`35.50` (Sessions)",
                "`35.50` (Sessions) names no row and column: quote it as `<value>` (<table>; <row>; <column>)",
            ),
            (
                "state",
                "`state` is no source: want an evidence id in backticks, or `<value>` (<table>; <row>; <column>)",
            ),
        ] {
            assert_eq!(one(sources), [format!("change 1: {fault}")], "{sources}");
        }
        // A source with no comma before it is checked all the same.
        assert_eq!(
            cited(&format!("`costs:{ONE}` `costs:x`"), "single session"),
            Err(vec![
                format!("change 1: no comma stands between `costs:{ONE}` and the source after it"),
                "change 1: `costs:x` is not in the evidence".to_owned(),
            ])
        );
        // A cell whose value is misquoted still says which session it rests on.
        assert_eq!(
            cited(&TOTAL_ONE.replace("35.50", "36"), "single session"),
            Err(vec![format!(
                "change 1: `36` (Session against session; Total, dollars; {ONE}) is `35.50` in figures.tsv"
            )])
        );
        assert_eq!(
            cited("`state`, `-` (Steps; summary; Reviewed)", "trend"),
            Err(vec!["change 1: cites no session".to_owned()])
        );
    }

    #[test]
    fn every_quoted_figure_is_looked_up() {
        for text in [
            "x `1` (Sessions; all; Total)",
            "- a\n  - b `1` (Sessions; all;\n    Total)",
            "| a | `1` (Sessions; all; Total) |",
            "#### `1` (Sessions; all; Total)",
        ] {
            assert_eq!(
                broken("The `land` lock", &format!("{text}\n\nThe `land` lock")),
                ["`1` (Sessions; all; Total) is `55.50` in figures.tsv"],
                "{text}"
            );
        }
        assert_eq!(
            broken("one check", "`1` (Sessions; all; Total)"),
            ["change 1: `1` (Sessions; all; Total) is `55.50` in figures.tsv"]
        );
        assert_eq!(
            broken("Ask fewer reviewers", "Ask `1` (Sessions; all; Total)"),
            ["`1` (Sessions; all; Total) is `55.50` in figures.tsv"]
        );
        assert_eq!(
            broken("The `land` lock", "It cost `55.50` (Sessions)."),
            [
                "`55.50` (Sessions) names no row and column: quote it as `<value>` (<table>; <row>; <column>)"
            ]
        );
        for text in ["$55.50 (Sessions; all; Total)", "$55.50 (Sessions)"] {
            let fault = format!("{text} is no quoted figure: put the value in backticks");
            assert_eq!(broken("The `land` lock", text), [fault]);
        }
    }

    #[test]
    fn text_in_a_fence_or_a_comment_is_not_checked() {
        for hidden in [
            "```\n`1` (Sessions; all; Total)\n## What the runs show\n```",
            "<!-- `1` (Sessions; all; Total)\n## What the runs show\n-->",
            "~~~text\n<!--\n~~~",
            "> ~~~text\n> `1` (Sessions; all; Total)\n> ~~~",
            "``<!-- `1` (Sessions; all; Total)``",
        ] {
            let text = whole().replace("The `land` lock", &format!("{hidden}\n\nThe `land` lock"));
            assert_eq!(check(&text, &known()), Ok(2), "{hidden}");
        }
    }

    #[test]
    fn the_headings_are_the_templates_in_order() {
        assert_eq!(
            broken("## What not to change\n", ""),
            ["no `## What not to change` heading"]
        );
        assert_eq!(
            broken("## For the next run", "## Next"),
            [
                "no `## For the next run` heading",
                "`## Next` is no heading of the template"
            ]
        );
        assert_eq!(
            broken("## For the next run", "## The anomalies"),
            [
                "no `## For the next run` heading",
                "`## The anomalies` stands twice"
            ]
        );
        let text = whole()
            .replace("## What the audit couldn't see", "## X")
            .replace(
                "## What the figures can't tell",
                "## What the audit couldn't see",
            )
            .replace("## X", "## What the figures can't tell");
        assert_eq!(
            faults(&text),
            [
                "`## What the audit couldn't see` is out of order: it goes before `## What the figures can't tell`"
            ]
        );
        assert_eq!(
            broken(
                "## For the next run\n\nNone.",
                "## For the next run\n\n<!-- None. -->"
            ),
            ["`## For the next run` is empty: write `None.` when there is nothing to say"]
        );
        let title = "# What the runs of `acme/widgets#7` say to change in the skills";
        assert_eq!(
            broken(title, ""),
            [format!("no title: the file starts with `{title}`")]
        );
        assert_eq!(
            broken("widgets#7", "widgets#8"),
            [format!(
                "`{}` is not the title: the file starts with `{title}`",
                title.replace("#7", "#8")
            )]
        );
    }

    #[test]
    fn a_change_has_its_number_and_each_bullet_once() {
        assert_eq!(
            broken("### 1. Ask", "### 3. Ask"),
            ["`### 3. Ask fewer reviewers` is out of turn: want `### 1. <the change, in a line>`"]
        );
        assert_eq!(
            broken("### 1. Ask", "### Ask"),
            ["`### Ask fewer reviewers` is out of turn: want `### 1. <the change, in a line>`"]
        );
        assert_eq!(
            broken("- **What it would cost in quality**: one check\n", ""),
            ["change 1: has no `- **What it would cost in quality**:` bullet"]
        );
        assert_eq!(
            broken("one check", ""),
            ["change 1: `What it would cost in quality` is empty"]
        );
        assert_eq!(
            broken(
                "one check",
                "one check\n- **What it would cost in quality**: two"
            ),
            ["change 1: has `- **What it would cost in quality**:` twice"]
        );
        assert_eq!(
            broken(&format!("{TOTAL_ONE} × 2 = 71.00"), "$71.00"),
            ["change 1: `What it would have saved` quotes no figure"]
        );
        let path = broken("skills/implement-epic/SKILL.md", "skills/design/SKILL.md");
        assert_eq!(path.len(), 1, "{path:?}");
        assert!(
            path[0].starts_with(
                "change 1: `The skill's text` names no path under skills/implement-epic/, "
            ) && path[0].ends_with("docs/audit-epic-run.md"),
            "{path:?}"
        );
        for allowed in [
            "crates/larch-cli/src/implement_epic_commands/bindings.rs",
            "skills/audit-epic-run/references/proposal-template.md",
            "crates/larch-cli/src/audit_epic_run_commands.rs",
            "docs/audit-epic-run.md",
        ] {
            let text = whole().replace("skills/implement-epic/SKILL.md", allowed);
            assert_eq!(check(&text, &known()), Ok(2), "{allowed}");
        }
        for refused in [
            "skills/implement-epic/../design/SKILL.md",
            "docs/audit-epic-run.md.rs",
        ] {
            let given = broken("skills/implement-epic/SKILL.md", refused);
            assert_eq!(given.len(), 1, "{given:?}");
            assert!(given[0].contains("names no path under"), "{given:?}");
        }
    }

    #[test]
    fn a_change_names_a_path_of_a_skill_whole() {
        let named = |path: &str| names_path(path, &CHANGE_PATHS);
        for path in [
            "docs/implement-epic.md:12",
            "`docs/implement-epic.md:12-20`.",
            "the contract (docs/implement-epic.md).",
            "\"docs/implement-epic.md#limits\", and its test",
            "crates/larch-cli/src/implement_epic_commands.rs",
            "crates/larch-cli/src/implement_epic_commands.rs::read",
            "docs/implement-epic.md:L12",
            "docs/implement-epic.md's table",
            "docs/implement-epic.md’s table",
            "`skills/implement-epic/`",
            "skills/audit-epic-run/SKILL.md",
        ] {
            assert!(named(path), "{path}");
        }
        for path in [
            "crates/larch-cli/src/implement_epic_commands_old.rs",
            "docs/implement-epic.md.bak",
            "`docs/implement-epic.md.bak:12`",
        ] {
            assert!(!named(path), "{path}");
        }
    }

    #[test]
    fn a_wrong_sum_is_no_fault() {
        let text = whole().replace("× 2 = 71.00", "× 2 = 7.00");
        assert_eq!(check(&text, &known()), Ok(2));
    }

    #[test]
    fn no_change_is_said_in_words() {
        let none = proposal("None.\n", &ANSWERS.replace("proposed here (2.)", "left"));
        assert_eq!(check(&none, &known()), Ok(0));
        assert_eq!(
            faults(&none.replace("changes\n\nNone.", "changes\n\nNothing.")),
            ["`## Proposed changes` has no `### 1.` change and no `None.`"]
        );
        assert_eq!(
            broken("## Proposed changes\n", "## Proposed changes\n\nNone.\n"),
            ["`## Proposed changes` says `None.` and has changes"]
        );
    }

    #[test]
    fn every_anomaly_is_answered_once() {
        let first = format!("- `{ONE}` `A1`: fixed already: by #9\n");
        assert_eq!(broken(&first, ""), [format!("`{ONE} / A1` has no answer")]);
        assert_eq!(
            broken(&first, &first.repeat(2)),
            [format!("`{ONE} / A1` is answered 2 times")]
        );
        for mark in ["*", "+", "1."] {
            let again = first.replacen('-', mark, 1);
            assert_eq!(
                broken(&first, &format!("{first}{again}")),
                [format!("`{ONE} / A1` is answered 2 times")],
                "{mark}"
            );
        }
        assert_eq!(
            broken(&first, &format!("{first}- `{ONE}` `A9`: left: why\n")),
            [format!(
                "`{ONE} / A9` is answered and is no row of Anomalies"
            )]
        );
        assert_eq!(
            broken("(2.)", "(3.)"),
            [format!(
                "`{ONE} / -1` is `proposed here (3.)`, which is no change of the proposal"
            )]
        );
        assert_eq!(
            broken("proposed here (2.)", "fixed already"),
            [format!(
                "`{ONE} / -1` is `fixed already`, but its issue's state is `open`"
            )]
        );
        for answer in ["later: why", "left:", "proposed here (2): why"] {
            let given = broken("proposed here (2.): the second change", answer);
            assert_eq!(given.len(), 1, "{given:?}");
            assert!(given[0].contains("is no answer: want"), "{given:?}");
        }
        let given = broken(ANSWERS, "None.\n");
        assert!(
            given.contains(&"`## The anomalies` says `None.`, but Anomalies has 2 rows".to_owned()),
            "{given:?}"
        );
    }

    #[test]
    fn an_empty_anomalies_table_needs_no_answer() {
        let text = |anomalies: &str| proposal(&change(1, TOTAL_ONE, "single session"), anomalies);
        let logged = known_with(EVIDENCE, FIGURES);
        assert_eq!(check(&text("None.\n"), &logged), Ok(1));
        // The table is known by its heading, though it has no cell.
        for (figure, fault) in [
            (
                "`35.50` (Anomalies)",
                "names no row and column: quote it as `<value>` (<table>; <row>; <column>)",
            ),
            (
                "`1` (Anomalies; a; State)",
                "names no cell of figures.tsv: no row `a` in `Anomalies`",
            ),
        ] {
            let quoted = text("None.\n").replace("The `land` lock", figure);
            assert_eq!(
                check(&quoted, &logged),
                Err(vec![format!("{figure} {fault}")])
            );
        }
        // With no comment at all the anomalies are unknown, not none.
        let evidence: String = EVIDENCE
            .lines()
            .filter(|line| !line.starts_with("anomalies:"))
            .flat_map(|line| [line, "\n"])
            .collect();
        let unlogged = known_with(&evidence, FIGURES);
        for unsaid in ["None.\n", "None.\n\nThe cost is unknown.\n"] {
            assert_eq!(
                check(&text(unsaid), &unlogged),
                Err(vec![
                    "`## The anomalies` must say `The drivers' anomalies are unknown.`: no session recorded an anomalies comment"
                        .to_owned()
                ])
            );
        }
        let said = "None. The drivers' anomalies are unknown.\n";
        assert_eq!(check(&text(said), &unlogged), Ok(1));
    }

    #[test]
    fn every_fault_is_listed_in_one_pass() {
        let text = whole()
            .replacen("35.50", "1", 1)
            .replacen("one check", "", 1)
            .replace("(2.)", "(4.)");
        assert_eq!(faults(&text).len(), 3, "{:?}", faults(&text));
    }

    #[test]
    fn a_table_of_another_form_is_refused() {
        let read = |evidence, figures| Known::read("e", evidence, figures, "", BTreeSet::new());
        assert!(read("id\n", FIGURES).is_err());
        assert!(read(EVIDENCE, "table\n").is_err());
        assert!(read(EVIDENCE, &format!("{FIGURES}Sessions\tall\n")).is_err());
    }

    #[test]
    fn the_template_has_the_headings_and_bullets_checked() {
        let template =
            include_str!("../../../../../skills/audit-epic-run/references/proposal-template.md");
        assert!(template.contains(UNKNOWN_ANOMALIES));
        let blocks = crate::implement_epic::reformat::fenced_blocks(template, "text");
        let [text] = &blocks[..] else {
            panic!("one template: {blocks:?}");
        };
        let headings: Vec<&str> = text
            .lines()
            .filter_map(|line| line.strip_prefix("## "))
            .collect();
        assert_eq!(headings, HEADINGS);
        let bullets: Vec<&str> = text
            .lines()
            .filter_map(|line| line.strip_prefix("- **")?.split_once("**: "))
            .map(|(name, _)| name)
            .collect();
        assert_eq!(bullets, BULLETS);
    }
}
