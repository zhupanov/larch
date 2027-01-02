//! A round's searches (#9553): every finder at the same time, each in its own
//! conversation, and the repository's rules that each of them reads.

use super::{
    covering::{Cover, Covered, cover, stand_ins},
    driving::{Ended, Ledger, Out, Work, answered, counting},
    keeping::{Keeper, restored},
    settling::{Begin, Launcher, at_once},
};
use crate::implement_epic_commands::review_cli::ReviewClone;
use larch_adapters::{CommitFiles, EntryKind};
use larch_core::{
    GitPath, RepositoryError, RepositoryRead as _, Revision as GitRevision,
    balanced_fence_line_indices,
    implement_epic::{panel_answer::Fault, table::one_line},
    review_engine::{
        call::{CallId, Duty},
        confirmed::{Demands, own},
        conversation::{Launched, Missed, RunsOn},
        division::Division,
        evidence::{AnswerFile, Findings},
        left::Gap,
        panel::{Panel, Reviewer, Right},
        searching::{ARCHITECTURE, Material, Texts, is_architecture, read_answer},
        subject::{Assignment, Party, Place, Revision},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
};

/// What a round's finders are asked.
pub struct Asked<'a> {
    pub keeper: &'a Keeper<'a>,
    pub place: &'a Place,
    /// Each finder with what it is assigned.
    pub finders: &'a [(Party, Assignment)],
    /// Which question of each one's conversation in this round it is, from 1.
    pub part: u32,
    /// How what is searched is divided among those of them that have a part.
    pub division: Option<&'a Division>,
    pub material: &'a Material<'a>,
    pub panel: &'a Panel,
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a (dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
    /// As in [`Cover::takes_part`].
    pub takes_part: &'a [Party],
    /// As in [`Work::holds`].
    pub holds: &'a (dyn Fn(&str) -> Result<bool, String> + Sync),
    /// As in [`Work::ledger`].
    pub ledger: Ledger<'a>,
    /// The launches to count as lost, as in [`Work::lost`].
    pub lost: &'a [Launched],
    /// As in [`Cover::attempts`].
    pub attempts: [u32; 2],
    /// Asked when a stand-in takes over. The caller asks for the first batch: each
    /// reviewer, or its first stand-in where it has no attempts itself.
    pub begin: Option<&'a Begin<'a>>,
    /// What the finder that also checks is asked beside its search.
    pub demands: Option<&'a Demands>,
}

/// How a round's searches ended. Only the first goes on to the two voices. After the
/// others the same command asks again only those that didn't answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Searched {
    Done {
        /// In the order of [`Asked::finders`].
        answers: Vec<Findings>,
        /// The proposers that are out.
        gaps: Vec<Gap>,
        /// Whose work a stand-in did, and why.
        replaced: Vec<Missed>,
    },
    /// As [`Covered::NoReviewer`]: there is no review.
    NoReviewer(Vec<Missed>),
    SignedOut(Party),
    Stopped,
    NotLaunched(String),
    Uncertain(Vec<Launched>),
}

/// How each finder's search ended, in the order of [`Asked::finders`]. An error
/// is what [`cover`] or [`Keeper::answer`] refused.
pub type Ends = Vec<Result<Covered<Findings>, String>>;

/// Have every finder of the round search, all at the same time.
pub fn search(asked: &Asked<'_>, launch: &Launcher<'_>) -> Ends {
    at_once(asked.finders, |finder| one(asked, finder, launch))
}

/// Why nobody of `missed` answered.
pub fn nobody(missed: &[Missed]) -> String {
    let each = missed
        .iter()
        .map(|it| format!("{}: {}", it.call.reviewer, it.why));
    each.collect::<Vec<_>>().join("; ")
}

/// One line for each of `finders`, as its search ended in `ends`: `answered`
/// with the number of findings, `empty`, or `failed` with the reason. The search of a part
/// has its name behind the finder's.
pub fn lines(finders: &[(Party, Assignment)], ends: &Ends) -> Vec<String> {
    let one = |((finder, assignment), end): (
        &(Party, Assignment),
        &Result<Covered<Findings>, String>,
    )| {
        let failed = |why: &str| format!("failed {}", one_line(why));
        let end = match end {
            Err(why) | Ok(Covered::NotLaunched(why)) => failed(why),
            Ok(Covered::Answered { answer, instead_of }) => {
                let found = match answer.findings.len() {
                    0 => "empty".to_owned(),
                    count => format!("answered {count}"),
                };
                let by = answer.call.stands_for.as_ref().map(|_| {
                    let why = instead_of.as_ref().map_or("", |it| it.why.as_str());
                    format!(" by {}: {}", answer.call.reviewer, one_line(why))
                });
                found + by.as_deref().unwrap_or_default()
            }
            Ok(Covered::Gap(gap)) => failed(&gap.why),
            Ok(Covered::NoReviewer(missed)) => failed(&nobody(missed)),
            Ok(Covered::SignedOut(party)) => failed(&format!("{party} has no login")),
            Ok(Covered::Stopped) => failed("it was stopped"),
            Ok(Covered::Uncertain(open)) => failed(&format!("nobody knows whether {open} ran")),
        };
        if *assignment == Assignment::whole() {
            format!("reviewer {finder} {end}")
        } else {
            format!("reviewer {finder} {assignment} {end}")
        }
    };
    finders.iter().zip(ends).map(one).collect()
}

/// What the ends of a round's searches come to together.
///
/// # Errors
/// The first one among them.
pub fn together(ends: Ends) -> Result<Searched, String> {
    let (mut answers, mut gaps, mut replaced) = (Vec::new(), Vec::new(), Vec::new());
    let mut uncertain = Vec::new();
    let mut halted = None;
    for end in ends {
        let other = match end? {
            Covered::Answered { answer, instead_of } => {
                answers.push(answer);
                replaced.extend(instead_of);
                continue;
            }
            Covered::Gap(gap) => {
                gaps.push(gap);
                continue;
            }
            Covered::Uncertain(open) => {
                uncertain.push(*open);
                continue;
            }
            Covered::NoReviewer(missed) => Searched::NoReviewer(missed),
            Covered::SignedOut(party) => Searched::SignedOut(party),
            Covered::Stopped => Searched::Stopped,
            Covered::NotLaunched(why) => Searched::NotLaunched(why),
        };
        // What others can end is told before an outage, which is waited for.
        halted = halted
            .filter(|it| !matches!(it, Searched::NoReviewer(_)))
            .or(Some(other));
    }
    Ok(if !uncertain.is_empty() {
        Searched::Uncertain(uncertain)
    } else if let Some(halted) = halted {
        halted
    } else {
        Searched::Done {
            answers,
            gaps,
            replaced,
        }
    })
}

/// The first attempt of `finder` at the question `part` of its search in the round
/// `place`.
pub fn first_call(place: &Place, finder: &Party, assignment: &Assignment, part: u32) -> CallId {
    CallId {
        place: place.clone(),
        reviewer: finder.clone(),
        stands_for: None,
        assignment: assignment.clone(),
        duty: Duty::Search,
        part,
        attempt: 1,
    }
}

/// What a search about `revisions` is bound to.
///
/// # Errors
/// They can't be written.
pub fn bound(revisions: &[Revision]) -> Result<String, String> {
    serde_json::to_string_pretty(revisions).map_err(|error| error.to_string())
}

/// Have one finder search.
///
/// # Errors
/// What [`cover`] or [`Keeper::answer`] refuses.
pub fn one(
    asked: &Asked<'_>,
    (finder, assignment): &(Party, Assignment),
    launch: &Launcher<'_>,
) -> Result<Covered<Findings>, String> {
    let call = first_call(asked.place, finder, assignment, asked.part);
    let dir = asked.keeper.conversation(finder, assignment);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let before = before(asked, &call)?;
    let revisions = asked.material.revisions;
    let bound = bound(revisions)?;
    let checks = asked.panel.reviewer(finder)?.role.may(Right::Check);
    let demands = asked.demands.filter(|_| checks);
    let part = asked
        .division
        .map_or_else(String::new, |it| it.told(assignment));
    let scope = [asked.material.scope, &part].join("\n\n");
    let material = Material {
        scope: &scope,
        ..*asked.material
    };
    let texts = Texts::of(&call)?;
    let version = texts.version();
    let with = Cover {
        dir: &dir,
        panel: asked.panel,
        runs_on: asked.runs_on,
        takes_part: asked.takes_part,
        attempts: asked.attempts,
    };
    let others = stand_ins(asked.panel, (&dir, &call), asked.attempts[0])?;
    let begun = others.first().filter(|_| asked.attempts[0] == 0);
    let begun = begun.map_or(finder.as_str(), |it| it.role.id);
    cover(&call, &with, &mut |call, runs_on| {
        let takes_over = call.stands_for.is_some();
        if call.reviewer.as_str() != begun
            && let Some(begin) = asked.begin
            && !answered(&dir, call)?
            && let Some(why) = begin(std::slice::from_ref(call))?
        {
            return Ok(Ended::NotLaunched(why));
        }
        let fits = |answer: &Findings| {
            if answer.revisions == revisions {
                Ok(())
            } else {
                Err(format!("{} searched other commits", answer.call))
            }
        };
        counting(asked.lost, |lost| {
            let work = Work {
                dir: &dir,
                call,
                runs_on,
                bound: &bound,
                files: &|chosen, refused| {
                    let mut files = texts.files(&material, chosen, refused);
                    if let Some(demands) = demands {
                        demands.join(&mut files);
                    }
                    files
                },
                read: &|reply| {
                    // A stand-in's from before, when the reviewer is back.
                    let by = asked.panel.reviewer(&reply.of.call.reviewer);
                    let setup = &by.map_err(Fault::new)?.setup;
                    let of = (&reply.of.call, setup, version.as_str());
                    let own = own(demands, &reply.answer);
                    let owes = asked.material.owes;
                    let answer = read_answer(of, (revisions, owes), before, &own)?;
                    let unread =
                        (asked.division).and_then(|it| it.unread(assignment, &answer.read));
                    unread.map_or(Ok(answer), |why| Err(Fault::new(why)))
                },
                lost,
                holds: asked.holds,
                ledger: asked.ledger,
                most: asked.attempts[usize::from(takes_over)],
                restored: &|of| {
                    let answer = restored::<Findings>(&dir, &of.call)?;
                    answer.as_ref().map_or(Ok(()), fits)?;
                    Ok(answer)
                },
            };
            (asked.keeper).answer(&work, &fits, &mut |call, chosen, stage| {
                launch(call, chosen, stage)
            })
        })
    })
}

/// How many findings the role raised on its assignment in the rounds and questions
/// before, itself or by a stand-in.
fn before(asked: &Asked<'_>, call: &CallId) -> Result<u32, String> {
    let mut count = 0;
    let rounds = (1..call.place.round).flat_map(|round| [(round, 1), (round, 2)]);
    for (round, part) in rounds.chain((1..call.part).map(|part| (call.place.round, part))) {
        let own = AnswerFile {
            round,
            part,
            ..AnswerFile::of(call)
        };
        let mut files = vec![own.clone()];
        for substitute in asked.panel.substitutes(&call.reviewer) {
            files.push(AnswerFile {
                reviewer: Party::new(substitute.role.id)?,
                stands_for: Some(call.reviewer.clone()),
                ..own.clone()
            });
        }
        for file in files {
            let kept: Option<Findings> = asked.keeper.kept(&file)?;
            count += kept.map_or(0, |it| it.findings.len());
        }
    }
    u32::try_from(count).map_err(|error| error.to_string())
}

/// The names of the files that hold a repository's rules, at its top and in the
/// directories of what changed.
const RULE_FILES: [&str; 5] = [
    "AGENTS.md",
    "CLAUDE.md",
    "CONTRIBUTING.md",
    ARCHITECTURE[0],
    ARCHITECTURE[1],
];

/// The rule files that bind a change of the files `changed`, whole, as they
/// stand at the base of `revision`: those of the top, those of each directory
/// above a changed file, and those that one of them imports by a line
/// `@<path>`. One that is a symlink stands under the name of the file it leads
/// to. Those that lead to none there are named in one file of their own. An import
/// that is no file of the repository is left out. A repository without any rule
/// file gives none.
///
/// # Errors
/// A commit or a file that can't be read, and a rule file that is no UTF-8.
pub fn rule_files(
    clone: &ReviewClone<'_>,
    revision: &Revision,
    changed: &BTreeSet<String>,
) -> Result<Vec<(String, String)>, String> {
    bound_by(clone, revision, changed, |_| false)
}

/// The architecture files among [`rule_files`]. Another of them that is no UTF-8 is
/// left out.
///
/// # Errors
/// A commit or a file that can't be read, and an architecture file that is no UTF-8.
pub fn architecture_files(
    clone: &ReviewClone<'_>,
    revision: &Revision,
    changed: &BTreeSet<String>,
) -> Result<Vec<(String, String)>, String> {
    let mut found = bound_by(clone, revision, changed, |path| !is_architecture(path))?;
    found.retain(|(name, _)| is_architecture(name));
    Ok(found)
}

/// As [`rule_files`], without the files that are no UTF-8 and `can_lack`.
fn bound_by(
    clone: &ReviewClone<'_>,
    revision: &Revision,
    changed: &BTreeSet<String>,
    can_lack: impl Fn(&str) -> bool,
) -> Result<Vec<(String, String)>, String> {
    let base = revision.base.as_str();
    let failed =
        |error: &dyn std::fmt::Display| format!("cannot read the rules at {base}: {error}");
    let repository = clone.repository()?;
    let commit = repository
        .resolve_revision(&GitRevision::new(base))
        .map_err(|error| failed(&error))?;
    let files = repository
        .files_of(&commit)
        .map_err(|error| failed(&error))?;
    let mut directories = BTreeSet::from([""]);
    for path in changed {
        let ends = path.match_indices('/').map(|(at, _)| &path[..=at]);
        directories.extend(ends);
    }
    let mut due: Vec<String> = (directories.iter())
        .flat_map(|directory| RULE_FILES.map(|name| format!("{directory}{name}")))
        .rev()
        .collect();
    let mut seen = BTreeSet::new();
    let mut found = BTreeMap::new();
    let mut gone = String::new();
    while let Some(named) = due.pop() {
        if !seen.insert(named.clone()) {
            continue;
        }
        let path = match leads(&files, &named).map_err(|error| failed(&error))? {
            Led::File(path) => path,
            Led::Nowhere => continue,
            Led::Lost => {
                let _ = writeln!(gone, "- `{named}`");
                continue;
            }
        };
        if path != named {
            due.push(path);
            continue;
        }
        let text = (files.blob(&GitPath::new(path.as_bytes())))
            .map_err(|error| failed(&error))?
            .ok_or_else(|| failed(&format!("{path} is gone")))?;
        let text = match String::from_utf8(text) {
            Ok(text) => text,
            Err(_) if can_lack(&path) => continue,
            Err(_) => return Err(failed(&format!("{path} is no UTF-8"))),
        };
        let directory = path.rfind('/').map_or("", |at| &path[..=at]);
        due.extend(imports(&text).map(|import| format!("{directory}{import}")));
        found.insert(path, text);
    }
    if !gone.is_empty() {
        let text =
            format!("These rule files lead by a symlink to no file of the repository:\n\n{gone}");
        found.insert(LOST.to_owned(), text);
    }
    Ok(found.into_iter().collect())
}

/// The name under which the rule files stand that a symlink loses.
const LOST: &str = "symlinks-that-lead-nowhere.md";
/// The most symlinks followed for one path, as an operating system has such a
/// limit too.
const LINKS: usize = 40;

/// Where a path leads.
enum Led {
    File(String),
    /// Nothing has that name, or no file has.
    Nowhere,
    /// A symlink on the way leads to no file of the repository.
    Lost,
}

/// Where `path` leads among the `files` of a commit, part by part as an operating system goes: a
/// `..` behind a symlink is the directory above the one it leads to.
fn leads(files: &CommitFiles, path: &str) -> Result<Led, RepositoryError> {
    let mut due: Vec<String> = path.split('/').rev().map(str::to_owned).collect();
    let mut at: Vec<String> = Vec::new();
    let mut links = 0;
    while let Some(part) = due.pop() {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if at.pop().is_none() {
                break;
            }
            continue;
        }
        at.push(part);
        let path = at.join("/");
        let name = GitPath::new(path.as_bytes());
        match files.kind(&name)? {
            Some(EntryKind::Directory) => {}
            Some(EntryKind::File) if due.is_empty() => return Ok(Led::File(path)),
            Some(EntryKind::Symlink) if links < LINKS => {
                links += 1;
                let to = files.blob(&name)?;
                let to = to.and_then(|to| String::from_utf8(to).ok());
                let Some(to) = to.filter(|to| !to.starts_with('/')) else {
                    break;
                };
                at.pop();
                due.extend(to.split('/').rev().map(str::to_owned));
            }
            _ => break,
        }
    }
    Ok(if links > 0 { Led::Lost } else { Led::Nowhere })
}

/// The paths that `text` imports, one a line. An example in a fence is none.
fn imports(text: &str) -> impl Iterator<Item = &str> {
    let lines: Vec<&str> = text.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    (lines.into_iter().enumerate())
        .filter(move |(at, _)| !fenced.contains(at))
        .filter_map(|(_, line)| line.trim().strip_prefix('@'))
        .filter(|path| !path.starts_with(['/', '~']) && !path.contains(char::is_whitespace))
}
