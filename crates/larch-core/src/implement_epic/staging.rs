//! `review-cli`: staging a step for one reviewer call (#9179).
//!
//! The pure half: the call's argument forms, the staging directory's name,
//! the staged files' text, the findings and answers filters, `highest`, the
//! diff-base rule, a diff's short statistics, and the one-line prompt. The
//! CLI reads the forge, writes the files, runs git and calls the reviewer.

use super::forge::{ChangeRequest, ChangeState, Comment};
use super::panel_pins::{Cli, Role};
use super::table::project_of;
use std::fmt::Write as _;

/// The call's round: `<n>` for a review or check, `<n>-<k>` (k 1 or 2) for
/// a discussion vote, `n` a positive number with no leading zero.
///
/// # Errors
/// Names the form the role wants.
pub fn parse_round(role: Role, text: &str) -> Result<u32, String> {
    let number = |part: &str| {
        (!part.is_empty()
            && !part.starts_with('0')
            && part.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| part.parse::<u32>().ok())
        .flatten()
    };
    let parsed = match role {
        Role::Discuss => text
            .split_once('-')
            .filter(|(_, k)| matches!(*k, "1" | "2"))
            .and_then(|(n, _)| number(n)),
        Role::Review | Role::Check => number(text),
    };
    parsed.ok_or_else(|| match role {
        Role::Discuss => format!("--round `{text}` is no <n>-<k> with k 1 or 2"),
        Role::Review | Role::Check => format!("--round `{text}` is no round number"),
    })
}

/// The name of a call's assignment, under `<clone>/.git/scratch/`: its
/// role, round, CLI and attempt, and the reviewer a substitute stands for.
#[must_use]
pub fn stage_name(
    role: Role,
    round: &str,
    cli: Cli,
    attempt: u8,
    for_reviewer: Option<Cli>,
) -> String {
    let substitute = for_reviewer.map_or_else(String::new, |cli| format!("-for-{}", cli.as_str()));
    format!(
        "review-{}-{round}-{}-{attempt}{substitute}",
        role.as_str(),
        cli.as_str()
    )
}

/// One invocation's staging directory of the assignment `name`: no two calls
/// share one (#9783).
#[must_use]
pub fn invocation_name(name: &str, call: u32) -> String {
    format!("{name}-call{call}")
}

/// The CLI of a staging directory an older larch made,
/// `review-<role>-<round>-<cli>-<attempt>`, whose call takes no lock.
#[must_use]
pub fn legacy_stage_cli(name: &str) -> Option<Cli> {
    let (rest, attempt) = name.strip_prefix("review-")?.rsplit_once('-')?;
    let (_, cli) = rest.rsplit_once('-')?;
    matches!(attempt, "1" | "2").then(|| Cli::parse(cli))?
}

/// The name of the directory beside the staging directory that holds the
/// CLI's raw output.
#[must_use]
pub fn output_name(stage: &str) -> String {
    format!("{stage}.out")
}

/// A full commit id: 40 or 64 lowercase hexadecimal digits.
#[must_use]
pub fn is_full_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `--before`: one head per PR, a full commit id or `-`.
///
/// # Errors
/// Refuses a count other than the PRs' or an item of neither form.
pub fn parse_before(text: &str, prs: usize) -> Result<Vec<Option<String>>, String> {
    let heads: Vec<&str> = text.split(',').map(str::trim).collect();
    if heads.len() != prs {
        return Err(format!(
            "--before names {} heads for {prs} PRs",
            heads.len()
        ));
    }
    heads
        .into_iter()
        .map(|head| match head {
            "-" => Ok(None),
            head if is_full_id(head) => Ok(Some(head.to_owned())),
            head => Err(format!("--before `{head}` is no full commit id or `-`")),
        })
        .collect()
}

/// `--only`: finding numbers, each a positive number with no leading zero.
///
/// # Errors
/// Refuses an item that is no finding number.
pub fn parse_numbers(text: &str) -> Result<Vec<u32>, String> {
    text.split(',')
        .map(str::trim)
        .map(|item| {
            (!item.starts_with('0') && item.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| item.parse::<u32>().ok())
                .flatten()
                .ok_or_else(|| format!("--only `{item}` is no finding number"))
        })
        .collect()
}

/// `--paths`: repository-relative paths, none absolute, none with a `..`
/// segment, none starting `:` or `-` (git's pathspec magic and options).
///
/// # Errors
/// Refuses the first path of another form.
pub fn parse_paths(text: &str) -> Result<Vec<String>, String> {
    text.split(',')
        .map(str::trim)
        .map(|path| {
            let plain = !path.is_empty()
                && !path.starts_with(['/', ':', '-'])
                && !path.contains(['\0', '\n', '\r'])
                && path.split('/').all(|segment| segment != "..");
            if plain {
                Ok(path.to_owned())
            } else {
                Err(format!("--paths `{path}` is no repository-relative path"))
            }
        })
        .collect()
}

/// `## <n>. ` of a numbered heading: its number.
fn numbered(line: &str) -> Option<u32> {
    let (number, _) = line.strip_prefix("## ")?.split_once(". ")?;
    if number.starts_with('0') || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

/// The numbers of a file's numbered headings, in order.
#[must_use]
pub fn finding_numbers(text: &str) -> Vec<u32> {
    text.lines().filter_map(numbered).collect()
}

/// A numbered file split into the lines above its first numbered heading
/// and its sections, each a number and its lines.
fn sections(text: &str) -> (Vec<&str>, Vec<(u32, Vec<&str>)>) {
    let mut preamble = Vec::new();
    let mut sections: Vec<(u32, Vec<&str>)> = Vec::new();
    for line in text.lines() {
        if let Some(number) = numbered(line) {
            sections.push((number, vec![line]));
        } else if let Some((_, lines)) = sections.last_mut() {
            lines.push(line);
        } else {
            preamble.push(line);
        }
    }
    (preamble, sections)
}

fn joined(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    let trimmed = text.trim_end().len();
    text.truncate(trimmed);
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

/// A check's `findings.md`: the findings checked, `only`'s alone when given,
/// each finding's own lines kept, and an earlier check's `settled:` and
/// `later:` lines above the first heading dropped.
///
/// # Errors
/// Names a finding of `only` the file has not.
pub fn filter_findings(text: &str, only: Option<&[u32]>) -> Result<String, String> {
    let (preamble, sections) = sections(text);
    if let Some(only) = only
        && let Some(missing) = only
            .iter()
            .find(|number| !sections.iter().any(|(held, _)| held == *number))
    {
        return Err(format!(
            "--only names finding {missing}, which --findings has not"
        ));
    }
    let mut lines: Vec<&str> = preamble
        .into_iter()
        .filter(|line| !line.starts_with("settled:") && !line.starts_with("later:"))
        .collect();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    for (number, section) in &sections {
        if only.is_none_or(|only| only.contains(number)) {
            lines.extend(section);
        }
    }
    Ok(joined(&lines))
}

/// A check's `answers.md`: the answers to `numbers` alone, nothing above
/// their first heading.
#[must_use]
pub fn filter_answers(text: &str, numbers: &[u32]) -> String {
    let (_, sections) = sections(text);
    let lines: Vec<&str> = sections
        .iter()
        .filter(|(number, _)| numbers.contains(number))
        .flat_map(|(_, lines)| lines.iter().copied())
        .collect();
    joined(&lines)
}

/// Whether a step directory's file counts for `highest`: a `findings-*.md`
/// or `triage-*.md` file, but not this round's own reviewer files
/// `findings-<round>-<cli>.md`.
#[must_use]
pub fn counts_for_highest(name: &str, round: u32) -> bool {
    let Some(stem) = name.strip_suffix(".md") else {
        return false;
    };
    if stem.starts_with("triage-") {
        return true;
    }
    let Some(rest) = stem.strip_prefix("findings-") else {
        return false;
    };
    !rest
        .split_once('-')
        .is_some_and(|(number, reviewer)| number == round.to_string() && !reviewer.is_empty())
}

/// The highest finding number among `texts`, `0` for none.
#[must_use]
pub fn highest<'a>(texts: impl IntoIterator<Item = &'a str>) -> u32 {
    texts
        .into_iter()
        .flat_map(finding_numbers)
        .max()
        .unwrap_or(0)
}

/// `issue.md`: the issue's URL, its title and text, then its comments oldest
/// first, each under its author and time; the forge's system notes left out.
#[must_use]
pub fn issue_text(url: &str, title: &str, body: &str, comments: &[Comment]) -> String {
    let mut text = format!("{url}\n\n# {title}\n\n{}\n", body.trim_end());
    for comment in comments.iter().filter(|comment| !comment.system) {
        let author = if comment.author.is_empty() {
            "an unnamed account"
        } else {
            &comment.author
        };
        let time = if comment.created_at.is_empty() {
            "an unknown time"
        } else {
            &comment.created_at
        };
        let _ = write!(
            text,
            "\n## Comment by {author} at {time}\n\n{}\n",
            comment.body.trim_end()
        );
    }
    text
}

/// The line `pr-<i>.md` holds for a PR merged already.
pub const MERGED_LINE: &str =
    "This PR is merged already: its change is in its target, so no diff of it is staged.";

/// `pr-<i>.md`: the PR's title, URL and description, and for a merged PR a
/// line saying so.
#[must_use]
pub fn pr_text(change: &ChangeRequest) -> String {
    let mut text = format!("# {}\n\n{}\n", change.title, change.url);
    if change.state == ChangeState::Merged {
        let _ = write!(text, "\n{MERGED_LINE}\n");
    }
    let description = change.description.trim_end();
    if !description.is_empty() {
        let _ = write!(text, "\n{description}\n");
    }
    text
}

/// `heads`: one line per PR, its staged head or `-` for a merged PR.
#[must_use]
pub fn heads_text(heads: &[Option<String>]) -> String {
    let mut text = String::new();
    for head in heads {
        text.push_str(head.as_deref().unwrap_or("-"));
        text.push('\n');
    }
    text
}

/// The PR whose staged head, through its merge base with `index`'s, is the
/// base of PR `index`'s diff.
///
/// It is the nearest earlier open PR whose branch is `index`'s target in
/// `index`'s own project. `None` means the forge's merge base: a PR on its
/// project's branch, or one whose target only shares a fork PR's branch name.
#[must_use]
pub fn stacked_on(changes: &[ChangeRequest], index: usize) -> Option<usize> {
    let upper = changes.get(index)?;
    let project = project_of(&upper.reference)?;
    (0..index).rev().find(|&lower| {
        let lower = &changes[lower];
        lower.state != ChangeState::Merged
            && lower.branch == upper.base
            && lower.source_project.as_deref() == Some(project)
    })
}

/// The forge's merge base for `change` at its staged `head`.
///
/// # Errors
/// Refuses no merge base, and one the forge reports for another head.
pub fn forge_merge_base(change: &ChangeRequest, head: &str) -> Result<String, String> {
    let base = change
        .merge_base
        .as_deref()
        .filter(|base| !base.is_empty())
        .ok_or_else(|| format!("the forge reports no merge base for {}", change.reference))?;
    match change.merge_base_head.as_deref() {
        Some(reported) if reported == head => Ok(base.to_owned()),
        reported => Err(format!(
            "the forge reports the merge base of {} for head {}, not the staged {head}",
            change.reference,
            reported.unwrap_or("-")
        )),
    }
}

/// `git diff --shortstat`'s line from `git diff --numstat -z -M50%` output
/// of the same diff: empty for no change.
#[must_use]
pub fn shortstat(numstat: &[u8]) -> String {
    let text = String::from_utf8_lossy(numstat);
    let mut tokens = text.split('\0');
    let (mut files, mut insertions, mut deletions) = (0_u64, 0_u64, 0_u64);
    while let Some(token) = tokens.next() {
        let mut fields = token.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if path.is_empty() {
            // A rename: its old and new paths follow as tokens of their own.
            tokens.next();
            tokens.next();
        }
        files += 1;
        insertions += added.parse::<u64>().unwrap_or(0);
        deletions += deleted.parse::<u64>().unwrap_or(0);
    }
    if files == 0 {
        return String::new();
    }
    let plural = |count: u64, one: &str, many: &str| {
        format!(", {count} {}", if count == 1 { one } else { many })
    };
    let mut line = format!(
        " {files} {}",
        if files == 1 {
            "file changed"
        } else {
            "files changed"
        }
    );
    if insertions > 0 || deletions == 0 {
        line.push_str(&plural(insertions, "insertion(+)", "insertions(+)"));
    }
    if deletions > 0 || insertions == 0 {
        line.push_str(&plural(deletions, "deletion(-)", "deletions(-)"));
    }
    line.push('\n');
    line
}

/// The exact paths of a whole `git diff --numstat -z` listing, a rename's
/// old and new ones both.
///
/// # Errors
/// Refuses a listing that is cut short or holds a row of another form.
pub fn listed_paths(numstat: &[u8]) -> Result<Vec<&[u8]>, String> {
    let cut = || "git's list of changed files is incomplete".to_owned();
    let Some(rows) = numstat.strip_suffix(b"\0") else {
        return if numstat.is_empty() {
            Ok(Vec::new())
        } else {
            Err(cut())
        };
    };
    let mut tokens = rows.split(|byte| *byte == 0);
    let mut paths = Vec::new();
    while let Some(row) = tokens.next() {
        let path = row
            .splitn(3, |byte| *byte == b'\t')
            .nth(2)
            .ok_or_else(cut)?;
        if path.is_empty() {
            for _ in 0..2 {
                paths.push(
                    tokens
                        .next()
                        .filter(|path| !path.is_empty())
                        .ok_or_else(cut)?,
                );
            }
        } else {
            paths.push(path);
        }
    }
    Ok(paths)
}

/// Whether writing one of the two paths meets the other: the same path, or
/// one a directory of the other.
#[must_use]
pub fn paths_collide(one: &[u8], other: &[u8]) -> bool {
    let within = |path: &[u8], dir: &[u8]| {
        path.strip_prefix(dir)
            .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
    };
    within(one, other) || within(other, one)
}

/// The one-line prompt passed to the reviewer's CLI.
#[must_use]
pub fn prompt(stage: &str, clone: &str) -> String {
    format!(
        "Read {stage}/brief.md first, and do what it says. What it names is in {stage}/, beside it, and the code is the clone, {clone}: read only those, write no file, run no gh or glab, and give your answer between the markers the brief gives."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::forge::Mergeability;

    fn change(reference: &str, branch: &str, base: &str, state: ChangeState) -> ChangeRequest {
        ChangeRequest {
            reference: reference.to_owned(),
            state,
            head: "a".repeat(40),
            branch: branch.to_owned(),
            base: base.to_owned(),
            base_commit: None,
            draft: false,
            merge_commit: None,
            squash_commit: None,
            url: format!("https://forge.test/{reference}"),
            global_id: None,
            mergeable: Mergeability::Clean,
            stale_base: false,
            behind: false,
            queue: false,
            merge_base: Some("b".repeat(40)),
            merge_base_head: Some("a".repeat(40)),
            title: "Title".to_owned(),
            description: "Why.\n".to_owned(),
            squash: None,
            squash_on_merge: None,
            checking: false,
            not_ready: false,
            source_project: project_of(reference).map(str::to_owned),
        }
    }

    #[test]
    fn rounds_names_and_ids() {
        assert_eq!(parse_round(Role::Review, "3"), Ok(3));
        assert_eq!(parse_round(Role::Check, "12"), Ok(12));
        assert_eq!(parse_round(Role::Discuss, "2-1"), Ok(2));
        for (role, bad) in [
            (Role::Review, "0"),
            (Role::Review, "03"),
            (Role::Review, "2-1"),
            (Role::Check, ""),
            (Role::Discuss, "2"),
            (Role::Discuss, "2-3"),
            (Role::Discuss, "02-1"),
        ] {
            assert!(parse_round(role, bad).is_err(), "{bad}");
        }
        assert_eq!(
            stage_name(Role::Discuss, "2-1", Cli::Codex, 2, None),
            "review-discuss-2-1-codex-2"
        );
        let substitute = stage_name(Role::Check, "3", Cli::Codex, 1, Some(Cli::Cursor));
        assert_eq!(substitute, "review-check-3-codex-1-for-cursor");
        assert_eq!(
            legacy_stage_cli("review-discuss-2-1-codex-2"),
            Some(Cli::Codex)
        );
        for new in [&substitute, "review-check-3-codex-1"] {
            assert_eq!(legacy_stage_cli(&invocation_name(new, 1)), None);
        }
        assert_eq!(
            output_name("review-check-3-opus-1"),
            "review-check-3-opus-1.out"
        );
        assert!(is_full_id(&"a".repeat(40)));
        assert!(is_full_id(&"0".repeat(64)));
        assert!(!is_full_id(&"a".repeat(39)));
        assert!(!is_full_id(&"A".repeat(40)));
        assert!(!is_full_id(&"g".repeat(40)));
    }

    #[test]
    fn befores_numbers_and_paths() {
        let full = "c".repeat(40);
        assert_eq!(
            parse_before(&format!("-,{full}"), 2),
            Ok(vec![None, Some(full.clone())])
        );
        assert!(parse_before(&full, 2).is_err(), "one head for two PRs");
        assert!(parse_before("abc1234", 1).is_err(), "a short id");
        assert_eq!(parse_numbers("1,12"), Ok(vec![1, 12]));
        for bad in ["0", "01", "x", "", "1,,2"] {
            assert!(parse_numbers(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_paths("src/a.rs, docs/b.md"),
            Ok(vec!["src/a.rs".to_owned(), "docs/b.md".to_owned()])
        );
        for bad in ["", "/etc/passwd", "a/../b", "..", ":(exclude)a", "-p"] {
            assert!(parse_paths(bad).is_err(), "{bad}");
        }
    }

    const FINDINGS: &str = "settled: 1\nlater: none\nheads: abc\n\n## 2. blocking: two (open after round 1)\n\ntext two\nsettled: 1\n\n## 5. not blocking: five (new)\n\ntext five\n";

    #[test]
    fn findings_keep_the_checked_and_drop_an_earlier_checks_lines() {
        assert_eq!(
            filter_findings(FINDINGS, None).expect("all"),
            "heads: abc\n\n## 2. blocking: two (open after round 1)\n\ntext two\nsettled: 1\n\n## 5. not blocking: five (new)\n\ntext five\n"
        );
        assert_eq!(
            filter_findings(FINDINGS, Some(&[5])).expect("only 5"),
            "heads: abc\n\n## 5. not blocking: five (new)\n\ntext five\n"
        );
        let missing = filter_findings(FINDINGS, Some(&[3])).expect_err("no 3");
        assert!(missing.contains("finding 3"), "{missing}");
        assert_eq!(finding_numbers(FINDINGS), vec![2, 5]);
    }

    #[test]
    fn answers_keep_only_the_staged_findings() {
        let answers =
            "fixed: 2\n\n## 2. fixed in abc1234\n\nhow\n\n## 3. later\n\n## 5. disputed: no\n";
        assert_eq!(
            filter_answers(answers, &[2, 5]),
            "## 2. fixed in abc1234\n\nhow\n\n## 5. disputed: no\n"
        );
        assert_eq!(filter_answers(answers, &[9]), "");
    }

    #[test]
    fn highest_skips_this_rounds_reviewer_files() {
        assert!(counts_for_highest("findings-1.md", 2));
        assert!(counts_for_highest("findings-1-codex.md", 2));
        assert!(counts_for_highest("triage-2.md", 2));
        assert!(counts_for_highest("findings-2.md", 2), "the compiled list");
        assert!(!counts_for_highest("findings-2-codex.md", 2));
        assert!(!counts_for_highest("findings-2-cursor.md", 2));
        assert!(!counts_for_highest("answers-1.md", 2));
        assert!(!counts_for_highest("findings-1.txt", 2));
        assert_eq!(
            highest(["## 3. blocking: x\n", "## 7. drop: y\n", "none"]),
            7
        );
        assert_eq!(highest(["", "text"]), 0);
    }

    #[test]
    fn issue_and_pr_texts() {
        let comment = |author: &str, at: &str, body: &str, system: bool| Comment {
            id: "1".to_owned(),
            author: author.to_owned(),
            author_id: String::new(),
            trusted: true,
            body: body.to_owned(),
            created_at: at.to_owned(),
            system,
        };
        let text = issue_text(
            "https://forge.test/o/r#5",
            "Do it",
            "The spec.\n",
            &[
                comment("ann", "2026-12-01T10:00:00Z", "First.", false),
                comment("bot", "2026-12-01T11:00:00Z", "changed the title", true),
                comment("bob", "", "Now do Y.", false),
            ],
        );
        assert_eq!(
            text,
            "https://forge.test/o/r#5\n\n# Do it\n\nThe spec.\n\n## Comment by ann at 2026-12-01T10:00:00Z\n\nFirst.\n\n## Comment by bob at an unknown time\n\nNow do Y.\n"
        );
        let open = change("o/r#7", "b", "main", ChangeState::Open);
        assert_eq!(
            pr_text(&open),
            "# Title\n\nhttps://forge.test/o/r#7\n\nWhy.\n"
        );
        let merged = change("o/r#7", "b", "main", ChangeState::Merged);
        assert!(pr_text(&merged).contains(MERGED_LINE));
        assert_eq!(
            heads_text(&[None, Some("d".repeat(40))]),
            format!("-\n{}\n", "d".repeat(40))
        );
    }

    #[test]
    fn a_stack_diffs_from_its_lower_head_and_a_forks_target_from_the_forge() {
        let lower = change("o/r#1", "low", "main", ChangeState::Open);
        let upper = change("o/r#2", "up", "low", ChangeState::Open);
        assert_eq!(stacked_on(&[lower.clone(), upper.clone()], 1), Some(0));
        assert_eq!(stacked_on(&[lower.clone(), upper.clone()], 0), None);
        let merged = change("o/r#1", "low", "main", ChangeState::Merged);
        assert_eq!(stacked_on(&[merged, upper.clone()], 1), None);
        let mut fork = lower;
        fork.source_project = Some("fork/r".to_owned());
        assert_eq!(
            stacked_on(&[fork, upper.clone()], 1),
            None,
            "the target is o/r's own branch of that name"
        );
        let head = "a".repeat(40);
        assert_eq!(forge_merge_base(&upper, &head), Ok("b".repeat(40)));
        let mut lagging = upper.clone();
        lagging.merge_base_head = Some("e".repeat(40));
        let why = forge_merge_base(&lagging, &head).expect_err("another head");
        assert!(why.contains("not the staged"), "{why}");
        let mut none = upper;
        none.merge_base = None;
        assert!(forge_merge_base(&none, &head).is_err());
    }

    #[test]
    fn shortstat_matches_gits_line() {
        assert_eq!(shortstat(b""), "");
        assert_eq!(
            shortstat(b"1\t0\ta.txt\0"),
            " 1 file changed, 1 insertion(+)\n"
        );
        assert_eq!(
            shortstat(b"2\t1\ta.txt\x000\t3\t\0old.txt\0new.txt\0-\t-\tbin\0"),
            " 3 files changed, 2 insertions(+), 4 deletions(-)\n"
        );
        assert_eq!(
            shortstat(b"-\t-\tbin\0"),
            " 1 file changed, 0 insertions(+), 0 deletions(-)\n"
        );
        assert_eq!(shortstat(b"0\t2\ta\0"), " 1 file changed, 2 deletions(-)\n");
    }

    #[test]
    fn changed_paths_are_exact_or_refused() {
        assert_eq!(listed_paths(b""), Ok(Vec::new()));
        let listed = listed_paths(b"1\t0\ta\tb\n\"\xff\x000\t0\t\0old\0new\0").expect("whole");
        assert_eq!(listed, [&b"a\tb\n\"\xff"[..], b"old", b"new"]);
        for cut in [&b"1\t0\ta"[..], b"1\t0\0", b"0\t0\t\0old\0", b"\0"] {
            assert!(listed_paths(cut).is_err(), "{cut:?}");
        }
        for (one, other, collide) in [
            (&b"a"[..], &b"a"[..], true),
            (b"a", b"a/b", true),
            (b"a/b", b"a", true),
            (b"a", b"ab", false),
        ] {
            assert_eq!(paths_collide(one, other), collide);
        }
    }

    #[test]
    fn the_prompt_is_one_line() {
        let line = prompt("/c/.git/scratch/review-review-1-codex-1", "/c");
        assert_eq!(
            line,
            "Read /c/.git/scratch/review-review-1-codex-1/brief.md first, and do what it says. What it names is in /c/.git/scratch/review-review-1-codex-1/, beside it, and the code is the clone, /c: read only those, write no file, run no gh or glab, and give your answer between the markers the brief gives."
        );
        assert!(!line.contains('\n'));
    }
}
