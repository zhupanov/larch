//! `implement-epic rows` (#9194): resolve a merge conflict that is only rows
//! of one Markdown table changed on both sides.
//!
//! Everything here is pure. The two `git` calls the rules need (a three-way
//! `git merge-file` and a `-U0` diff of token files) come in through
//! [`RowsGit`], so the CLI binds them to larch's git runner and the tests can
//! fake them. A path either passes every rule and check, and its merged text
//! comes back, or it is left with the first reason that failed.

use std::{collections::BTreeMap, fmt::Write as _};

/// The length of the conflict markers the re-merge asks for. It is longer than
/// git's 7, so no table line can look like one.
pub const MARKER_SIZE: usize = 32;

/// The two `git` calls the rules need.
pub trait RowsGit {
    /// `git merge-file -p [--diff3 --marker-size=32 -L ours -L base -L theirs]`
    /// on three texts, with `diff3` choosing the bracketed options. Returns the
    /// exit code, stdout, and stderr.
    ///
    /// # Errors
    /// Says why `git` could not be run.
    fn merge_file(
        &self,
        ours: &[u8],
        base: &[u8],
        theirs: &[u8],
        diff3: bool,
    ) -> Result<(i32, Vec<u8>, String), String>;

    /// `git diff --no-index --no-color --no-ext-diff --text
    /// --inter-hunk-context=0 --diff-algorithm=myers -U0` of two token files.
    ///
    /// # Errors
    /// Says why the diff failed (any exit other than 0 or 1).
    fn diff(&self, old: &[u8], new: &[u8]) -> Result<String, String>;
}

/// What became of one conflicted path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PathOutcome {
    /// Every conflict merged and every check passed.
    Merged(Merged),
    /// The path stays as git left it, for this reason.
    Left(String),
}

/// A merged path's text and counts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merged {
    pub text: Vec<u8>,
    pub conflicts: usize,
    pub ours: usize,
    pub theirs: usize,
    pub words: usize,
}

impl Merged {
    /// The `merged` line for `path`.
    #[must_use]
    pub fn line(&self, path: &str) -> String {
        let mut line = format!(
            "merged {path}: {} conflict(s), {} row(s) ours, {} theirs",
            self.conflicts, self.ours, self.theirs
        );
        if self.words > 0 {
            let _ = write!(line, ", {} merged word by word", self.words);
        }
        line
    }
}

/// Is `line` a run of [`MARKER_SIZE`] or more of one marker character at its start?
#[must_use]
pub fn is_marker_like(line: &str) -> bool {
    let Some(first) = line.chars().next() else {
        return false;
    };
    matches!(first, '<' | '|' | '=' | '>')
        && line.len() >= MARKER_SIZE
        && line
            .bytes()
            .take(MARKER_SIZE)
            .all(|byte| byte == first as u8)
}

/// Check the three stages before the re-merge (rule 3). `stages` is base,
/// ours, theirs (`:1:`, `:2:`, `:3:`).
///
/// # Errors
/// The reason the path is left.
pub fn check_stages(stages: &[Option<Vec<u8>>; 3]) -> Result<[String; 3], String> {
    let missing = [
        "git staged no merge base of it (added on both sides)",
        "git staged no version of ours (deleted on our side)",
        "git staged no version of theirs (deleted on their side)",
    ];
    for (stage, reason) in stages.iter().zip(missing) {
        if stage.is_none() {
            return Err(reason.to_owned());
        }
    }
    let bytes: Vec<&Vec<u8>> = stages.iter().flatten().collect();
    for (index, stage) in bytes.iter().enumerate() {
        if stage.contains(&0) {
            return Err(format!("binary input (a NUL byte in stage {})", index + 1));
        }
    }
    for (index, stage) in bytes.iter().enumerate() {
        if !stage.is_empty() && stage.last() != Some(&b'\n') {
            return Err(format!("no newline at the end of stage {}", index + 1));
        }
    }
    let mut texts = Vec::with_capacity(3);
    for (index, stage) in bytes.iter().enumerate() {
        let text = String::from_utf8((*stage).clone())
            .map_err(|_| format!("stage {} is not UTF-8", index + 1))?;
        if text.lines().any(is_marker_like) {
            return Err("a line like a conflict marker of 32 characters".to_owned());
        }
        texts.push(text);
    }
    let [base, ours, theirs]: [String; 3] = texts
        .try_into()
        .map_err(|_| "three stages expected".to_owned())?;
    Ok([base, ours, theirs])
}

/// Merge one conflicted path's stages (rules 3 to 9).
pub fn merge_path(stages: &[Option<Vec<u8>>; 3], git: &dyn RowsGit) -> PathOutcome {
    match try_merge(stages, git) {
        Ok(merged) => PathOutcome::Merged(merged),
        Err(reason) => PathOutcome::Left(reason),
    }
}

fn try_merge(stages: &[Option<Vec<u8>>; 3], git: &dyn RowsGit) -> Result<Merged, String> {
    let [base, ours, theirs] = check_stages(stages)?;
    let (code, output, stderr) =
        git.merge_file(ours.as_bytes(), base.as_bytes(), theirs.as_bytes(), true)?;
    if !(0..128).contains(&code) {
        return Err(format!(
            "git merge-file failed (exit {code}): {}",
            stderr.trim().replace(['\r', '\n'], " ")
        ));
    }
    if code == 0 {
        return Err("git merge-file found no conflict where git's merge did".to_owned());
    }
    let output =
        String::from_utf8(output).map_err(|_| "git merge-file output is not UTF-8".to_owned())?;
    if !output.is_empty() && !output.ends_with('\n') {
        return Err("git merge-file output has no newline at its end".to_owned());
    }
    let segments = parse_merge(&output)?;
    let parsed = segments
        .iter()
        .filter(|segment| matches!(segment, Segment::Conflict { .. }))
        .count();
    let counted = usize::try_from(code).unwrap_or(0);
    if parsed != counted && !(parsed >= 127 && counted >= 127) {
        return Err(format!(
            "git merge-file counted {counted} conflict(s), {parsed} parsed"
        ));
    }
    let mut result: Vec<String> = Vec::new();
    let mut tally = Merged {
        text: Vec::new(),
        conflicts: parsed,
        ours: 0,
        theirs: 0,
        words: 0,
    };
    let mut credits: BTreeMap<String, usize> = BTreeMap::new();
    let mut number = 0;
    for segment in segments {
        match segment {
            Segment::Common(lines) => result.extend(lines),
            Segment::Conflict { ours, base, theirs } => {
                number += 1;
                resolve(
                    &ours,
                    &base,
                    &theirs,
                    &mut result,
                    &mut tally,
                    &mut credits,
                    git,
                )
                .map_err(|reason| format!("conflict {number}: {reason}"))?;
            }
        }
    }
    check_result(&result, [&base, &ours, &theirs], &credits)?;
    let mut text = result.join("\n");
    if !result.is_empty() {
        text.push('\n');
    }
    tally.text = text.into_bytes();
    Ok(tally)
}

#[derive(Debug)]
enum Segment {
    Common(Vec<String>),
    Conflict {
        ours: Vec<String>,
        base: Vec<String>,
        theirs: Vec<String>,
    },
}

/// `line` without the CR of a CRLF line ending. Lines are split at `\n`, so
/// a CRLF line keeps its CR, and the merged text keeps each line's ending.
fn content(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

fn marker(line: &str, character: char) -> bool {
    let line = content(line);
    let run = line.chars().take_while(|c| *c == character).count();
    run == MARKER_SIZE && (line.len() == MARKER_SIZE || line[MARKER_SIZE..].starts_with(' '))
}

fn parse_merge(output: &str) -> Result<Vec<Segment>, String> {
    let unparsable = |what: &str| format!("git merge-file output unparsable ({what})");
    let mut segments = Vec::new();
    let mut common = Vec::new();
    let mut lines = output.split_terminator('\n');
    while let Some(line) = lines.next() {
        if !marker(line, '<') {
            if is_marker_like(line) {
                return Err(unparsable("a marker outside a conflict"));
            }
            common.push(line.to_owned());
            continue;
        }
        if !common.is_empty() {
            segments.push(Segment::Common(std::mem::take(&mut common)));
        }
        let mut sides: [Vec<String>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut part = 0;
        loop {
            let Some(line) = lines.next() else {
                return Err(unparsable("an unclosed conflict"));
            };
            let next = match part {
                0 if marker(line, '|') => Some(1),
                1 if marker(line, '=') => Some(2),
                2 if marker(line, '>') => Some(3),
                _ if is_marker_like(line) => return Err(unparsable("markers out of order")),
                _ => None,
            };
            match next {
                Some(3) => break,
                Some(next) => part = next,
                None => sides[part].push(line.to_owned()),
            }
        }
        let [ours, base, theirs] = sides;
        segments.push(Segment::Conflict { ours, base, theirs });
    }
    if !common.is_empty() {
        segments.push(Segment::Common(common));
    }
    Ok(segments)
}

#[allow(clippy::too_many_arguments)]
fn resolve(
    ours: &[String],
    base: &[String],
    theirs: &[String],
    result: &mut Vec<String>,
    tally: &mut Merged,
    credits: &mut BTreeMap<String, usize>,
    git: &dyn RowsGit,
) -> Result<(), String> {
    let mut head = 0;
    while head < ours.len()
        && head < base.len()
        && head < theirs.len()
        && ours[head] == base[head]
        && base[head] == theirs[head]
    {
        head += 1;
    }
    let mut tail = 0;
    while tail < ours.len() - head
        && tail < base.len() - head
        && tail < theirs.len() - head
        && ours[ours.len() - 1 - tail] == base[base.len() - 1 - tail]
        && base[base.len() - 1 - tail] == theirs[theirs.len() - 1 - tail]
    {
        tail += 1;
    }
    let o = &ours[head..ours.len() - tail];
    let b = &base[head..base.len() - tail];
    let t = &theirs[head..theirs.len() - tail];
    let n = b.len();
    if n > 0 && (o.len() != n || t.len() != n) {
        return Err(format!(
            "the merge base has {n} line(s) there, and a side another count (a row removed, or added beside one edited, or prose)"
        ));
    }
    result.extend(base[..head].iter().cloned());
    if !in_table_body(result) {
        let what = if n == 0 { "added" } else { "edited" };
        return Err(format!(
            "lines {what} outside a table body (in a code fence, or no header and separator row above)"
        ));
    }
    if n == 0 {
        if !o.iter().chain(t).all(|line| is_whole_row(line)) {
            return Err("a line added that is not a whole table row".to_owned());
        }
        let mut seen = std::collections::BTreeSet::new();
        if !o.iter().chain(t).all(|line| seen.insert(line)) {
            return Err("a row added twice (duplicated)".to_owned());
        }
        result.extend(o.iter().cloned());
        result.extend(t.iter().cloned());
        tally.ours += o.len();
        tally.theirs += t.len();
    } else {
        if !o.iter().chain(b).chain(t).all(|line| is_whole_row(line)) {
            return Err("a line edited that is not a whole table row".to_owned());
        }
        for ((our, was), their) in o.iter().zip(b).zip(t) {
            let first = first_cell(was);
            if first_cell(our) != first || first_cell(their) != first {
                return Err("a row replaced (its first cell changed), not edited".to_owned());
            }
            if our == was {
                result.push(their.clone());
                if their != was {
                    tally.theirs += 1;
                }
            } else if their == was {
                result.push(our.clone());
                tally.ours += 1;
            } else {
                let merged = merge_words(our, was, their, git)?;
                *credits.entry(our.clone()).or_default() += 1;
                *credits.entry(their.clone()).or_default() += 1;
                result.push(merged);
                tally.ours += 1;
                tally.theirs += 1;
                tally.words += 1;
            }
        }
    }
    result.extend(base[base.len() - tail..].iter().cloned());
    Ok(())
}

/// Split a row into tokens (rule 6): each run of blanks, each unescaped `|`,
/// and each run of anything else.
#[must_use]
pub fn tokens(line: &str) -> Vec<String> {
    #[derive(PartialEq)]
    enum Kind {
        Blank,
        Other,
    }
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut kind: Option<Kind> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '|' {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            kind = None;
            out.push("|".to_owned());
            continue;
        }
        let this = if c == ' ' || c == '\t' {
            Kind::Blank
        } else {
            Kind::Other
        };
        if kind.as_ref() != Some(&this) && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        current.push(c);
        if c == '\\' && chars.peek() == Some(&'|') {
            current.push('|');
            chars.next();
        }
        kind = Some(this);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn token_file(tokens: &[String]) -> Vec<u8> {
    let mut text = String::new();
    for token in tokens {
        text.push_str(token);
        text.push('\n');
    }
    text.into_bytes()
}

/// The spans of base positions a `-U0` diff's hunks cover (rule 6). Token `i`
/// (from 1) sits at position `2i`; the gaps around it at `2i - 1` and `2i + 1`.
///
/// # Errors
/// A hunk header that does not parse.
pub fn spans(diff: &str) -> Result<Vec<(usize, usize)>, String> {
    let mut spans = Vec::new();
    for line in diff.lines().filter(|line| line.starts_with("@@ ")) {
        let old = line
            .split(' ')
            .nth(1)
            .and_then(|range| range.strip_prefix('-'))
            .ok_or_else(|| format!("a hunk header unparsable: {line}"))?;
        let (start, count) = match old.split_once(',') {
            Some((start, count)) => (start, count),
            None => (old, "1"),
        };
        let start: usize = start
            .parse()
            .map_err(|_| format!("a hunk header unparsable: {line}"))?;
        let count: usize = count
            .parse()
            .map_err(|_| format!("a hunk header unparsable: {line}"))?;
        if count == 0 {
            spans.push((2 * start + 1, 2 * start + 1));
        } else {
            let end = start + count - 1;
            spans.push((2 * start - 1, 2 * end + 1));
        }
    }
    Ok(spans)
}

fn merge_words(ours: &str, base: &str, theirs: &str, git: &dyn RowsGit) -> Result<String, String> {
    let [o, b, t] = [tokens(ours), tokens(base), tokens(theirs)];
    let [of, bf, tf] = [token_file(&o), token_file(&b), token_file(&t)];
    let our_spans = spans(&git.diff(&bf, &of)?)?;
    let their_spans = spans(&git.diff(&bf, &tf)?)?;
    if our_spans.is_empty() || their_spans.is_empty() {
        return Err("a word diff of a changed row found no change".to_owned());
    }
    let touch = our_spans
        .iter()
        .any(|(a, b)| their_spans.iter().any(|(c, d)| a <= d && c <= b));
    if touch {
        return Err("a row changed on both sides in the same or touching words".to_owned());
    }
    let (code, output, _) = git.merge_file(&of, &bf, &tf, false)?;
    if code != 0 {
        return Err(format!(
            "the word merge of a row failed (git merge-file exit {code})"
        ));
    }
    let output =
        String::from_utf8(output).map_err(|_| "the word merge of a row is not UTF-8".to_owned())?;
    let merged: String = output.split_terminator('\n').collect();
    let cells = cell_count(base);
    if !is_whole_row(&merged)
        || first_cell(&merged) != first_cell(base)
        || cell_count(ours) != cells
        || cell_count(theirs) != cells
        || cell_count(&merged) != cells
    {
        return Err(
            "a row merged word by word is not a whole row with its first cell and cell count"
                .to_owned(),
        );
    }
    Ok(merged)
}

/// The cells of a line that starts with `|`, split at unescaped `|`.
fn cells(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut previous = None;
    for c in line.chars() {
        if c == '|' && previous != Some('\\') {
            cells.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
        previous = Some(c);
    }
    cells.push(current);
    // The piece before the leading `|` is empty; drop it, and the blank piece
    // after a trailing `|`.
    if line.starts_with('|') && !cells.is_empty() {
        cells.remove(0);
    }
    if cells.last().is_some_and(|last| last.trim().is_empty()) && line.trim_end().ends_with('|') {
        cells.pop();
    }
    cells
}

fn cell_count(line: &str) -> usize {
    cells(line).len()
}

/// Is `line` a separator row?
#[must_use]
pub fn is_separator(line: &str) -> bool {
    if !line.starts_with('|') {
        return false;
    }
    let cells = cells(line);
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let cell = cell.trim_matches([' ', '\t']);
            let inner = cell.strip_prefix(':').unwrap_or(cell);
            let inner = inner.strip_suffix(':').unwrap_or(inner);
            !inner.is_empty() && inner.bytes().all(|byte| byte == b'-')
        })
}

/// Is `line` a whole row (rule 8)?
#[must_use]
pub fn is_whole_row(line: &str) -> bool {
    let trimmed = content(line).trim_end_matches([' ', '\t']);
    line.starts_with('|')
        && trimmed.len() >= 2
        && trimmed.ends_with('|')
        && !trimmed.ends_with("\\|")
        && !is_separator(line)
}

/// A row's first cell, blanks trimmed.
#[must_use]
pub fn first_cell(line: &str) -> String {
    cells(line)
        .first()
        .map_or_default(|cell| cell.trim_matches([' ', '\t']).to_owned())
}

fn indent(line: &str) -> (usize, &str) {
    let mut columns = 0;
    for (index, c) in line.char_indices() {
        match c {
            ' ' => columns += 1,
            '\t' => columns += 4 - columns % 4,
            _ => return (columns, &line[index..]),
        }
    }
    (columns, "")
}

/// A fence opener's character, run length and indent, or none.
fn opener(line: &str) -> Option<(char, usize, usize)> {
    let (columns, rest) = indent(line);
    if columns > 3 {
        return None;
    }
    let character = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = rest.chars().take_while(|c| *c == character).count();
    if run < 3 {
        return None;
    }
    if character == '`' && rest[run..].contains('`') {
        return None;
    }
    Some((character, run, columns))
}

fn closes(line: &str, (character, run, columns): (char, usize, usize)) -> bool {
    let (indent, rest) = indent(content(line));
    if indent > columns.max(3) {
        return false;
    }
    let length = rest.chars().take_while(|c| *c == character).count();
    length >= run && rest[length..].trim_matches([' ', '\t']).is_empty()
}

/// Is a line after `above` outside every fence?
#[must_use]
pub fn outside_fences(above: &[String]) -> bool {
    let mut open = None;
    for line in above {
        match open {
            None => open = opener(line),
            Some(fence) => {
                if closes(line, fence) {
                    open = None;
                }
            }
        }
    }
    open.is_none()
}

/// Is a line after `above` in a table's body (rule 7)?
#[must_use]
pub fn in_table_body(above: &[String]) -> bool {
    if !outside_fences(above) {
        return false;
    }
    let start = above
        .iter()
        .rposition(|line| !line.starts_with('|'))
        .map_or(0, |index| index + 1);
    let block = &above[start..];
    block.len() >= 2
        && !is_separator(&block[0])
        && is_separator(&block[1])
        && cell_count(&block[0]) == cell_count(&block[1])
}

fn row_counts(text: &str) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for line in text
        .split_terminator('\n')
        .filter(|line| line.starts_with('|'))
    {
        *counts.entry(line).or_default() += 1;
    }
    counts
}

fn check_result(
    result: &[String],
    stages: [&String; 3],
    credits: &BTreeMap<String, usize>,
) -> Result<(), String> {
    if let Some(line) = result.iter().find(|line| is_marker_like(line)) {
        return Err(format!("a conflict marker left: {line}"));
    }
    let [base, ours, theirs] = stages.map(|stage| row_counts(stage));
    let mut merged: BTreeMap<&str, usize> = BTreeMap::new();
    for line in result.iter().filter(|line| line.starts_with('|')) {
        *merged.entry(line.as_str()).or_default() += 1;
    }
    let mut rows: Vec<&str> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .copied()
        .collect();
    rows.sort_unstable();
    rows.dedup();
    for row in rows {
        let [b, o, t] = [&base, &ours, &theirs].map(|counts| counts.get(row).copied().unwrap_or(0));
        let r = merged.get(row).copied().unwrap_or(0) + credits.get(row).copied().unwrap_or(0);
        let mut need = 0;
        if o > b {
            need = need.max(o);
        }
        if t > b {
            need = need.max(t);
        }
        if o >= b && t >= b {
            need = need.max(b);
        }
        if r < need {
            return Err(format!("a row lost: {row}"));
        }
    }
    for (row, r) in &merged {
        let most = [&base, &ours, &theirs]
            .iter()
            .map(|counts| counts.get(row).copied().unwrap_or(0))
            .max()
            .unwrap_or(0);
        if *r > 1 && *r > most {
            return Err(format!("a row duplicated: {row}"));
        }
    }
    Ok(())
}

/// %-encode a path for a log note (rule 12).
#[must_use]
pub fn encode_path(path: &str) -> String {
    if path == "-" {
        return "%2D".to_owned();
    }
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            '%' => out.push_str("%25"),
            ' ' => out.push_str("%20"),
            '\t' => out.push_str("%09"),
            ';' => out.push_str("%3B"),
            _ => out.push(c),
        }
    }
    out
}

/// The note line logged for a result (rule 12).
#[must_use]
pub fn note(conflicts: &[String], merged: &[String]) -> String {
    let join = |paths: &[String]| {
        if paths.is_empty() {
            "-".to_owned()
        } else {
            paths
                .iter()
                .map(|path| encode_path(path))
                .collect::<Vec<_>>()
                .join(" ")
        }
    };
    if conflicts.is_empty() {
        format!("rows: clean; merged {}", join(merged))
    } else {
        format!(
            "rows: conflicts {}; merged {}",
            join(conflicts),
            join(merged)
        )
    }
}

#[cfg(test)]
mod tests;
