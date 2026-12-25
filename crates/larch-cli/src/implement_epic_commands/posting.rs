//! The outcome of each round file's post (#9525). A post is saved before it is
//! sent, in the step directory's `posting/<file>/record.json`, which a
//! continuation carries, so that one whose answer was lost is looked for among
//! the PR's comments and never sent again without the operator's word.

use super::{
    Outcome, RoundPostArgs, Run, Verb,
    binding::{Pace, with_forge},
    publishing::{Destination, establish},
    recovering::answered_question,
    round_files::{RoundLock, comments_of, is_carried, lock_seconds, run_account, write_durable},
    steps::settle_two,
    waitlist::ask_once,
};
use larch_core::{
    hex_lower,
    implement_epic::{
        forge::{FailureKind, RunForge},
        read_optional,
        rounds::{self, IdComment},
    },
    redact_issue_text_outbound,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{fmt, fs, path::Path, time::Duration};

/// The step's directory of the records, one directory a file.
const DIR: &str = "posting";
const RECORD: &str = "record.json";

/// The exit of a command whose post is not confirmed.
pub(super) const UNCONFIRMED_EXIT: u8 = 5;

/// The wait before the comments are read a second time.
const PAUSE: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 3 });

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum State {
    /// Sent, or about to be: nothing says yet whether it is there.
    Unknown,
    /// The forge refused it, so it is not there.
    Refused,
    Posted,
}

/// One posting of a file: a later one of the same text is another.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Posting {
    step: String,
    pr: String,
    /// The login it is posted as.
    account: String,
    file: String,
    occurrence: usize,
    /// The SHA-256 of `body`.
    digest: String,
    /// The SHA-256 of the local file's text, which no rule of redaction changes.
    source: String,
    state: State,
    /// How often it was sent.
    sends: u32,
    /// The confirmed comment; none when another comment of the file counts.
    comment: Option<String>,
    /// The account's comments of the file that were there before it.
    before: Vec<String>,
    /// The comment as sent, redacted; empty once it is confirmed.
    body: String,
}

/// Why a post is not confirmed.
#[derive(Debug)]
pub(super) enum Unposted {
    /// Nothing shows whether it is there: the question for the operator.
    Pending(String),
    /// Not posted, or not known to be: running it again is safe.
    Failed(String),
}

impl From<String> for Unposted {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

impl fmt::Display for Unposted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending(question) => write!(formatter, "pending: {question}"),
            Self::Failed(why) => formatter.write_str(why),
        }
    }
}

/// How a post is confirmed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Confirmed {
    Posted,
    There,
    /// It was, and no comment of the PR is it any more: a person deleted it.
    Gone,
}

/// Whether a comment of the PR stands for the post `kept`, its public text,
/// among the comments, by the account.
pub(super) type There<'a> =
    &'a (dyn Fn(Option<&str>, &[IdComment], &str) -> Result<bool, String> + Sync);

fn digest(text: &str) -> String {
    hex_lower(&Sha256::digest(text.as_bytes()))
}

fn public(text: &str) -> String {
    redact_issue_text_outbound(text).unwrap_or_else(|_| text.to_owned())
}

/// The ids of `account`'s comments of `file` among `comments`.
fn of_file(step: &str, file: &str, account: &str, comments: &[IdComment]) -> Vec<String> {
    comments
        .iter()
        .filter(|comment| comment.author == account)
        .filter(|comment| {
            rounds::parse_comment(step, &comment.body).is_some_and(|(name, _)| name == file)
        })
        .map(|comment| comment.id.clone())
        .collect()
}

impl Posting {
    /// Whether `comment` is this posting: by its account, as it was sent under
    /// the rules of redaction then or now, and not there before it.
    fn is(&self, comment: &IdComment) -> bool {
        // The file it holds, whatever its line says that it is.
        let held = |body: &str| rounds::parse_comment(&self.step, &public(body));
        comment.author == self.account
            && !self.before.contains(&comment.id)
            && (digest(&comment.body) == self.digest
                || held(&comment.body).is_some_and(|there| held(&self.body) == Some(there)))
    }

    fn confirm(&mut self, comment: Option<String>) {
        self.state = State::Posted;
        self.comment = comment;
        self.body.clear();
    }

    /// The operator's question about its `send`th sending.
    fn question(&self, send: u32) -> String {
        format!(
            "Whether {} holds step {}'s {} is unknown: posting {}, send {send}, sha256 {}, got no answer, and two whole readings of the PR's comments do not show it. Give the id of its comment, or allow one more post, which may be a duplicate. Without either, nothing is posted and the step stays held.",
            self.pr, self.step, self.file, self.occurrence, self.digest
        )
    }

    fn pending(&self) -> Unposted {
        Unposted::Pending(self.question(self.sends))
    }
}

fn read(dir: &Path, file: &str) -> Result<Vec<Posting>, String> {
    let path = dir.join(DIR).join(file).join(RECORD);
    let text = read_optional(&path)?;
    text.map_or_else(
        || Ok(Vec::new()),
        |text| {
            serde_json::from_str(&text).map_err(|error| {
                format!(
                    "{}: {error}: what was posted is unknown, so nothing is posted",
                    path.display()
                )
            })
        },
    )
}

fn save(dir: &Path, file: &str, rows: &[Posting]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(rows).map_err(|error| error.to_string())?;
    write_durable(
        dir,
        &format!("{DIR}/{file}/{RECORD}"),
        text.as_bytes(),
        None,
    )
}

/// Hold the posts of `file`, whose records are read and written meanwhile.
fn hold(dir: &Path, file: &str) -> Result<RoundLock, String> {
    let place = dir.join(DIR).join(file);
    fs::create_dir_all(&place).map_err(|error| format!("{}: {error}", place.display()))?;
    RoundLock::take(&place, &format!("post {file}"), lock_seconds()?)
}

/// Look for the unknown `row` in `comments`, then in a second reading: whether
/// it is there, `row` then confirmed. `comments` is left the last reading.
async fn find(
    forge: &dyn RunForge,
    row: &mut Posting,
    comments: &mut Vec<IdComment>,
) -> Result<bool, String> {
    for last in [false, true] {
        if let Some(comment) = comments.iter().find(|comment| row.is(comment)) {
            row.confirm(Some(comment.id.clone()));
            return Ok(true);
        }
        if !last {
            tokio::time::sleep(PAUSE).await;
            *comments = comments_of(forge, std::slice::from_ref(&row.pr)).await?;
        }
    }
    Ok(false)
}

/// Send the posting `at` of `rows`, saved as unknown first, and say how it ended.
async fn send(
    forge: &dyn RunForge,
    dir: &Path,
    rows: &mut [Posting],
    at: usize,
) -> Result<Confirmed, Unposted> {
    let file = rows[at].file.clone();
    rows[at].state = State::Unknown;
    rows[at].sends += 1;
    save(dir, &file, rows)?;
    let row = &mut rows[at];
    match forge.post_comment(&row.pr, &row.body).await {
        Ok(id) => row.confirm(Some(id)),
        Err(failure)
            if matches!(
                failure.kind,
                FailureKind::Timeout | FailureKind::Other | FailureKind::StillRunning
            ) =>
        {
            let unknown = |why| format!("the outcome of its post is unknown: {failure}; {why}");
            let mut comments = comments_of(forge, std::slice::from_ref(&row.pr))
                .await
                .map_err(unknown)?;
            if !find(forge, row, &mut comments).await.map_err(unknown)? {
                return Err(row.pending());
            }
        }
        Err(failure) => {
            row.state = State::Refused;
            save(dir, &file, rows)?;
            return Err(Unposted::Failed(failure.to_string()));
        }
    }
    save(dir, &file, rows)?;
    Ok(Confirmed::Posted)
}

/// Post `content` as `file` on `to`'s PR once: what is there already, by
/// `there` or by the records, is not posted again, and an earlier post of the
/// file whose outcome is unknown is settled first. `content` may say why it
/// can't be posted, which matters only when it would be.
pub(super) async fn publish(
    forge: &dyn RunForge,
    to: &Destination,
    file: &str,
    what: Option<&str>,
    content: Result<&str, String>,
    there: There<'_>,
) -> Result<Confirmed, Unposted> {
    let (step, pr) = (to.step.as_str(), to.pr.as_str());
    let composed = content.and_then(|content| {
        let what = what.map_or_else(|| rounds::describe(file), str::to_owned);
        let body = rounds::compose_protocol_two_comment(step, file, &what, content)?;
        let body = redact_issue_text_outbound(&body).map_err(|error| error.to_string())?;
        Ok((body, digest(content)))
    });
    let _lock = hold(&to.dir, file)?;
    let account = run_account(forge).await?;
    let mut rows = read(&to.dir, file)?;
    let ours = |row: &Posting| row.pr == pr && row.account == account;
    let last = rows.iter().rposition(ours);
    let mut comments = comments_of(forge, &[pr.to_owned()])
        .await
        .map_err(|why| format!("what the PR holds is unknown: {why}"))?;
    let kept = composed.as_ref().ok().map(|(body, _)| body.as_str());
    if let Some(at) = last.filter(|at| rows[*at].state == State::Unknown) {
        if !find(forge, &mut rows[at], &mut comments).await? {
            if !there(kept, &comments, &account)? {
                return Err(rows[at].pending());
            }
            rows[at].confirm(None);
        }
        save(&to.dir, file, &rows)?;
        // A successor's copy may not be posted, and its post is confirmed.
        if kept.is_none() {
            return Ok(Confirmed::There);
        }
    }
    let stands = there(kept, &comments, &account)?;
    if stands && kept.is_none() {
        return Ok(Confirmed::There);
    }
    let (body, source) = composed?;
    let mut row = Posting {
        step: step.to_owned(),
        pr: pr.to_owned(),
        account: account.clone(),
        file: file.to_owned(),
        occurrence: rows.len() + 1,
        digest: digest(&body),
        source,
        state: State::Unknown,
        sends: 0,
        comment: None,
        before: Vec::new(),
        body,
    };
    if stands {
        // One an earlier larch posted has no record yet.
        let found = comments.iter().rev().find(|comment| row.is(comment));
        if let Some(id) = found.map(|comment| comment.id.clone())
            && !rows.iter().any(|row| row.comment.as_ref() == Some(&id))
        {
            row.confirm(Some(id));
            rows.push(row);
            save(&to.dir, file, &rows)?;
        }
        return Ok(Confirmed::There);
    }
    row.before = of_file(step, file, &account, &comments);
    let latest = rounds::latest_counts(file) || rounds::triage_round(file).is_some();
    let confirmed = |had: &Posting| {
        let newer = |id: &String| !had.before.contains(id) && had.comment.as_ref() != Some(id);
        ours(had)
            && had.state == State::Posted
            && had.source == row.source
            && !(latest && row.before.iter().any(newer))
    };
    let from = if latest {
        last.unwrap_or(rows.len())
    } else {
        0
    };
    if let Some(had) = rows[from..].iter().rfind(|had| confirmed(had)) {
        let shown = comments
            .iter()
            .any(|comment| had.comment.as_ref() == Some(&comment.id));
        return Ok(if shown {
            Confirmed::There
        } else {
            Confirmed::Gone
        });
    }
    let refused = last
        .filter(|at| rows[*at].state == State::Refused && rows[*at].source == row.source)
        .inspect(|at| rows[*at].before.clone_from(&row.before));
    let at = refused.unwrap_or_else(|| {
        rows.push(row);
        rows.len() - 1
    });
    send(forge, &to.dir, &mut rows, at).await
}

/// Whether nothing says yet if the last post of `file` is there.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn is_unknown(dir: &Path, file: &str) -> Result<bool, String> {
    let rows = read(dir, file)?;
    Ok(rows.last().is_some_and(|row| row.state == State::Unknown))
}

/// Why a round of the step in `dir` can't go on: a file whose last post is
/// unknown, or was refused while this run's own file is still there. A Codex
/// total and a session file no comment has hold nothing up.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn unconfirmed(dir: &Path) -> Result<Option<String>, String> {
    let Ok(entries) = fs::read_dir(dir.join(DIR)) else {
        return Ok(None);
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with("usage-"))
        .collect();
    names.sort();
    for name in names {
        let state = read(dir, &name)?.last().map(|row| row.state);
        let owed = match state {
            Some(State::Unknown) => true,
            Some(State::Refused) => {
                !name.starts_with("session-")
                    && dir.join(&name).is_file()
                    && !is_carried(dir, &name)?
            }
            _ => false,
        };
        if owed {
            return Ok(Some(format!(
                "the post of {name} is not confirmed: run `round-post` for it again"
            )));
        }
    }
    Ok(None)
}

/// `round-post --answered <q> --comment <id>|--again`: settle a pending post by
/// the operator's recorded answer to its question. The comment is verified; the
/// allowed post is sent once, whatever comes of it.
pub(super) fn resolve(args: &RoundPostArgs, question: &str, pr: &str) -> Verb {
    if args.comment.is_none() && !args.again {
        return Err("--answered needs --comment <id> or --again".to_owned());
    }
    let run = Run::open(&args.run)?;
    let (waiting, asked) = answered_question(&run, question)?;
    let file = &args.file;
    let ended = with_forge(&run.epic(), async |forge, _| {
        let to = establish(forge, &run, &args.step, pr, None).await?;
        let _lock = hold(&to.dir, file)?;
        let mut rows = read(&to.dir, file)?;
        let of_question = |row: &Posting| {
            (1..=row.sends).find(|send| asked.worded(&row.question(*send)) && row.pr == pr)
        };
        let (at, sent) = rows
            .iter()
            .enumerate()
            .find_map(|(at, row)| of_question(row).map(|sent| (at, sent)))
            .ok_or_else(|| format!("{question} does not ask about a post of {file} on {pr}"))?;
        if rows[at].state == State::Posted {
            return Ok(Ok(Confirmed::There));
        }
        if run_account(forge).await? != rows[at].account {
            return Err(format!("{file} was posted as {}", rows[at].account));
        }
        let mut comments = comments_of(forge, &[pr.to_owned()]).await?;
        if let Some(id) = &args.comment {
            let row = &mut rows[at];
            let named = comments.iter().find(|comment| comment.id == *id);
            if !named.is_some_and(|comment| row.is(comment)) {
                return Err(format!("comment {id} of {pr} is not that post of {file}"));
            }
            row.confirm(Some(id.clone()));
        } else if !find(forge, &mut rows[at], &mut comments).await? {
            // The answer allows the send after the one it was asked about.
            return Ok(if sent == rows[at].sends {
                let ended = send(forge, &to.dir, &mut rows, at).await;
                if ended.is_err() && rows[at].state == State::Unknown {
                    Err(rows[at].pending())
                } else {
                    ended
                }
            } else if rows[at].state == State::Refused {
                Err(Unposted::Failed(format!(
                    "{file} was refused: post it again"
                )))
            } else {
                Err(rows[at].pending())
            });
        }
        save(&to.dir, file, &rows)?;
        Ok(Ok(Confirmed::There))
    })?;
    // The next question is there before this one goes, so the step stays held.
    let outcome = match ended {
        Ok(Confirmed::Posted) => Outcome::ok(vec![format!("posted {pr} {file}")]),
        Ok(_) => Outcome::ok(vec![format!("there {pr} {file}")]),
        Err(Unposted::Pending(next)) => {
            let next = ask_once(&run, &waiting.holds, &next)?;
            let line = format!("pending {pr} {file} asked {next}");
            Outcome::with_code(vec![line], UNCONFIRMED_EXIT)
        }
        Err(Unposted::Failed(why)) => {
            let line = format!("unposted {pr} {file} {why}");
            Outcome::with_code(vec![line], UNCONFIRMED_EXIT)
        }
    };
    settle_two(&run, question, None, None, &Pace::real())?;
    Ok(outcome)
}
