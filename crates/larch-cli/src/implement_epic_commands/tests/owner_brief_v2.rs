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
            let role = Role::parse(stem).expect("a role");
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
        assert!(briefs >= 7, "{briefs}");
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

    /// Each verb's required flags, as `larch implement-epic <verb> --help`
    /// marks them.
    fn required_flags() -> Vec<(String, Vec<String>)> {
        ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"))
            .get_subcommands()
            .map(|command| {
                let flags = command
                    .get_arguments()
                    .filter(|arg| arg.is_required_set())
                    .filter_map(|arg| arg.get_long().map(|long| format!("--{long}")))
                    .collect();
                (command.get_name().to_owned(), flags)
            })
            .collect()
    }

    // #9208, the step's rule-5 triage: the session agent's brief names every
    // required flag of each verb it runs, and a copy that leaves one out
    // fails, `land-record --step` and `post-merge --commit` among them.
    #[test]
    fn the_session_brief_names_each_verbs_required_flags() {
        let required = required_flags();
        let flags = |verb: &str| {
            required
                .iter()
                .find(|(name, _)| name == verb)
                .map_or_else(Vec::new, |(_, flags)| flags.clone())
        };
        assert_eq!(flags("land-record"), ["--run", "--step", "--file"]);
        assert_eq!(flags("post-merge"), ["--run", "--project", "--commit"]);
        let session = fs::read_to_string(references().join("v2/session.md")).expect("session");
        assert_eq!(
            brief::check_arguments(&session, &required),
            Vec::<String>::new()
        );
        for (verb, flag) in [("land-record", "--step"), ("post-merge", "--commit")] {
            let span = session
                .split('`')
                .find(|span| span.starts_with(&format!("{verb} --run")))
                .unwrap_or_else(|| panic!("the brief runs {verb}"));
            let at = span.find(flag).expect("flag");
            let end = span[at + flag.len() + 1..]
                .find(' ')
                .map_or(span.len(), |end| at + flag.len() + 1 + end);
            let short = format!("{}{}", &span[..at], span[end..].trim_start());
            let copy = session.replacen(span, short.trim_end(), 1);
            assert_eq!(
                brief::check_arguments(&copy, &required),
                vec![format!(
                    "`{}` runs `{verb}` without its required `{flag}`",
                    short.trim_end()
                )],
            );
        }
    }
}
