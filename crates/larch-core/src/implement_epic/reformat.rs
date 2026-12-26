//! Reformat steps (section 3, Reformat steps): formatter-only PRs, made and checked by
//! script with no agent.
//!
//! The issue holds one fenced `reformat` block, one command per line. A
//! command is a list of plain words, never a shell line, and its first word
//! must be an allowed formatter or formatter runner. The block is trusted only
//! from an issue whose author and last editor have write access (open
//! question 4: commands from issue text stay behind that guard).

use super::attempt::digest;
use super::staging::parse_paths;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// Formatters a runner (`npx`, `uvx`, `uv run`, `npm exec`) may start, and
/// that may run directly.
pub const FORMATTERS: [&str; 12] = [
    "prettier",
    "black",
    "ruff",
    "isort",
    "gofmt",
    "rustfmt",
    "shfmt",
    "clang-format",
    "dprint",
    "biome",
    "yapf",
    "autopep8",
];

/// A parsed reformat command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Command {
    pub words: Vec<String>,
    /// An exit code that means "files changed" rather than failure.
    pub changed_code: Option<i32>,
}

impl Command {
    /// The command as one display line.
    #[must_use]
    pub fn line(&self) -> String {
        self.words.join(" ")
    }

    /// Whether `code` is a success for this command.
    #[must_use]
    pub fn succeeded(&self, code: i32) -> bool {
        code == 0 || self.changed_code == Some(code)
    }
}

fn is_word(word: &str) -> bool {
    !word.is_empty()
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/=:@+,-".contains(&byte))
}

/// Parse and allow-list one command line.
///
/// # Errors
/// Names why the command is refused.
pub fn parse_command(line: &str) -> Result<Command, String> {
    let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
    if let Some(word) = words.iter().find(|word| !is_word(word)) {
        return Err(format!("`{word}` is not a plain word"));
    }
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    let changed_code = match refs.as_slice() {
        [] => return Err("an empty command".to_owned()),
        ["make", rest @ ..]
            if rest
                .iter()
                .all(|word| !word.contains('=') && !word.starts_with('-')) =>
        {
            None
        }
        ["make", ..] => return Err("make with variables or options set".to_owned()),
        ["npx" | "uvx", tool, ..] | ["uv", "run", tool, ..] | ["npm", "exec", tool, ..] => {
            known(tool)?;
            None
        }
        ["npm", "run", script, ..] if !script.starts_with('-') => None,
        ["pre-commit", "run", ..] => Some(1),
        ["cargo", "fmt", ..] => None,
        [tool, ..] if FORMATTERS.contains(tool) => None,
        [tool, ..] => return Err(format!("`{tool}` is not an allowed formatter or runner")),
    };
    Ok(Command {
        words,
        changed_code,
    })
}

fn known(tool: &str) -> Result<(), String> {
    let name = tool.split('@').next().unwrap_or(tool);
    if FORMATTERS.contains(&name) {
        Ok(())
    } else {
        Err(format!("`{tool}` is not a known formatter"))
    }
}

/// Read the issue's single fenced `reformat` block.
///
/// # Errors
/// `no block`, `two blocks`, or the refused command.
pub fn parse_block(issue_body: &str) -> Result<Vec<Command>, String> {
    let blocks = fenced_blocks(issue_body, "reformat");
    match blocks.as_slice() {
        [] => Err("no block".to_owned()),
        [block] => {
            let commands: Vec<Command> = block
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(parse_command)
                .collect::<Result<_, _>>()
                .map_err(|error| format!("refused command: {error}"))?;
            if commands.is_empty() {
                Err("no block".to_owned())
            } else {
                Ok(commands)
            }
        }
        _ => Err("two blocks".to_owned()),
    }
}

/// Every fenced block of `info` in `text`, by content.
#[must_use]
pub fn fenced_blocks(text: &str, info: &str) -> Vec<String> {
    struct Open {
        fence: String,
        wanted: bool,
        content: String,
    }
    let mut blocks = Vec::new();
    let mut open: Option<Open> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let fence: String = trimmed
            .chars()
            .take_while(|c| *c == '`' || *c == '~')
            .collect();
        let rest = &trimmed[fence.len()..];
        match &mut open {
            None if fence.len() >= 3 => {
                open = Some(Open {
                    wanted: rest.trim() == info,
                    fence,
                    content: String::new(),
                });
            }
            None => {}
            Some(block) => {
                let closes = fence.len() >= block.fence.len()
                    && fence.starts_with(&block.fence[..1])
                    && rest.trim().is_empty();
                if closes {
                    if block.wanted {
                        blocks.push(std::mem::take(&mut block.content));
                    }
                    open = None;
                } else if block.wanted {
                    block.content.push_str(line);
                    block.content.push('\n');
                }
            }
        }
    }
    blocks
}

/// A reformat step's `do` or `check` verdict.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    Agreed {
        pr: String,
        head: String,
    },
    Full(String),
    Match {
        pr: String,
        head: String,
    },
    Differs {
        pr: String,
        head: String,
        paths: Vec<String>,
    },
}

impl Verdict {
    #[must_use]
    pub fn line(&self) -> String {
        match self {
            Self::Agreed { pr, head } => format!("agreed {pr} {head}"),
            Self::Full(why) => format!("full {why}"),
            Self::Match { pr, head } => format!("match {pr} {head}"),
            Self::Differs { pr, head, paths } => format!("differs {pr} {head} {}", paths.join(",")),
        }
    }

    /// Parse a verdict line.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let mut words = line.split(' ');
        let kind = words.next()?;
        if kind == "full" {
            return Some(Self::Full(line.strip_prefix("full ")?.to_owned()));
        }
        let pr = words.next()?.to_owned();
        let head = words.next()?.to_owned();
        Some(match kind {
            "agreed" => Self::Agreed { pr, head },
            "match" => Self::Match { pr, head },
            "differs" => Self::Differs {
                pr,
                head,
                paths: super::table::list(words.next().unwrap_or("-")),
            },
            _ => return None,
        })
    }
}

/// The `mr` line of a reformat's output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MrLine<'a> {
    pub pr: &'a str,
    pub branch: &'a str,
    pub head: &'a str,
}

/// Check the lines of a `reformat-do` or, with `recheck`, a `reformat-check`
/// against each other (#9780), and return its `mr` line, which every verdict
/// but `full` needs. A `held` output has none.
///
/// # Errors
/// Names the line's kind, and what contradicts it.
pub fn check_output(recheck: bool, output: &str) -> Result<Option<MrLine<'_>>, String> {
    let lines: Vec<&str> = output.lines().collect();
    let last = super::last_line(output);
    if last.starts_with("held ") {
        return Ok(None);
    }
    let verdict = Verdict::parse(last).ok_or("the output ends in no reformat verdict")?;
    let verdicts = ["agreed ", "full ", "match ", "differs "];
    let count = |starts: &[&str]| {
        let has = |line: &&&str| starts.iter().any(|start| line.starts_with(start));
        lines.iter().filter(has).count()
    };
    if count(&verdicts) != 1 || count(&["mr "]) > 1 || count(&["pipeline "]) > 1 {
        return Err("the output repeats a line it has once".to_owned());
    }
    let mr = match lines.iter().find_map(|line| line.strip_prefix("mr ")) {
        None => None,
        Some(rest) => {
            let words: Vec<&str> = rest.split(' ').collect();
            let [pr, branch, head] = words[..] else {
                return Err("its mr line is not `<PR> <branch> <head>`".to_owned());
            };
            Some(MrLine { pr, branch, head })
        }
    };
    let (pr, head) = match &verdict {
        Verdict::Full(_) => return Ok(mr),
        Verdict::Agreed { .. } if recheck => return Err("a check ends in no agreed".to_owned()),
        Verdict::Match { .. } | Verdict::Differs { .. } if !recheck => {
            return Err("only a check ends in match or differs".to_owned());
        }
        Verdict::Agreed { pr, head }
        | Verdict::Match { pr, head }
        | Verdict::Differs { pr, head, .. } => (pr, head),
    };
    if mr.is_none_or(|mr| mr.pr != pr || mr.head != head) {
        return Err("its verdict and its mr line name different PRs or heads".to_owned());
    }
    let beyond = count(&["beyond "]) > 0;
    let green = count(&["pipeline green", "pipeline none"]) == 1;
    match verdict {
        Verdict::Differs { .. } if !beyond => Err("it differs in no path".to_owned()),
        Verdict::Agreed { .. } | Verdict::Match { .. } if beyond || !green => {
            Err("its verdict and its other lines disagree".to_owned())
        }
        _ => Ok(mr),
    }
}

/// The note of a step that fell back with no proof of what its PR holds
/// beyond the formatters: an ordinary issue step from then on.
#[must_use]
pub fn failed_note(why: &str) -> String {
    format!("reformat failed: {}", note_text(why))
}

/// The note of a step whose formatters ran again and made another tree than
/// its PR's head, on `paths` alone.
#[must_use]
pub fn paths_note(paths: &[String]) -> String {
    format!("reformat paths: {}", note_text(&paths.join(", ")))
}

fn note_text(text: &str) -> String {
    super::table::one_line(text).replace('|', "/")
}

/// Whether `note` can stand for a review limited to the paths a recheck
/// found: one of [`paths_note`], or an older larch's `reformat: <why>`, which
/// both fallbacks had. The recheck's record alone shows the paths.
#[must_use]
pub fn may_limit(note: &str) -> bool {
    let note = note.trim_start();
    note.starts_with("reformat paths:") || note.starts_with("reformat:")
}

/// What two trees made of one base changed: each path's new mode and object,
/// or mode 0 and `-` for a path removed.
pub type Changed = BTreeMap<Vec<u8>, (u32, String)>;

/// The paths whose mode or content differs between two trees of one base, a
/// rename's old and new path both.
#[must_use]
pub fn differing<'a>(one: &'a Changed, other: &'a Changed) -> BTreeSet<&'a [u8]> {
    let paths = one.keys().chain(other.keys());
    paths
        .filter(|path| one.get(*path) != other.get(*path))
        .map(Vec::as_slice)
        .collect()
}

/// The digest of what `changed` holds outside `paths`.
#[must_use]
pub fn rest(changed: &Changed, paths: &[String]) -> String {
    let mut text = String::new();
    for (path, (mode, id)) in changed {
        if !paths.iter().any(|named| named.as_bytes() == path) {
            let _ = writeln!(text, "{mode:o} {id} {}", path.escape_ascii());
        }
    }
    digest(&text)
}

/// The digest of the formatter commands, in order: what the issue's block
/// told the script to run.
#[must_use]
pub fn instructions(commands: &[Command]) -> String {
    let lines: Vec<String> = commands.iter().map(Command::line).collect();
    digest(&lines.join("\n"))
}

/// One line of the step's record of its rechecks (#9789): the formatters of
/// `commands`, run on `base`, made the tree of the PR's head, but for `paths`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recheck {
    pub step: String,
    pub pr: String,
    pub head: String,
    /// The PR's target branch.
    pub target: String,
    /// The merge base the formatters started from.
    pub base: String,
    /// [`instructions`] of the commands run.
    pub commands: String,
    /// [`rest`] of the formatters' tree without `paths`.
    pub rest: String,
    /// Where the head differs from the formatters' tree: none for a match.
    pub paths: Vec<String>,
}

impl Recheck {
    /// Its line, which ends with the digest of the rest of it, so one cut
    /// short shows nothing.
    #[must_use]
    pub fn line(&self) -> String {
        let line = format!(
            "recheck {} {} {} {} {} {} {} {}",
            self.step,
            self.pr,
            self.head,
            self.target,
            self.base,
            self.commands,
            self.rest,
            if self.paths.is_empty() {
                "-".to_owned()
            } else {
                self.paths.join(",")
            }
        );
        format!("{line} {}", digest(&line))
    }

    /// Parse a whole line; any other shows nothing.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let (line, end) = line.rsplit_once(' ')?;
        if digest(line) != end {
            return None;
        }
        let words: Vec<&str> = line.split(' ').collect();
        let ["recheck", fields @ .., paths] = words.as_slice() else {
            return None;
        };
        let [step, pr, head, target, base, commands, rest] = fields else {
            return None;
        };
        // Only `-` says that no path differs.
        if paths.split(',').any(|path| path.trim().is_empty()) {
            return None;
        }
        Some(Self {
            step: (*step).to_owned(),
            pr: (*pr).to_owned(),
            head: (*head).to_owned(),
            target: (*target).to_owned(),
            base: (*base).to_owned(),
            commands: (*commands).to_owned(),
            rest: (*rest).to_owned(),
            paths: super::table::list(paths),
        })
    }
}

/// `step`'s rechecks of `pr` in its record's text, the newest first.
pub fn rechecks<'a>(
    record: &'a str,
    step: &'a str,
    pr: &'a str,
) -> impl Iterator<Item = Recheck> + 'a {
    let lines = record.lines().rev().filter_map(Recheck::parse);
    lines.filter(move |recheck| recheck.step == step && recheck.pr == pr)
}

/// Whether `paths` can be listed in a verdict and given to `--paths` as they
/// are: none that a comma, a space or git's own quoting would change.
#[must_use]
pub fn listable(paths: &[String]) -> bool {
    let plain = |path: &String| {
        path != "-"
            && !path.contains(|c: char| c.is_whitespace() || c.is_control() || c == ',')
            && parse_paths(path).is_ok_and(|parsed| parsed == [path.as_str()])
    };
    paths.iter().all(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_plain_words_on_an_allow_list() {
        for line in [
            "make fmt",
            "npx prettier --write .",
            "npx prettier@3.3.3 --write src",
            "uvx ruff format .",
            "uv run black .",
            "npm exec biome format --write .",
            "npm run format",
            "pre-commit run --all-files",
            "cargo fmt --all",
            "gofmt -w .",
        ] {
            assert!(parse_command(line).is_ok(), "{line}");
        }
        for line in [
            "",
            "make FOO=1 fmt",
            "make -f x",
            "npx evil",
            "uv run pytest",
            "npm run -x",
            "rm -rf /",
            "make fmt; rm x",
            "make $(x)",
            "prettier 'a b'",
        ] {
            assert!(parse_command(line).is_err(), "{line}");
        }
        let pre_commit = parse_command("pre-commit run").expect("ok");
        assert!(pre_commit.succeeded(1) && pre_commit.succeeded(0) && !pre_commit.succeeded(2));
        assert!(!parse_command("make fmt").expect("ok").succeeded(1));
        assert_eq!(parse_command("make  fmt").expect("ok").line(), "make fmt");
    }

    #[test]
    fn exactly_one_block_is_read() {
        let body = "Text\n\n```reformat\nmake fmt\n\nnpx prettier --write .\n```\n";
        assert_eq!(parse_block(body).expect("block").len(), 2);
        assert_eq!(parse_block("none"), Err("no block".to_owned()));
        assert_eq!(
            parse_block("```reformat\n```\n"),
            Err("no block".to_owned())
        );
        let two = format!("{body}\n```reformat\nmake fmt\n```\n");
        assert_eq!(parse_block(&two), Err("two blocks".to_owned()));
        assert!(
            parse_block("```reformat\nrm -rf x\n```\n")
                .unwrap_err()
                .starts_with("refused")
        );
        let nested = "````text\n```reformat\nmake fmt\n```\n````\n";
        assert_eq!(parse_block(nested), Err("no block".to_owned()));
        assert_eq!(fenced_blocks("~~~chore\na\n~~~\n", "chore"), ["a\n"]);
    }

    #[test]
    fn an_output_agrees_with_itself() {
        let mr = "mr o/r#1 2-reformat aa\n";
        let checked = format!("{mr}counts 1 2\npipeline green u 1 2\nmatch o/r#1 aa");
        assert_eq!(
            check_output(true, &checked).map(|mr| mr.map(|mr| (mr.pr, mr.branch, mr.head))),
            Ok(Some(("o/r#1", "2-reformat", "aa")))
        );
        assert_eq!(check_output(false, "full no block"), Ok(None));
        assert_eq!(check_output(true, "held running"), Ok(None));
        for (recheck, output) in [
            (false, checked.clone()),
            (true, checked.replace("match", "agreed")),
            (true, checked.replace("match o/r#1", "match o/r#2")),
            (true, checked.replace("green", "red")),
            (true, checked.replace("match", "differs")),
            (true, format!("{mr}{checked}")),
            (true, format!("full x\n{checked}")),
            (true, format!("beyond a\n{checked}")),
            (true, "pipeline green u\nmatch o/r#1 aa".to_owned()),
            (true, String::new()),
        ] {
            assert!(check_output(recheck, &output).is_err(), "{output}");
        }
    }

    #[test]
    fn verdicts_round_trip() {
        for verdict in [
            Verdict::Agreed {
                pr: "o/r#1".into(),
                head: "abcdef1".into(),
            },
            Verdict::Full("red CI".into()),
            Verdict::Match {
                pr: "o/r#1".into(),
                head: "abcdef1".into(),
            },
            Verdict::Differs {
                pr: "o/r#1".into(),
                head: "abcdef1".into(),
                paths: vec!["a".into(), "b".into()],
            },
        ] {
            assert_eq!(Verdict::parse(&verdict.line()), Some(verdict));
        }
        assert_eq!(Verdict::parse("odd x y"), None);
    }

    #[test]
    fn two_fallback_notes_and_an_older_one() {
        let failed = failed_note("a command\tfailed | x");
        assert_eq!(failed, "reformat failed: a command failed / x");
        let paths = paths_note(&["a".to_owned(), "b/c".to_owned()]);
        assert_eq!(paths, "reformat paths: a, b/c");
        assert!(may_limit(&paths) && may_limit("reformat: check differs in a"));
        assert!(!may_limit(&failed) && !may_limit("left: x"));
    }

    #[test]
    fn a_recheck_holds_everything_outside_its_paths() {
        let changed = |items: &[(&str, u32, &str)]| -> Changed {
            let item = |(path, mode, id): &(&str, u32, &str)| {
                (path.as_bytes().to_vec(), (*mode, (*id).to_owned()))
            };
            items.iter().map(item).collect()
        };
        let made = changed(&[("a", 0o100_644, "1"), ("b", 0o100_644, "2")]);
        let moved = changed(&[("a", 0o100_644, "1"), ("b", 0, "-"), ("c", 0o100_644, "2")]);
        let differ: Vec<&[u8]> = differing(&made, &moved).into_iter().collect();
        assert_eq!(differ, [b"b", b"c"], "a rename shows both its paths");
        let paths = ["b".to_owned(), "c".to_owned()];
        assert_eq!(rest(&made, &paths), rest(&moved, &paths));
        assert_ne!(rest(&made, &paths[..1]), rest(&moved, &paths[..1]));
        let run = changed(&[("a", 0o100_755, "1")]);
        assert_ne!(rest(&made, &paths), rest(&run, &paths), "a mode counts");

        let mut recheck = Recheck {
            step: "s1".into(),
            pr: "o/r#1".into(),
            head: "aa".into(),
            target: "main".into(),
            base: "bb".into(),
            commands: instructions(&[parse_command("make fmt").expect("ok")]),
            rest: rest(&made, &paths),
            paths: paths.to_vec(),
        };
        assert_eq!(Recheck::parse(&recheck.line()), Some(recheck.clone()));
        let older = recheck.line();
        recheck.paths.clear();
        assert_eq!(Recheck::parse(&recheck.line()), Some(recheck.clone()));
        let record = format!("{older}\n{}\ndiffers o/r#1 aa b\n", recheck.line());
        let found: Vec<Recheck> = rechecks(&record, "s1", "o/r#1").collect();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], recheck, "the newest first");
        assert_eq!(rechecks(&record, "s2", "o/r#1").count(), 0);
        assert_eq!(Recheck::parse(&format!("{older} c")), None);
        // A write cut off before the first path, after one, or in the digest.
        let first = older.find(" b,c ").expect("paths");
        for cut in [first + 1, first + 2, first + 4, first + 5, older.len() - 1] {
            assert_eq!(Recheck::parse(&older[..cut]), None, "{}", &older[..cut]);
        }
        // A whole line whose paths field is empty or blank, or lists such a path.
        let (body, _) = older.rsplit_once(" b,c ").expect("paths");
        for (paths, whole) in [
            ("-", true),
            ("b", true),
            ("", false),
            ("\t", false),
            ("b,\t", false),
            (",", false),
            ("b,", false),
        ] {
            let line = format!("{body} {paths}");
            let line = format!("{line} {}", digest(&line));
            assert_eq!(Recheck::parse(&line).is_some(), whole, "{line}");
        }
    }

    #[test]
    fn a_path_a_list_would_change_is_not_listable() {
        let one = |path: &str| listable(&[path.to_owned()]);
        assert!(one("src/a.rs") && one("app/[id]/page.tsx"));
        for path in ["a b", "a,b", "-", "-x", ":x", "a\nb"] {
            assert!(!one(path), "{path}");
        }
    }
}
