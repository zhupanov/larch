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
