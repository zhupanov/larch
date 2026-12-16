//! Protocol 2's reviewers' and fixer's briefs (#9192): `brief --role
//! review|discuss|check --reviewer <cli>` and `brief --role fixer` filled from
//! `references/v2/`, every placeholder resolved, the note line left out with
//! no note, the paths rule under a `reformat:` note, and protocol 1's briefs
//! unchanged. Golden files of each filled brief on both fake forges live in
//! `tests/fixtures/implement-epic/v2-briefs/`; `LARCH_WRITE_V2_BRIEFS=1`
//! writes them again.
#[cfg(test)]
mod panel_brief_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{BriefArgs, steps};
    use larch_core::implement_epic::{
        brief::{self, REFORMAT_FIX, REFORMAT_PANEL},
        forge::{ChangeState, ForgeKind},
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const ROOT: &str = "/plugins/larch/59.0.0";
    const LOWER: &str = "1111111111111111111111111111111111111111";
    const UPPER: &str = "2222222222222222222222222222222222222222";
    const FINDINGS: &str =
        "heads: x\n## 1. blocking: a\nsrc/a.rs:3\nwrong\nFix 1a: do b\nsettled: accepted\n";

    fn references(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references")
            .join(name)
    }

    /// A world of `protocol` with step `s1` in review on a merged PR and an
    /// open one stacked on it, its note `note`.
    fn world(kind: ForgeKind, protocol: u8, note: &str) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let issue = format!("{}#5", n.app);
        world.forge.add_project(n.app);
        world.forge.add_issue(&issue, "Do it", "Make X.");
        let (lower, upper) = (
            format!("{}{}10", n.app, n.change),
            format!("{}{}11", n.app, n.change),
        );
        world.forge.add_change(&lower, "s1-lower", LOWER);
        world.forge.add_change(&upper, "s1-upper", UPPER);
        {
            let mut state = world.forge.state();
            state.changes.get_mut(&lower).expect("lower").state = ChangeState::Merged;
            state.changes.get_mut(&upper).expect("upper").base = "s1-lower".to_owned();
        }
        let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
        step.state = StepState::Review;
        step.mr = vec![lower, upper];
        step.head = vec![LOWER.to_owned(), UPPER.to_owned()];
        step.note = note.to_owned();
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        world
    }

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s1").expect("step dir")
    }

    fn put(world: &World, name: &str, text: &str) {
        fs::write(dir(world).join(name), text).expect(name);
    }

    /// A world whose step has every file the four briefs need: a review's
    /// reservation, a thread, a check's reservation, and a fixer's findings,
    /// decisions and context reading.
    fn ready(kind: ForgeKind, note: &str) -> World {
        let world = world(kind, 2, note);
        put(&world, "round-1", "");
        put(&world, "discuss-1-1.md", "## 1. a\nfix 1a (codex-1): b\n");
        put(&world, "findings-1.md", FINDINGS);
        put(&world, "decisions-1.md", "");
        put(&world, "round-2", "");
        put(
            &world,
            "log.md",
            "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
        );
        world
    }

    struct Call<'a> {
        role: &'a str,
        template: &'a str,
        number: Option<u32>,
        reviewer: Option<&'a str>,
        context: Option<&'a str>,
        values: Vec<String>,
    }

    impl<'a> Call<'a> {
        fn new(role: &'a str, template: &'a str, reviewer: Option<&'a str>) -> Self {
            Self {
                role,
                template,
                number: Some(1),
                reviewer,
                context: None,
                values: Vec::new(),
            }
        }
    }

    /// `brief` as called, its output lines, and the filled brief with the
    /// scratch directory written `<scratch>`.
    fn brief(world: &World, call: &Call<'_>) -> Result<(Vec<String>, String), String> {
        let context = call.context.map(|text| {
            let path = world.scratch().join("context.md");
            fs::write(&path, text).expect("context");
            path
        });
        let outcome = steps::brief_at(
            &BriefArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
                work: None,
                role: call.role.to_owned(),
                template: references(call.template),
                why: None,
                number: call.number,
                context_file: context,
                findings_file: None,
                values: call.values.clone(),
                size: None,
                reviewer: call.reviewer.map(str::to_owned),
            },
            Some(ROOT),
        )?;
        let lines = lines(Ok(outcome));
        let path = lines[0].strip_prefix("brief ").expect("path");
        let text = fs::read_to_string(path).expect("brief");
        let scratch = world.scratch().display().to_string();
        Ok((lines, text.replace(&scratch, "<scratch>")))
    }

    fn kind_name(kind: ForgeKind) -> &'static str {
        match kind {
            ForgeKind::GitHub => "github",
            ForgeKind::GitLab => "gitlab",
        }
    }

    // Acceptance 1 and 4: each brief filled whole, against its golden file.
    fn golden(kind: ForgeKind) {
        // GitHub's step carries a note and the owner's context; GitLab's a
        // `reformat:` note, so both forms are frozen.
        let (note, context) = match kind {
            ForgeKind::GitHub => ("commits kept", Some("main moved.\nThe job lint is slow.\n")),
            ForgeKind::GitLab => ("reformat: check differs / src/a.rs", None),
        };
        let world = ready(kind, note);
        let golden_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/implement-epic/v2-briefs")
            .join(kind_name(kind));
        let step_dir = dir(&world);
        for (role, template, reviewer, file, description) in [
            (
                "review",
                "v2/review.md",
                Some("codex"),
                "brief-review-codex-1.md",
                "s1 review codex",
            ),
            (
                "discuss",
                "v2/discuss.md",
                Some("cursor"),
                "brief-discuss-cursor-1-1.md",
                "s1 discuss cursor",
            ),
            (
                "check",
                "v2/check.md",
                Some("opus"),
                "brief-check-opus-2.md",
                "s1 check opus",
            ),
            ("fixer", "v2/fix.md", None, "brief-fix-1.md", "s1 fix"),
        ] {
            let mut call = Call::new(role, template, reviewer);
            call.context = context;
            let (lines, text) = brief(&world, &call).expect(role);
            let path = step_dir.join(file).display().to_string();
            let mut want_lines = vec![
                format!("brief {path}"),
                format!("description {description}"),
            ];
            // Only the fixer is an Agent call; a reviewer CLI's brief goes to
            // `review-cli --brief`, with no model or prompt line.
            if reviewer.is_none() {
                want_lines.push("model opus".to_owned());
                want_lines.push(format!("prompt {}", brief::prompt_line(&path)));
            }
            assert_eq!(lines, want_lines, "{role}");
            assert!(!text.contains("{{"), "{role}: {text}");
            assert!(!text.contains("${CLAUDE_PLUGIN_ROOT}"), "{role}: {text}");
            assert_eq!(brief::lint_filled(&text), Vec::<String>::new(), "{role}");
            let golden = golden_dir.join(format!("{}.md", role.trim_end_matches("er")));
            if std::env::var_os("LARCH_WRITE_V2_BRIEFS").is_some() {
                fs::create_dir_all(&golden_dir).expect("golden dir");
                fs::write(&golden, &text).expect("golden");
            }
            let want = fs::read_to_string(&golden).expect("golden file");
            assert_eq!(text, want, "{}", golden.display());
        }
    }

    #[test]
    fn each_brief_fills_whole_as_its_golden_file_on_github() {
        golden(ForgeKind::GitHub);
    }

    #[test]
    fn each_brief_fills_whole_as_its_golden_file_on_gitlab() {
        golden(ForgeKind::GitLab);
    }

    // Acceptance 1, 2 and 5: the note line, the PR lines and the paths rule.
    #[test]
    fn the_note_pr_and_reformat_lines_follow_the_step() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = ready(kind, "");
            for (role, template, reviewer) in [
                ("review", "v2/review.md", Some("codex")),
                ("discuss", "v2/discuss.md", Some("codex")),
                ("check", "v2/check.md", Some("codex")),
                ("fixer", "v2/fix.md", None),
            ] {
                let (_, text) = brief(&world, &Call::new(role, template, reviewer)).expect(role);
                assert!(!text.contains("The step's note"), "{kind:?} {role}: {text}");
                assert!(!text.contains("**Reformat**"), "{kind:?} {role}: {text}");
                assert!(
                    text.contains(&format!(
                        "- {}{}10: branch `s1-lower` into `main` at -, merged\n- {}{}11: branch `s1-upper` into `s1-lower` at {UPPER}\n",
                        n.app, n.change, n.app, n.change
                    )),
                    "{kind:?} {role}: {text}"
                );
                assert!(
                    text.contains(&format!("(<https://forge.test/{}#5>)", n.app)),
                    "{kind:?} {role}: {text}"
                );
            }
            // `--set prs` names the PRs while the state lists none.
            let mut call = Call::new("review", "v2/review.md", Some("codex"));
            call.values = vec![format!("prs={}{}11", n.app, n.change)];
            let (_, text) = brief(&world, &call).expect("set prs");
            assert!(
                !text.contains(&format!("{}{}10", n.app, n.change)),
                "{kind:?}: {text}"
            );

            let world = ready(kind, "reformat: no green CI");
            for (role, template, reviewer, rule) in [
                (
                    "review",
                    "v2/review.md",
                    Some("codex"),
                    Some(REFORMAT_PANEL),
                ),
                ("check", "v2/check.md", Some("codex"), Some(REFORMAT_PANEL)),
                ("fixer", "v2/fix.md", None, Some(REFORMAT_FIX)),
                ("discuss", "v2/discuss.md", Some("codex"), None),
            ] {
                let (_, text) = brief(&world, &Call::new(role, template, reviewer)).expect(role);
                assert!(
                    text.contains("**The step's note**: reformat: no green CI"),
                    "{kind:?} {role}: {text}"
                );
                match rule {
                    Some(rule) => assert!(text.contains(rule), "{kind:?} {role}: {text}"),
                    None => assert!(!text.contains("**Reformat**"), "{kind:?} {role}"),
                }
            }
        }
    }

    #[test]
    fn a_reviewer_clis_brief_needs_its_reviewer_round_and_files() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world(kind, 2, "");
            let refused = |call: &Call<'_>| brief(&world, call).expect_err("refused");
            assert_eq!(
                refused(&Call::new("review", "v2/review.md", None)),
                "a protocol-2 review brief needs --reviewer <cli>"
            );
            assert_eq!(
                refused(&Call::new("review", "v2/review.md", Some("gpt"))),
                "--reviewer `gpt` is none of codex, cursor, opus and fable"
            );
            let mut call = Call::new("check", "v2/check.md", Some("codex"));
            call.number = None;
            assert_eq!(
                refused(&call),
                "a protocol-2 check brief needs --number <round>"
            );
            let refused_text = refused(&Call::new("discuss", "v2/discuss.md", Some("codex")));
            assert!(
                refused_text.starts_with("write the thread "),
                "{refused_text}"
            );
            assert_eq!(
                refused(&Call::new("check", "v2/check.md", Some("codex"))),
                "reserve the check's round with round-review before its brief: no round past 1 is reserved"
            );
            assert_eq!(
                refused(&Call::new("fixer", "v2/fix.md", Some("codex"))),
                "brief --reviewer is protocol 2's, for --role review, discuss or check"
            );
            assert!(
                fs::read_dir(dir(&world))
                    .expect("dir")
                    .filter_map(Result::ok)
                    .all(|entry| !entry.file_name().to_string_lossy().starts_with("brief-")),
                "a refused brief writes nothing"
            );
            // The second discussion round once its thread is written.
            put(&world, "discuss-1-1.md", "## 1. a\n");
            put(&world, "discuss-1-2.md", "## 1. a\n");
            let (lines, text) = brief(
                &world,
                &Call::new("discuss", "v2/discuss.md", Some("codex")),
            )
            .expect("vote");
            assert!(
                lines[0].ends_with("brief-discuss-codex-1-2.md"),
                "{lines:?}"
            );
            assert!(text.contains("discussion round 1-2 of step s1"), "{text}");
        }
    }

    // Acceptance 6: protocol 1 fills today's briefs as before, and refuses
    // protocol 2's flags.
    #[test]
    fn protocol_one_briefs_are_todays() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = world(kind, 1, "commits kept");
            let prs = format!("{}{}10,{}{}11", n.app, n.change, n.app, n.change);
            for (role, template_name) in [("reviewer", "reviewer.md"), ("checker", "checker.md")] {
                let template = fs::read_to_string(references(template_name)).expect("template");
                let mut call = Call::new(role, template_name, None);
                if role == "checker" {
                    call.values = vec![
                        "findings_file=findings-1.md".to_owned(),
                        "before=abc".to_owned(),
                    ];
                }
                let (lines, text) = brief(&world, &call).expect(role);
                let role_word = brief::Role::parse(role).expect("role").word();
                let clone = text
                    .split("fresh clone at ")
                    .nth(1)
                    .and_then(|rest| rest.split(',').next())
                    .expect("clone")
                    .to_owned();
                let want = template
                    .replace("{{description}}", &format!("s1 {role_word}"))
                    .replace("{{step}}", "s1")
                    .replace("{{issue}}", &format!("{}#5", n.app))
                    .replace("{{prs}}", &prs)
                    .replace("{{heads}}", &format!("{LOWER},{UPPER}"))
                    .replace("{{round}}", "1")
                    .replace("{{next}}", "1")
                    .replace("{{findings_file}}", "findings-1.md")
                    .replace("{{before}}", "abc")
                    .replace("{{clone}}", &clone)
                    .replace(
                        "{{step_dir}}",
                        &dir(&world)
                            .display()
                            .to_string()
                            .replace(&world.scratch().display().to_string(), "<scratch>"),
                    );
                assert_eq!(text, want, "{kind:?} {role}");
                assert_eq!(
                    lines[0],
                    format!(
                        "brief {}",
                        dir(&world).join(format!("brief-{role_word}.md")).display()
                    )
                );
            }
            let refused = brief(&world, &Call::new("review", "reviewer.md", Some("codex")))
                .expect_err("p1 reviewer");
            assert_eq!(
                refused,
                "brief --reviewer is protocol 2's, for --role review, discuss or check"
            );
            let refused = brief(&world, &Call::new("discuss", "v2/discuss.md", None))
                .expect_err("p1 discuss");
            assert_eq!(refused, "brief --role discuss is protocol 2's");
        }
    }
}
