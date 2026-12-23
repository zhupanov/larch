//! `larch audit-epic-run file` (#9240): file the voted list where `start`
//! resolved, with the operator's decisions, and link it from the epic.
//!
//! Neither forge has a conditional write. So each write's intent is recorded
//! before it is sent, and a rerun that finds an intent with no result looks
//! for the write's marker on the forge before it sends again. A lock on the
//! run directory keeps two calls from both finding no marker.

use super::with_recorded_forge;
use crate::implement_epic_commands::{Outcome, Verb, write_atomic};
use clap::Args;
use larch_core::{
    audit_epic_run::{
        RUN_FILE, RunFacts,
        filing::{
            FILING_DIR, Intent, Write, body, check_size, comment_url, dispositions, is_marked,
            items_titled, link, title, voted_items,
        },
        read_run,
        vote::VOTED_FILE,
    },
    implement_epic::{
        forge::{AccessTier, RunForge},
        read_optional,
        table::one_line,
        utc_seconds,
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct FileArgs {
    /// The run directory `start` claimed, after the vote.
    #[arg(long)]
    pub run: PathBuf,
    /// The proposal to file.
    #[arg(long)]
    pub proposal: PathBuf,
    /// The operator's decision on each item of the voted list.
    #[arg(long)]
    pub dispositions: PathBuf,
}

/// What the forge confirmed of one write: the item, or what was commented on,
/// and the page of the item or the comment.
struct Done {
    reference: String,
    url: String,
}

/// Why a filing stopped.
enum Stop {
    /// Before this call could have written anything.
    Refused(String),
    /// At a write whose intent stays for the next call.
    Failed(Write, String),
}

/// One audit's filing.
struct Filing<'a> {
    facts: &'a RunFacts,
    /// Where the item goes.
    place: &'a str,
    dir: PathBuf,
}

/// `file`: at most two writes, the item or a comment on the open one of its
/// title, then the link on the audited epic.
pub fn file(args: &FileArgs) -> Verb {
    let facts = read_run(&args.run)?;
    if facts.epic.is_empty() {
        return Err(format!(
            "{} names no epic",
            args.run.join(RUN_FILE).display()
        ));
    }
    if facts.dry_run {
        return Err("the audit is a dry run, which files nothing".to_owned());
    }
    let Some(place) = facts.destination.place.as_deref() else {
        return Err(format!(
            "no destination for {}: set {}",
            facts.forge.as_str(),
            facts.destination.key.as_deref().unwrap_or_default()
        ));
    };
    let proposal = text(&args.proposal)?;
    if proposal.trim().is_empty() {
        return Err(format!("{} is empty", args.proposal.display()));
    }
    let voted = text(&args.run.join(VOTED_FILE))?;
    let decisions = dispositions(&text(&args.dispositions)?, &voted_items(&voted)?)
        .map_err(|why| format!("{}: {why}", args.dispositions.display()))?;
    let filing = Filing {
        facts: &facts,
        place,
        dir: args.run.join(FILING_DIR),
    };
    let _held = hold(&args.run)?;
    let mut lines = Vec::new();
    let mut filed = filing.filed()?;
    if let Some((write, done)) = &filed {
        lines.push(line(*write, done));
        if let Some(done) = filing.done(Write::Link)? {
            lines.push(line(Write::Link, &done));
            return Ok(Outcome::ok(lines));
        }
    }
    // Each intent is checked before any write, the link's included.
    for write in [Write::Item, Write::Comment, Write::Link] {
        filing.intent(write)?;
    }
    let stop = with_recorded_forge(&facts, async |forge, pace| {
        filing.check_access(forge).await?;
        if filed.is_none() {
            let date = &utc_seconds(pace.now())[..10];
            let text = body(&facts, &proposal, &voted, &decisions, date)?;
            match filing.file(forge, &text).await {
                Ok((write, done)) => {
                    lines.push(line(write, &done));
                    filed = Some((write, done));
                }
                Err(stop) => return Ok(Some(stop)),
            }
        }
        let Some((_, done)) = &filed else {
            return Ok(None);
        };
        Ok(match filing.link(forge, done).await {
            Ok(done) => {
                lines.push(line(Write::Link, &done));
                None
            }
            Err(why) => Some(Stop::Failed(Write::Link, why)),
        })
    })?;
    match stop {
        None => Ok(Outcome::ok(lines)),
        Some(Stop::Refused(why)) => Err(why),
        Some(Stop::Failed(write, why)) => {
            lines.push(format!("failed {} {}", write.name(), one_line(&why)));
            Ok(Outcome::with_code(lines, 1))
        }
    }
}

/// One output line.
fn line(write: Write, done: &Done) -> String {
    let what = match write {
        Write::Item => "filed",
        Write::Comment => "commented",
        Write::Link => "linked",
    };
    format!("{what}\t{}\t{}", done.reference, done.url)
}

/// The run directory's lock. Dropping it unlocks: closing the file alone would
/// leave the lock with a child process forked while it was open.
struct Held(fs::File);

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Hold the run directory's filing until the lock returned is dropped, or
/// this process ends.
fn hold(run: &Path) -> Result<Held, String> {
    let held = fs::File::open(run).map_err(|error| format!("{}: {error}", run.display()))?;
    match held.try_lock() {
        Ok(()) => Ok(Held(held)),
        Err(fs::TryLockError::WouldBlock) => Err(format!(
            "another `file` of {} is at work: run this again once it ends",
            run.display()
        )),
        Err(fs::TryLockError::Error(error)) => Err(format!("{}: {error}", run.display())),
    }
}

fn text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

impl Filing<'_> {
    fn path(&self, write: Write, kind: &str) -> PathBuf {
        self.dir.join(format!("{}.{kind}", write.name()))
    }

    /// What the forge confirmed of `write`, if it did.
    fn done(&self, write: Write) -> Result<Option<Done>, String> {
        let path = self.path(write, "done");
        read_optional(&path)?
            .map(|text| {
                text.trim_end()
                    .split_once('\t')
                    .map(|(reference, url)| Done {
                        reference: reference.to_owned(),
                        url: url.to_owned(),
                    })
                    .ok_or_else(|| format!("{} is malformed", path.display()))
            })
            .transpose()
    }

    /// The first write, when the forge confirmed it.
    fn filed(&self) -> Result<Option<(Write, Done)>, String> {
        for write in [Write::Item, Write::Comment] {
            if let Some(done) = self.done(write)? {
                return Ok(Some((write, done)));
            }
        }
        Ok(None)
    }

    fn intent(&self, write: Write) -> Result<Option<Intent>, String> {
        let path = self.path(write, "intent");
        read_optional(&path)?
            .map(|text| {
                Intent::parse(write, &text, self.facts, self.place)
                    .map_err(|why| format!("{} {why}", path.display()))
            })
            .transpose()
    }

    fn record(&self, write: Write, reference: String, url: String) -> Result<Done, String> {
        let done = Done { reference, url };
        write_atomic(
            &self.path(write, "done"),
            &format!("{}\t{}\n", done.reference, done.url),
        )?;
        Ok(done)
    }

    /// Refuse an account whose decisions no later audit would count.
    async fn check_access(&self, forge: &dyn RunForge) -> Result<(), String> {
        let account = forge
            .current_user()
            .await
            .map_err(|error| format!("the account can't be read: {error}"))?;
        let tier = forge
            .destination_access(self.place, &account)
            .await
            .map_err(|error| {
                format!(
                    "{}'s access to {} can't be read: {error}",
                    account.login, self.place
                )
            })?;
        if tier < AccessTier::Write {
            return Err(format!(
                "{} has no write access in {}, so no later audit would count its decisions",
                account.login, self.place
            ));
        }
        Ok(())
    }

    /// The first write: a new item, or a comment on the open one with the
    /// lowest number. The choice is the intent's once there is one, so a
    /// rerun never comments on the item it made.
    async fn file(&self, forge: &dyn RunForge, body: &str) -> Result<(Write, Done), Stop> {
        let mut recorded = None;
        for write in [Write::Item, Write::Comment] {
            recorded = recorded.or(self.intent(write).map_err(Stop::Refused)?);
        }
        let title = title(&self.facts.epic);
        let (intent, asked) = if let Some(intent) = recorded {
            (intent, true)
        } else {
            let open = items_titled(forge, self.place, &title)
                .await
                .map_err(|error| Stop::Refused(error.to_string()))?
                .into_iter()
                .find(|item| item.open);
            let intent = open.map_or_else(
                || Intent {
                    write: Write::Item,
                    target: self.place.to_owned(),
                    url: "-".to_owned(),
                },
                |item| Intent {
                    write: Write::Comment,
                    target: item.reference,
                    url: item.url,
                },
            );
            (intent, false)
        };
        let write = intent.write;
        let text = format!("{}\n{body}", write.marker(&self.facts.audit));
        check_size(self.facts.forge, &text).map_err(Stop::Refused)?;
        let done = if write == Write::Item {
            self.create(forge, &intent, asked, &title, &text).await
        } else {
            self.comment(forge, &intent, asked, &text).await
        };
        done.map(|done| (write, done))
            .map_err(|why| Stop::Failed(write, why))
    }

    fn begin(&self, intent: &Intent) -> Result<(), String> {
        write_atomic(
            &self.path(intent.write, "intent"),
            &intent.render(self.facts),
        )
    }

    /// Create the item, unless an earlier call `asked` and it is there.
    async fn create(
        &self,
        forge: &dyn RunForge,
        intent: &Intent,
        asked: bool,
        title: &str,
        text: &str,
    ) -> Result<Done, String> {
        if asked {
            let marker = intent.write.marker(&self.facts.audit);
            let made = items_titled(forge, &intent.target, title)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|item| is_marked(&item.body, &marker));
            if let Some(item) = made {
                return self.record(intent.write, item.reference, item.url);
            }
        } else {
            self.begin(intent)?;
        }
        let (reference, url) = forge
            .create_audit_item(&intent.target, title, text)
            .await
            .map_err(|error| error.to_string())?;
        self.record(intent.write, reference, url)
    }

    /// Comment on the intent's target, unless an earlier call `asked` and the
    /// comment is there.
    async fn comment(
        &self,
        forge: &dyn RunForge,
        intent: &Intent,
        asked: bool,
        text: &str,
    ) -> Result<Done, String> {
        let posted = if asked {
            let marker = intent.write.marker(&self.facts.audit);
            forge
                .comments(&intent.target)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|comment| is_marked(&comment.body, &marker))
        } else {
            self.begin(intent)?;
            None
        };
        let id = match posted {
            Some(comment) => comment.id,
            None => forge
                .post_comment(&intent.target, text)
                .await
                .map_err(|error| error.to_string())?,
        };
        self.record(
            intent.write,
            intent.target.clone(),
            comment_url(self.facts.forge, &intent.url, &id),
        )
    }

    /// The link on the audited epic. It is a comment, never a child: a child
    /// issue with no step reads as a plan fault to `/implement-epic`.
    async fn link(&self, forge: &dyn RunForge, filed: &Done) -> Result<Done, String> {
        let recorded = self.intent(Write::Link)?;
        let asked = recorded.is_some();
        let intent = recorded.unwrap_or_else(|| Intent {
            write: Write::Link,
            target: self.facts.epic.clone(),
            url: self.facts.url.clone(),
        });
        let text = link(self.facts, &filed.reference, &filed.url);
        self.comment(forge, &intent, asked, &text).await
    }
}
