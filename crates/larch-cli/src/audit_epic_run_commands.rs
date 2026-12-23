//! `larch audit-epic-run`: the deterministic half of `/audit-epic-run`
//! (#9213).
//!
//! `start` resolves the audited epic, checks that its forge can read it,
//! claims a run directory of the audit's own, and records there what every
//! later verb needs. It writes nothing to the forge and nothing outside that
//! directory. `decisions` reads what the operator decided on earlier audits
//! from where this one would be filed. The run directory and its `run.tsv` are
//! [`larch_core::audit_epic_run`]'s.
//!
//! `read` turns the epic's records into the run directory's tables, once, and
//! `rounds` copies one step's round files there (#9216). `figures` computes
//! what a proposal may quote from those tables, and calls no forge (#9221).
//! `file` alone writes to the forge: the voted list and its link (#9240).
//! `check` checks a proposal against those figures and the evidence (#9235).
//! `panel` makes one reviewer's call, a review (#9237) or a round's vote.
//! `thread` checks the merged list and writes a round's thread (#9238), and
//! `tally` counts the round (#9239).

#[cfg(test)]
pub mod audited;
mod file;
mod panel;
mod tally;
mod thread;
mod transcripts;

use crate::implement_epic_commands::{
    Outcome, Verb,
    binding::{EpicRefusal, Pace, epic_host, resolve_epic_argument, with_forge, with_github_forge},
    bindings, emit, id_suffix,
    version::Identity,
    watching::price_table,
    write_atomic,
};
use clap::{Args, Subcommand};
use larch_core::{
    audit_epic_run::{
        Claim, RUN_FILE, RunFacts,
        decisions::{self, DECISIONS_FILE},
        destination,
        figures::{self, CELLS_FILE, FIGURES_FILE, run::Run},
        proposal::{self, Known},
        read::{
            ACCOUNTS_FILE, EVIDENCE_FILE, Records, SESSIONS_DIR, SESSIONS_FILE, STATE_TEXT,
            TIMELINE_FILE,
            body::{read_body, recorded_protocol},
            evidence::round_id,
            forge_part::{self, ForgePart},
            rounds::{choose, step_protocol},
            skill_part::{self, SkillPart},
        },
        read_run, settings,
    },
    forge::{EpicRef, Forge},
    implement_epic::{
        blocks,
        cost::prices::PriceTable,
        forge::{AccessTier, Account, Comment, FailureKind, ForgeKind, RunForge, is_github_login},
        is_token,
        lift::create,
        records::marked_name,
        rounds::{is_round_file_name, parse_comment},
        settings::{Settings, driver_context_setting, prices_setting},
        table::{one_line, project_of},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
};
use tempfile::NamedTempFile;

/// The `audit-epic-run` verbs.
#[derive(Subcommand)]
pub enum AuditEpicRunCommand {
    /// Resolve the audited epic and claim this audit's run directory.
    Start(StartArgs),
    /// Read the epic's records into the run directory's tables.
    Read(ReadArgs),
    /// Copy one step's round files into the run directory.
    Rounds(RoundsArgs),
    /// Read the operator's decisions on earlier audits into `decisions.md`.
    Decisions(DecisionsArgs),
    /// File the voted list with the operator's decisions, and link it.
    File(file::FileArgs),
    /// Compute the figures a proposal may quote from the tables `read` wrote.
    Figures(FiguresArgs),
    /// Check a proposal against the run directory's figures and evidence.
    Check(CheckArgs),
    /// Call one reviewer of the audit's panel.
    Panel(panel::PanelArgs),
    /// Check the merged list and write the thread of one round of the vote.
    Thread(thread::ThreadArgs),
    /// Count one round of the vote and write what it decided.
    Tally(tally::TallyArgs),
}

/// Exit code of `check` when the proposal breaks a rule.
const EXIT_INVALID_PROPOSALS: u8 = 2;

#[derive(Args)]
pub struct CheckArgs {
    /// The run directory, after `figures`.
    #[arg(long)]
    pub run: PathBuf,
    /// The proposal, written from the skill's `proposal-template.md`.
    #[arg(long)]
    pub proposal: PathBuf,
}

#[derive(Args)]
pub struct DecisionsArgs {
    /// The run directory `start` claimed.
    #[arg(long)]
    pub run: PathBuf,
    /// How many audit items with a counted section to read, newest first.
    #[arg(long, default_value_t = decisions::DEFAULT_COUNT.to_string())]
    pub count: String,
}

#[derive(Args)]
pub struct StartArgs {
    /// The epic: `owner/repo#N`, `group&N`, a URL of either, or a bare `N`,
    /// `#N` or `&N` resolved by `[larch-epics]` in `tools-config.toml`.
    #[arg(long)]
    pub epic: String,
    /// An existing directory, the session's: the run directory goes under it.
    #[arg(long)]
    pub scratch: PathBuf,
    /// Record that this audit files nothing.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args)]
pub struct ReadArgs {
    /// The run directory `start` printed.
    #[arg(long)]
    pub run: PathBuf,
}

#[derive(Args)]
pub struct RoundsArgs {
    /// The run directory, after `read`.
    #[arg(long)]
    pub run: PathBuf,
    /// The step whose PRs hold the round files.
    #[arg(long)]
    pub step: String,
}

#[derive(Args)]
pub struct FiguresArgs {
    /// The run directory, after `read`.
    #[arg(long)]
    pub run: PathBuf,
    /// Compute every table from these sessions alone, comma-separated.
    #[arg(long, value_name = "KEY[,KEY...]")]
    pub session: Option<String>,
    /// Another epic's audit run directory, to set its sessions beside these.
    #[arg(long, value_name = "DIR")]
    pub beside: Option<PathBuf>,
    /// Print the path of the written `figures.md` alone, not its text.
    #[arg(long)]
    pub path: bool,
}

const FIGURES_USAGE: &str = "usage: larch audit-epic-run figures --run <dir> [--session <key>[,<key>...]] [--beside <other run directory>] [--path]";
const THREAD_USAGE: &str = "usage: larch audit-epic-run thread --run <dir> --round <k>";
const TALLY_USAGE: &str = "usage: larch audit-epic-run tally --run <dir> --round <k>";

/// The line that refuses a command line of `figures`, `thread` or `tally` clap
/// could not read, for exit 1 like their other refusals; `None` for any other
/// command, and for `--help`. `args` is the whole command line.
pub fn usage_refusal(args: &[OsString], error: &clap::Error) -> Option<String> {
    if args.get(1)? != "audit-epic-run" {
        return None;
    }
    let usage = match args.get(2)?.to_str()? {
        "figures" => FIGURES_USAGE,
        "thread" => THREAD_USAGE,
        "tally" => TALLY_USAGE,
        _ => return None,
    };
    error.use_stderr().then(|| {
        let text = error.to_string();
        let why = text.lines().next().unwrap_or_default();
        format!(
            "refused {}: {usage}",
            why.trim_start_matches("error: ").trim_end_matches(':')
        )
    })
}

/// Dispatch one verb: lines on stdout; a refusal as `refused <why>` on stderr
/// with exit 1.
pub fn run(command: AuditEpicRunCommand) -> ExitCode {
    emit(match command {
        AuditEpicRunCommand::Start(args) => start(&args, id_suffix),
        AuditEpicRunCommand::Read(args) => read(&args, |name| env::var(name).ok()),
        AuditEpicRunCommand::Rounds(args) => rounds(&args),
        AuditEpicRunCommand::Decisions(args) => read_decisions(&args, |name| env::var(name).ok()),
        AuditEpicRunCommand::File(args) => file::file(&args),
        AuditEpicRunCommand::Panel(args) => panel::panel(&args),
        AuditEpicRunCommand::Thread(args) => thread::thread(&args, &mut io::stderr()),
        AuditEpicRunCommand::Tally(args) => {
            tally::tally(&args, |name| env::var(name).ok(), &mut io::stderr())
        }
        AuditEpicRunCommand::Figures(args) => {
            let lookup = |name: &str| env::var(name).ok();
            // Only the settings the figures use, so no other one refuses them.
            price_table(&Settings {
                prices: prices_setting(lookup),
                ..Settings::default()
            })
            .and_then(|prices| write_figures(&args, lookup, &prices, stage))
        }
        AuditEpicRunCommand::Check(args) => check(&args),
    })
}

fn not_a_reference(text: &str) -> String {
    format!(
        "'{}' is not an epic reference: want owner/repo#N, group&N, an epic's URL, or N, #N, &N",
        one_line(text)
    )
}

/// The scratch directory as an absolute path one output line can hold.
fn scratch_dir(scratch: &Path) -> Result<PathBuf, String> {
    let absolute =
        std::path::absolute(scratch).map_err(|error| format!("{}: {error}", scratch.display()))?;
    if !absolute.is_dir() {
        return Err(format!("{} is not a directory", absolute.display()));
    }
    if absolute
        .to_str()
        .is_none_or(|text| text.contains(char::is_control))
    {
        return Err(format!(
            "{} holds a character no output line can hold",
            absolute.display()
        ));
    }
    Ok(absolute)
}

/// `start`, drawing the audit id's suffix from `suffix`.
pub fn start(args: &StartArgs, suffix: impl FnMut() -> u16) -> Verb {
    let scratch = scratch_dir(&args.scratch)?;
    let (mut epic, homes) = resolve_epic_argument(&args.epic).map_err(|refusal| match refusal {
        EpicRefusal::NotAReference(_) => not_a_reference(&args.epic),
        EpicRefusal::Rule(why) => why,
    })?;
    // A bare `012` resolves to `acme/widgets#012`, which is `acme/widgets#12`:
    // the directory records one name.
    if epic.contains('#') {
        epic = EpicRef::parse(&epic, &Forge::GitHub)
            .map_err(|_| not_a_reference(&args.epic))?
            .to_string();
    }
    let (view, forge, started) = with_forge(&epic, async |forge, pace| {
        let view = forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        Ok((view, forge.kind(), pace.now()))
    })?;
    let host = epic_host(&epic)?;
    let destination = destination(forge, &host, &homes)?;
    let claim = Claim::take(&scratch, &epic, started, suffix)?;
    let facts = RunFacts {
        audit: claim.audit.clone(),
        epic,
        forge,
        host,
        open: view.open,
        url: view.url,
        title: view.title,
        started,
        larch: Identity::running().version,
        dry_run: args.dry_run,
        destination,
        read: None,
    };
    if let Err(why) = write_atomic(&claim.dir.join(RUN_FILE), &facts.render()) {
        claim.release();
        return Err(why);
    }
    let mut lines = vec![
        format!("run {}", claim.dir.display()),
        format!("audit {}", facts.audit),
        format!(
            "epic {} {} {}",
            facts.epic,
            facts.forge.as_str(),
            facts.state()
        ),
        format!(
            "destination {}",
            facts.destination.place.as_deref().unwrap_or("none")
        ),
    ];
    if let Some(key) = &facts.destination.key {
        lines.push(format!("set {key}"));
    }
    Ok(Outcome::ok(lines))
}

/// Run `operation` on the forge the audit started on.
///
/// The binding resolves a GitLab host from the checkout it runs in, and
/// another host may hold an epic of the same reference.
///
/// # Errors
/// Refuses a checkout bound to another forge or host, before any read.
fn with_recorded_forge<T>(
    facts: &RunFacts,
    operation: impl AsyncFnOnce(&dyn RunForge, &Pace) -> Result<T, String>,
) -> Result<T, String> {
    let other = |found: &str| {
        format!(
            "the audit started on {}, but this checkout reads {found}: run this from a checkout of {}",
            facts.host, facts.host
        )
    };
    let host = epic_host(&facts.epic)?;
    if host != facts.host {
        return Err(other(&host));
    }
    with_forge(&facts.epic, async |forge, pace| {
        if forge.kind() != facts.forge {
            return Err(other(forge.kind().as_str()));
        }
        operation(forge, pace).await
    })
}

/// Trust a comment that `counts` on GitHub only when its author can write to
/// the repository of `target`.
///
/// The forge's `trusted` there is the author's association, and an
/// organization member or a collaborator may have read access alone. An
/// author with no login, or one the repository doesn't know, is no writer.
/// GitLab's `trusted` is already the run account's or a member's access. A
/// comment that doesn't count keeps the association: nothing here trusts it,
/// an overflow part included, whose hash alone is its trust.
///
/// # Errors
/// Refuses when a permission can't be read: the figures would silently lack
/// the author's comments.
async fn check_writers(
    forge: &dyn RunForge,
    target: &str,
    comments: &mut [Comment],
    counts: impl Fn(&Comment) -> bool + Send + Sync,
) -> Result<(), String> {
    if forge.kind() != ForgeKind::GitHub {
        return Ok(());
    }
    let project = project_of(target).ok_or_else(|| format!("`{target}` names no repository"))?;
    let mut checked: BTreeMap<String, bool> = BTreeMap::new();
    for comment in comments
        .iter_mut()
        .filter(|comment| comment.trusted && counts(comment))
    {
        let known = checked.get(&comment.author).copied();
        comment.trusted = if let Some(writes) = known {
            writes
        } else if !is_github_login(&comment.author) {
            false
        } else {
            let account = Account {
                id: comment.author_id.clone(),
                login: comment.author.clone(),
            };
            let writes = match forge.access_level(project, &account).await {
                Ok(tier) => tier >= AccessTier::Write,
                Err(error) if error.kind == FailureKind::NotFound => false,
                Err(error) => {
                    return Err(format!(
                        "{}'s access to {project} can't be read: {error}",
                        comment.author
                    ));
                }
            };
            checked.insert(comment.author.clone(), writes);
            writes
        };
    }
    Ok(())
}

/// `read`: the epic's records as the run directory's tables, with what the
/// forge says became of them and how the skill changed since, reading its
/// settings through `lookup`.
pub fn read(args: &ReadArgs, lookup: impl Fn(&str) -> Option<String>) -> Verb {
    let upstream = settings::read(
        &lookup,
        skill_part::UPSTREAM_SETTING,
        skill_part::DEFAULT_UPSTREAM.to_owned(),
        "owner/repo",
        skill_part::upstream,
    )?;
    let pages = settings::read(
        &lookup,
        forge_part::PAGES_SETTING,
        forge_part::DEFAULT_PAGES,
        "a whole number above 0",
        decisions::above_zero,
    )?;
    let mut facts = read_run(&args.run)?;
    let sessions = args.run.join(SESSIONS_DIR);
    let taken = || {
        format!(
            "{} was read already: start another audit to read the epic again",
            args.run.display()
        )
    };
    if sessions.symlink_metadata().is_ok() {
        return Err(taken());
    }
    let limit = driver_context_setting(bindings::env)?;
    let epic = &facts.epic;
    let (view, mut records, part, now) = with_recorded_forge(&facts, async |forge, pace| {
        let view = forge
            .read_epic(epic)
            .await
            .map_err(|error| error.to_string())?;
        let body = read_body(forge, epic, &view.body).await?;
        let mut comments = forge
            .comments(epic)
            .await
            .map_err(|error| error.to_string())?;
        check_writers(forge, epic, &mut comments, |comment| {
            marked_name(&comment.body).is_some()
        })
        .await?;
        // When the epic was read: the forge part may pause long after it.
        let now = pace.now();
        let records = Records::read(body, &comments);
        let part = ForgePart::ask(forge, &facts.host, &records, pages, async |seconds| {
            pace.sleep(seconds).await;
        })
        .await;
        Ok((view, records, part, now))
    })?;
    records.read_transcripts(epic, limit, |session| transcripts::find(session, epic));
    // larch ships from GitHub, whatever the audited epic's forge is. Without a
    // login there the part is unknown, and the other tables stand.
    let skill = with_github_forge(async |forge, pace| {
        let pause = async |seconds| pace.sleep(seconds).await;
        Ok(SkillPart::ask(forge, &facts, &upstream, &records, pages, pause).await)
    })
    .unwrap_or_else(|_| SkillPart::unread(&records));
    // The exclusive create claims the directory for this read alone.
    fs::create_dir(&sessions).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => taken(),
        _ => format!("{}: {error}", sessions.display()),
    })?;
    for (path, text) in records.files(&part, &skill) {
        write_atomic(&args.run.join(path), &text)?;
    }
    facts.read = Some(now);
    write_atomic(&args.run.join(RUN_FILE), &facts.render())?;
    let mut lines = vec![format!(
        "epic {} {} {}",
        facts.epic,
        facts.forge.as_str(),
        if view.open { "open" } else { "closed" }
    )];
    lines.extend(records.counts());
    lines.extend(part.counts());
    lines.push(skill.count());
    lines.push(format!(
        "evidence {}",
        args.run.join(EVIDENCE_FILE).display()
    ));
    lines.push(records.verdict().to_owned());
    Ok(Outcome::ok(lines))
}

/// `rounds`: one step's round files, from its PRs.
pub fn rounds(args: &RoundsArgs) -> Verb {
    let step = &args.step;
    if !is_token(step) {
        return Err(format!("`{}` is not a step name", one_line(step)));
    }
    let facts = read_run(&args.run)?;
    let table = |name: &str| {
        let path = args.run.join(name);
        fs::read_to_string(&path).map_err(|error| {
            format!(
                "{}: {error}: run larch audit-epic-run read first, on an epic whose state it can read",
                path.display()
            )
        })
    };
    let state = table(STATE_TEXT)?;
    let recorded = recorded_protocol(&state)?;
    let prs = blocks::parse_state_for(&state, recorded)?
        .table
        .get(step)
        .map(|row| row.mr.clone())
        .filter(|prs| !prs.is_empty())
        .ok_or_else(|| format!("step `{step}` has no PR"))?;
    let protocol = step_protocol(
        step,
        &table(SESSIONS_FILE)?,
        &table(TIMELINE_FILE)?,
        recorded,
    );
    let read = if protocol == 2 { &prs[..] } else { &prs[..1] };
    let comments = with_recorded_forge(&facts, async |forge, _| {
        let mut comments = Vec::new();
        for pr in read {
            let mut posted = forge
                .comments(pr)
                .await
                .map_err(|error| format!("{pr}: {error}"))?;
            // A protocol-2 step's authors are checked against `accounts.tsv`,
            // which holds writers alone.
            if protocol != 2 {
                check_writers(forge, pr, &mut posted, |comment| {
                    parse_comment(step, &comment.body).is_some()
                })
                .await?;
            }
            comments.extend(posted);
        }
        Ok(comments)
    })?;
    let accounts = table(ACCOUNTS_FILE)?;
    let accounts: Vec<&str> = accounts.lines().skip(1).collect();
    let dir = args.run.join("rounds").join(step);
    let mut chosen = choose(step, protocol, comments, &accounts);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut lines = Vec::new();
    for file in &chosen.files {
        let path = dir.join(&file.name);
        // An exclusive create: a file there, or one another call makes at the
        // same time, is kept.
        if create(&path, &file.content)? {
            lines.push(format!(
                "round {} {}",
                round_id(step, &file.name),
                path.display()
            ));
        } else {
            chosen.ignored.push(format!(
                "{} comment {}: the run directory has the file already",
                file.name, file.comment
            ));
        }
    }
    lines.extend(
        chosen
            .ignored
            .iter()
            .map(|why| format!("ignored {}", one_line(why))),
    );
    Ok(Outcome::ok(lines))
}

/// `figures`: the run directory's figures, as `figures.md` and a line a cell
/// in `figures.tsv`, its lines priced by `prices` and each file staged
/// through `stage`. The session agent's context limit is read through
/// `lookup`.
pub fn write_figures(
    args: &FiguresArgs,
    lookup: impl Fn(&str) -> Option<String>,
    prices: &PriceTable,
    mut stage: impl FnMut(&Path, &str) -> Result<NamedTempFile, String>,
) -> Verb {
    let dir = std::path::absolute(&args.run)
        .map_err(|error| format!("{}: {error}", args.run.display()))?;
    let driver_context = driver_context_setting(lookup)?;
    let mut run = Run::load(&dir)?;
    let beside = args
        .beside
        .as_deref()
        .map(Run::load)
        .transpose()
        .map_err(|why| format!("--beside is no audit run: {why}"))?;
    if let Some(keys) = &args.session {
        run = run.select(keys)?;
    }
    let files = [dir.join(FIGURES_FILE), dir.join(CELLS_FILE)];
    if let Some(file) = files.iter().find(|file| file.is_dir()) {
        return Err(format!("{} is a directory", file.display()));
    }
    let (text, cells) = figures::render(&run, beside.as_ref(), driver_context, prices);
    // Both are staged before either is replaced, so that a failed write can't
    // leave new figures beside old cells.
    let staged = [stage(&dir, &text)?, stage(&dir, &cells)?];
    for (temporary, file) in staged.into_iter().zip(&files) {
        temporary
            .persist(file)
            .map_err(|error| format!("cannot publish {}: {error}", file.display()))?;
    }
    Ok(Outcome::ok(vec![if args.path {
        files[0].display().to_string()
    } else {
        text.trim_end().to_owned()
    }]))
}

/// `text` in a new temporary file of `dir`, to be renamed into place.
fn stage(dir: &Path, text: &str) -> Result<NamedTempFile, String> {
    let failed = |error: io::Error| format!("cannot write in {}: {error}", dir.display());
    let mut file = NamedTempFile::new_in(dir).map_err(failed)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    Ok(file)
}

/// The id of every round file `rounds` copied into the run directory `dir`: an
/// entry that `rounds` could not have written is none.
fn round_ids(dir: &Path) -> BTreeSet<String> {
    let mut known = BTreeSet::new();
    if let Ok(steps) = fs::read_dir(dir.join("rounds")) {
        for step in steps.filter_map(Result::ok) {
            let step_name = step.file_name().to_string_lossy().into_owned();
            if !is_token(&step_name) {
                continue;
            }
            for file in fs::read_dir(step.path()).into_iter().flatten().flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                if is_round_file_name(&name) && file.file_type().is_ok_and(|kind| kind.is_file()) {
                    known.insert(round_id(&step_name, &name));
                }
            }
        }
    }
    known
}

/// `check`: every fault of the proposal, from the run directory's files alone.
pub fn check(args: &CheckArgs) -> Verb {
    let read = |path: &Path, verb: &str| {
        fs::read_to_string(path).map_err(|error| {
            let first = if verb.is_empty() || error.kind() != io::ErrorKind::NotFound {
                String::new()
            } else {
                format!(": run larch audit-epic-run {verb} first")
            };
            format!("{}: {error}{first}", path.display())
        })
    };
    let facts = read_run(&args.run)?;
    let evidence = read(&args.run.join(EVIDENCE_FILE), "read")?;
    let cells = read(&args.run.join(CELLS_FILE), "figures")?;
    let page = args.run.join(FIGURES_FILE);
    let page = if page.exists() {
        read(&page, "")?
    } else {
        String::new()
    };
    let known = Known::read(&facts.epic, &evidence, &cells, &page, round_ids(&args.run))?;
    let text = read(&args.proposal, "")?;
    Ok(match proposal::check(&text, &known) {
        Ok(count) => Outcome::ok(vec![format!("changes {count}"), "check ok".to_owned()]),
        Err(faults) => {
            let faults = faults
                .iter()
                .map(|fault| format!("fault {}", one_line(fault)));
            Outcome::with_code(
                std::iter::once("check invalid".to_owned())
                    .chain(faults)
                    .collect(),
                EXIT_INVALID_PROPOSALS,
            )
        }
    })
}

/// `decisions`, reading its setting through `lookup`.
pub fn read_decisions(args: &DecisionsArgs, lookup: impl Fn(&str) -> Option<String>) -> Verb {
    let count =
        decisions::above_zero(&args.count).ok_or("--count must be a whole number above 0")?;
    let pages = settings::read(
        lookup,
        decisions::PAGES_SETTING,
        decisions::DEFAULT_PAGES,
        "a whole number above 0",
        decisions::above_zero,
    )?;
    let facts = read_run(&args.run)?;
    let file = args.run.join(DECISIONS_FILE);
    // A refused read must not leave an earlier one's file behind.
    if let Err(error) = fs::remove_file(&file)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(format!("{}: {error}", file.display()));
    }
    let Some(place) = facts.destination.place else {
        let key = facts.destination.key.unwrap_or_default();
        write_atomic(&file, &decisions::render_none(facts.forge.as_str(), &key))?;
        return Ok(decision_lines(&file, &[], 0, "none"));
    };
    let host = epic_host(&facts.epic)?;
    if host != facts.host {
        return Err(format!(
            "this checkout's forge is {host}, not the audit's {}",
            facts.host
        ));
    }
    let read = with_forge(&facts.epic, async |forge, _| {
        decisions::collect(forge, &place, count, pages).await
    })?;
    write_atomic(&file, &read.render())?;
    let items = read
        .items
        .iter()
        .map(|(item, _)| item.reference.as_str())
        .collect::<Vec<_>>();
    Ok(decision_lines(
        &file,
        &items,
        read.not_counted.len(),
        &place,
    ))
}

fn decision_lines(file: &Path, items: &[&str], not_counted: usize, destination: &str) -> Outcome {
    let named = if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(" ")
    };
    Outcome::ok(vec![
        format!("wrote {}", file.display()),
        format!("audits {}: {named}", items.len()),
        format!("not-counted {not_counted}"),
        format!("destination {destination}"),
    ])
}

#[cfg(test)]
mod across_tests;
#[cfg(test)]
mod check_tests;
#[cfg(test)]
mod figures_against_tests;
#[cfg(test)]
mod figures_anomalies_tests;
#[cfg(test)]
mod figures_context_tests;
#[cfg(test)]
mod figures_cost_tests;
#[cfg(test)]
mod figures_driver_tests;
#[cfg(test)]
mod figures_landings_tests;
#[cfg(test)]
mod figures_owners_tests;
#[cfg(test)]
mod figures_reviewers_tests;
#[cfg(test)]
mod figures_skill_steps_tests;
#[cfg(test)]
mod figures_steps_tests;
#[cfg(test)]
mod figures_tests;
#[cfg(test)]
mod figures_timelines_tests;
#[cfg(test)]
mod figures_transcripts_tests;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod read_tests;
#[cfg(test)]
mod recorded_tests;
#[cfg(test)]
mod skill_tests;
#[cfg(test)]
mod tally_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod thread_tests;
#[cfg(all(test, unix))]
mod whole_audit_tests;

#[cfg(test)]
mod decisions_tests;
