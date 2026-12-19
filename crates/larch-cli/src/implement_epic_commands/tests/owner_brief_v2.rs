//! Protocol 2's owner brief (#9207): `brief --role owner` fills
//! `references/v2/owner.md` for a run pinned to protocol 2, every placeholder
//! resolved, and version 58's `references/owner.md` for one pinned to 1, on
//! the version-58 fixture; and every brief under `references/v2/` names only
//! verbs that `larch implement-epic --help` lists. Golden files of each
//! filled owner brief on both fake forges live in
//! `tests/fixtures/implement-epic/v2-briefs/`; `LARCH_WRITE_V2_BRIEFS=1`
//! writes them again.
#[cfg(test)]
mod owner_brief_v2_tests {
    use super::super::{World, lines, names, v58_fixtures::v58_fixture_tests};
    use crate::implement_epic_commands::{
        BriefArgs, ImplementEpicCommand, Run, checkpoint::start_run, steps,
    };
    use clap::Subcommand as _;
    use larch_core::implement_epic::{
        brief::{self, Role},
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const ROOT: &str = "/plugins/larch/59.0.0";

    fn references() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/implement-epic/references")
    }

    fn kind_name(kind: ForgeKind) -> &'static str {
        match kind {
            ForgeKind::GitHub => "github",
            ForgeKind::GitLab => "gitlab",
        }
    }

    fn golden(kind: ForgeKind, name: &str, text: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/implement-epic/v2-briefs")
            .join(kind_name(kind))
            .join(name);
        if std::env::var_os("LARCH_WRITE_V2_BRIEFS").is_some() {
            fs::write(&path, text).expect("golden");
        }
        let want = fs::read_to_string(&path).expect("golden file");
        assert_eq!(text, want, "{}", path.display());
    }

    fn owner_args(run: &Run, step: &str, why: Option<&str>) -> BriefArgs {
        BriefArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
            work: None,
            role: "owner".to_owned(),
            template: references().join("owner.md"),
            why: why.map(str::to_owned),
            number: None,
            context_file: None,
            findings_file: None,
            values: Vec::new(),
            size: None,
            reviewer: None,
        }
    }

    /// The filled brief a `brief` call printed, the scratch directory
    /// written `<scratch>`.
    fn filled(world: &World, printed: &[String]) -> String {
        let path = printed[0].strip_prefix("brief ").expect("brief line");
        fs::read_to_string(path)
            .expect("brief")
            .replace(&world.scratch().display().to_string(), "<scratch>")
    }

    // Acceptance 1: under protocol 2 the shipped `references/owner.md` gives
    // way to `references/v2/owner.md`, filled whole.
    #[test]
    fn protocol_two_fills_the_v2_owner_brief_whole() {
        for kind in KINDS {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.run.write("protocol", "2\n").expect("protocol");
            let issue = format!("{}#5", n.app);
            world.forge.add_project(n.app);
            world.forge.add_issue(&issue, "Do it", "Make X.");
            let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
            step.note = "commits kept".to_owned();
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            let printed = lines(steps::brief_at(
                &owner_args(&world.run, "s1", None),
                Some(ROOT),
            ));
            assert_eq!(printed[1], "description s1 own", "{printed:?}");
            let text = filled(&world, &printed);
            assert!(!text.contains("{{"), "{text}");
            assert!(!text.contains("${CLAUDE_PLUGIN_ROOT}"), "{text}");
            assert!(text.starts_with("# Step owner: s1 own\n"), "{text}");
            for value in [
                format!("issue {issue} of {} (<https://forge.test/{issue}>)", n.app),
                "session 1 started you".to_owned(),
                "**The step's note**: commits kept".to_owned(),
                "**Start**: New step: start at the default branch.".to_owned(),
                format!(
                    "**Land**: You land this step: `\"{ROOT}/scripts/larch.sh\" implement-epic land --run <scratch>/run --step s1 --prs <PRs> --heads <heads>`, the step's PRs in order and each one's agreed head, 40 hex digits. The step keeps its commits."
                ),
                "start every call that builds, tests, lints, runs git or gh, or runs the repo's scripts with `cd <clone> &&`".to_owned(),
            ] {
                assert!(text.contains(&value), "{kind:?} lacks {value}: {text}");
            }
            assert_eq!(brief::lint_filled(&text), Vec::<String>::new());
            golden(kind, "owner.md", &text);
        }
    }

    // Acceptance 1: under protocol 1, on the version-58 fixture, the owner's
    // brief is version 58's `references/owner.md` filled (with #9325's land
    // line), as its golden file freezes it.
    #[test]
    fn protocol_one_fills_version_58s_owner_brief_on_the_fixture() {
        for kind in KINDS {
            let n = names(kind);
            let dir = v58_fixture_tests::fixture_dir(kind, "live");
            let world = v58_fixture_tests::load(kind, &dir);
            let started = lines(start_run(&v58_fixture_tests::start_run_v58(
                &world.scratch().join("s2"),
                n.epic,
                2,
                &[],
            )));
            let run = Run {
                dir: started[0].strip_prefix("run ").expect("run line").into(),
            };
            assert_eq!(run.protocol(), Ok(1));
            let printed = lines(steps::brief_at(
                &owner_args(&run, "s2", Some("other")),
                Some(ROOT),
            ));
            let text = filled(&world, &printed);
            let key = run
                .dir
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.rsplit('-').next())
                .expect("run key")
                .to_owned();
            let text = text.replace(&key, "<key>");
            assert!(
                text.contains("You implement, review, and fix nothing yourself"),
                "{text}"
            );
            assert!(!text.contains("You are its implementor"), "{text}");
            assert!(text.contains("${CLAUDE_PLUGIN_ROOT}"), "{text}");
            assert!(!text.contains("v2/"), "{text}");
            golden(kind, "owner-protocol-1.md", &text);
        }
    }

    /// The verbs `larch implement-epic --help` lists.
    fn known_verbs() -> Vec<String> {
        ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"))
            .get_subcommands()
            .map(|command| command.get_name().to_owned())
            .collect()
    }

    // Acceptance 2: every brief under `references/v2/` names only listed
    // verbs, and an owner's brief none that writes the state tables.
    #[test]
    fn every_v2_brief_names_only_verbs_the_help_lists() {
        let known = known_verbs();
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        assert!(known.contains(&"review-cli") && known.contains(&"await-file"));
        let mut briefs = 0;
        for entry in fs::read_dir(references().join("v2")).expect("v2") {
            let path = entry.expect("entry").path();
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let role = brief::v2_role(stem).expect("a role");
            let text = fs::read_to_string(&path).expect("brief");
            assert_eq!(
                brief::check_verbs(role, &text, &known),
                Vec::<String>::new(),
                "{}",
                path.display()
            );
            let unknown = format!("{text}\nThen run `implement-epic no-such-verb`.\n");
            assert_eq!(
                brief::check_verbs(role, &unknown, &known).len(),
                1,
                "{stem}"
            );
            briefs += 1;
        }
        // #9211: the loop driver's text is `SKILL.md`, a session's.
        let skill = fs::read_to_string(references().join("../SKILL.md")).expect("SKILL.md");
        assert_eq!(
            brief::check_verbs(Role::Session, &skill, &known),
            Vec::<String>::new()
        );
        briefs += 1;
        assert!(briefs >= 8, "{briefs}");
        let owner = fs::read_to_string(references().join("v2/owner.md")).expect("owner");
        assert!(brief::verbs_named(&owner).len() > 20);
        for verb in ["set", "step"] {
            let naming = format!("{owner}\nThen `{verb} --run {{{{run}}}} {{{{step}}}}`.\n");
            assert_eq!(
                brief::check_verbs(Role::Owner, &naming, &known),
                vec![format!(
                    "an owner's brief names `{verb}`, which writes the state tables"
                )],
            );
        }
    }

    /// `larch implement-epic <verb>` with each value taken as a string, so a
    /// placeholder (`<step>`, `$RUN`) parses wherever a value does.
    fn verb_command(verb: &str) -> Option<clap::Command> {
        let root = ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"));
        let command = root.find_subcommand(verb)?.clone();
        Some(command.mut_args(|arg| {
            if arg.get_action().takes_values() {
                arg.value_parser(clap::builder::ValueParser::string())
            } else {
                arg
            }
        }))
    }

    /// Parse a code span's words as `larch implement-epic <verb>` does; a
    /// refusal for a required argument names it. A verb `--help` doesn't
    /// list is [`brief::check_verbs`]'s to refuse.
    fn parse(verb: &str, words: &[String]) -> Result<(), String> {
        let Some(command) = verb_command(verb) else {
            return Ok(());
        };
        let parses = |extra: &[&str]| {
            let argv = std::iter::once(verb)
                .chain(words.iter().map(String::as_str))
                .chain(extra.iter().copied());
            command.clone().try_get_matches_from(argv)
        };
        let Err(error) = parses(&[]) else {
            return Ok(());
        };
        if error.kind() != clap::error::ErrorKind::MissingRequiredArgument {
            return Err(format!("with words it refuses: {}", error.kind()));
        }
        let named = |long: &str| {
            words
                .iter()
                .any(|word| word.split('=').next() == Some(&format!("--{long}")))
        };
        let missing: Vec<String> = command
            .get_arguments()
            .filter(|arg| arg.is_required_set())
            .filter_map(|arg| arg.get_long())
            .filter(|long| !named(long))
            .map(|long| format!("`--{long}`"))
            .collect();
        if !missing.is_empty() {
            return Err(format!("without its required {}", missing.join(", ")));
        }
        // A flag required unless another is there (`brief --step`), or a
        // positional: the one whose addition makes the words parse.
        for arg in command.get_arguments() {
            if let Some(long) = arg.get_long().filter(|long| !named(long)) {
                let flag = format!("--{long}");
                let extra: &[&str] = if arg.get_action().takes_values() {
                    &[&flag, "x"]
                } else {
                    &[&flag]
                };
                if parses(extra).is_ok() {
                    return Err(format!("without its required `{flag}`"));
                }
            }
        }
        if parses(&["x"]).is_ok() {
            let given = words
                .iter()
                .enumerate()
                .filter(|(at, word)| {
                    let after_value_flag = at.checked_sub(1).is_some_and(|before| {
                        command.get_arguments().any(|arg| {
                            arg.get_action().takes_values()
                                && arg
                                    .get_long()
                                    .is_some_and(|long| words[before] == format!("--{long}"))
                        })
                    });
                    !word.starts_with("--") && !after_value_flag
                })
                .count();
            if let Some(arg) = command.get_positionals().nth(given) {
                return Err(format!(
                    "without its required `<{}>`",
                    arg.get_id().as_str().to_uppercase()
                ));
            }
        }
        Err(format!("with words it refuses: {}", error.kind()))
    }

    /// The span of `text` that starts with `start`.
    fn span_from<'a>(text: &'a str, start: &str) -> &'a str {
        text.split('`')
            .find(|span| span.starts_with(start))
            .unwrap_or_else(|| panic!("the brief runs {start}"))
    }

    // #9208, the step's rule-5 triage: each command the session agent's
    // brief runs names every argument it requires. A copy that leaves one
    // out fails: `land-record --step`, `post-merge --commit`, `step`'s
    // operation, `brief`'s `--step` (or `--work`), `bgjob wait --tmpdir`, and
    // `larch.sh` by its bare name.
    #[test]
    fn the_session_brief_names_each_commands_required_arguments() {
        let session = fs::read_to_string(references().join("v2/session.md")).expect("session");
        assert_eq!(
            brief::check_arguments(&session, parse),
            Vec::<String>::new()
        );
        // #9209: the loop driver's text, `SKILL.md` since #9211, runs each
        // command as written too; the first pass's optional flags are
        // checked as given.
        let driver = fs::read_to_string(references().join("../SKILL.md"))
            .expect("driver")
            .replace(
                "${CONTINUATION:+--continuation \"$CONTINUATION\"} ${LIMIT:+--limit \"$LIMIT\"}",
                "--continuation \"$CONTINUATION\" --limit \"$LIMIT\"",
            );
        assert_eq!(brief::check_arguments(&driver, parse), Vec::<String>::new());
        let short = driver.replacen(" --projects \"$PROJECTS\"", "", 1);
        assert_ne!(short, driver);
        let problems = brief::check_arguments(&short, parse);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].ends_with("runs `loop-grant` without its required `--projects`"),
            "{problems:?}"
        );
        for (verb, flag) in [("land-record", "--step"), ("post-merge", "--commit")] {
            let span = span_from(&session, &format!("{verb} --run"));
            let at = span.find(flag).expect("flag");
            let end = span[at + flag.len() + 1..]
                .find(' ')
                .map_or(span.len(), |end| at + flag.len() + 1 + end);
            let short = format!("{}{}", &span[..at], span[end..].trim_start());
            let copy = session.replacen(span, short.trim_end(), 1);
            assert_eq!(
                brief::check_arguments(&copy, parse),
                vec![format!(
                    "`{}` runs `{verb}` without its required `{flag}`",
                    short.trim_end()
                )],
            );
        }
        let cases = [
            (
                span_from(&session, "step --run $RUN start <step>"),
                "step --run $RUN <step>",
                "`step --run $RUN <step>` runs `step` without its required `<STEP>`",
            ),
            (
                span_from(&session, "brief --run $RUN --step <step> --role skill"),
                "brief --run $RUN --role owner --template f",
                "`brief --run $RUN --role owner --template f` runs `brief` without its required `--step`",
            ),
        ];
        for (span, short, problem) in cases {
            let copy = session.replacen(span, short, 1);
            assert_eq!(
                brief::check_arguments(&copy, parse),
                vec![problem.to_owned()]
            );
        }
        let wait = span_from(
            &session,
            "\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" bgjob wait",
        );
        let short = wait.replacen(" --tmpdir <step dir>", "", 1);
        let copy = session.replacen(wait, &short, 1);
        assert_eq!(
            brief::check_arguments(&copy, parse),
            vec![format!(
                "`{short}` runs `bgjob wait` without its required `--tmpdir`"
            )]
        );
        let bare = wait.replacen("\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\"", "larch.sh", 1);
        let copy = session.replacen(wait, &bare, 1);
        assert_eq!(
            brief::check_arguments(&copy, parse),
            vec![format!(
                "`{bare}` runs `larch.sh` by a name no agent's `PATH` holds: write `\"${{CLAUDE_PLUGIN_ROOT}}/scripts/larch.sh\"`"
            )]
        );
    }
}
