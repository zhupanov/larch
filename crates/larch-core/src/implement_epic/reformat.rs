//! Reformat steps (section 3, Reformat steps): formatter-only PRs, made and checked by
//! script with no agent.
//!
//! The issue holds one fenced `reformat` block, one command per line. A
//! command is a list of plain words, never a shell line, and its first word
//! must be an allowed formatter or formatter runner. The block is trusted only
//! from an issue whose author and last editor have write access (open
//! question 4: commands from issue text stay behind that guard).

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
    let lines: Vec<&str> = output.lines().map(str::trim_end).collect();
    let last = lines.iter().rev().find(|line| !line.is_empty());
    let last = last.copied().unwrap_or_default();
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

/// The note a reformat step takes when it falls back to the full path.
#[must_use]
pub fn fallback_note(why: &str) -> String {
    format!(
        "reformat: {}",
        super::table::one_line(why).replace('|', "/")
    )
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
        assert_eq!(
            fallback_note("check\tdiffers | x"),
            "reformat: check differs / x"
        );
    }
}
