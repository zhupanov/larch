//! Waiting without turns (section 3, Waiting without turns): the pure rules of the foreground
//! await, the owners' deadlines, and the session agent's watcher.

use super::settings::limits;

/// The files one awaited command uses: `<file>.pid`, `<file>` (output),
/// `<file>.exit`, and `<file>.refused`.
#[must_use]
pub fn await_files(file: &str) -> [String; 4] {
    [
        format!("{file}.pid"),
        file.to_owned(),
        format!("{file}.exit"),
        format!("{file}.refused"),
    ]
}

/// The next free `<stem>-<k>.out` name among existing names.
#[must_use]
pub fn next_free(stem: &str, existing: &[String]) -> String {
    (1_u32..=10_000)
        .map(|k| format!("{stem}-{k}.out"))
        .find(|name| {
            !existing
                .iter()
                .any(|item| item == name || item.starts_with(&format!("{name}.")))
        })
        .unwrap_or_else(|| format!("{stem}-0.out"))
}

/// An owner's deadline in minutes: at least 10, and at least 30 with a CI wait.
#[must_use]
pub fn deadline_minutes(requested: u64, ci_wait: bool) -> u64 {
    let floor = if ci_wait {
        limits::DEADLINE_CI_MINUTES
    } else {
        limits::DEADLINE_MINUTES
    };
    requested.max(floor)
}

/// What the watcher knows about one owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Owner {
    pub step: String,
    /// When the deadline was set (the deadline file's time).
    pub set_at: i64,
    /// When the owner is due.
    pub due: i64,
    /// The deadline's length in minutes, reused on renewal.
    pub minutes: u64,
    /// The time of `handback.md`, if any.
    pub handback: Option<i64>,
    /// The newest time of any other file in the step directory.
    pub newest: Option<i64>,
    /// The last line of the step's `log.md`.
    pub last_log: String,
}

/// One watcher look.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    /// A fresh `handback.md`.
    Handback(String),
    /// Owners past their deadline, with their last log lines.
    Late(Vec<(String, String)>),
    Waiting,
}

/// Look at every owner. Returns the event and the deadlines to renew
/// (`step`, new due time) for owners that showed progress.
#[must_use]
pub fn look(
    owners: &[Owner],
    now: i64,
    last_wake: Option<i64>,
    wake_seconds: i64,
) -> (Event, Vec<(String, i64)>) {
    if let Some(owner) = owners
        .iter()
        .find(|owner| owner.handback.is_some_and(|time| time >= owner.set_at))
    {
        return (Event::Handback(owner.step.clone()), Vec::new());
    }
    let mut renew = Vec::new();
    let mut late = Vec::new();
    for owner in owners {
        let minutes = i64::try_from(owner.minutes).unwrap_or(i64::MAX / 120);
        if owner.newest.is_some_and(|time| time > owner.set_at) {
            renew.push((owner.step.clone(), now + minutes * 60));
        } else if now > owner.due {
            late.push((owner.step.clone(), owner.last_log.clone()));
        }
    }
    let may_wake = last_wake.is_none_or(|time| now - time >= wake_seconds);
    if !late.is_empty() && may_wake {
        return (Event::Late(late), renew);
    }
    (Event::Waiting, renew)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(step: &str) -> Owner {
        Owner {
            step: step.to_owned(),
            set_at: 100,
            due: 700,
            minutes: 10,
            handback: None,
            newest: None,
            last_log: format!("- t wait: {step}"),
        }
    }

    #[test]
    fn hand_backs_win_then_progress_renews_then_late_wakes() {
        let mut a = owner("a");
        let mut b = owner("b");
        assert_eq!(
            look(&[a.clone(), b.clone()], 200, None, 600),
            (Event::Waiting, Vec::new())
        );
        b.handback = Some(90);
        assert_eq!(
            look(&[a.clone(), b.clone()], 200, None, 600).0,
            Event::Waiting,
            "a stale hand-back"
        );
        b.handback = Some(150);
        assert_eq!(
            look(&[a.clone(), b.clone()], 200, None, 600).0,
            Event::Handback("b".to_owned())
        );
        b.handback = None;
        a.newest = Some(300);
        let (event, renew) = look(&[a, b.clone()], 800, None, 600);
        assert_eq!(renew, [("a".to_owned(), 1_400)]);
        assert_eq!(
            event,
            Event::Late(vec![("b".to_owned(), "- t wait: b".to_owned())])
        );
        assert_eq!(
            look(&[b.clone()], 800, Some(500), 600).0,
            Event::Waiting,
            "woke too recently"
        );
        assert_eq!(
            look(&[b], 1_200, Some(500), 600).0,
            Event::Late(vec![("b".to_owned(), "- t wait: b".to_owned())])
        );
    }

    #[test]
    fn await_names_and_deadlines() {
        assert_eq!(await_files("g.out")[2], "g.out.exit");
        assert_eq!(next_free("green", &[]), "green-1.out");
        let existing = vec!["green-1.out.pid".to_owned(), "green-2.out".to_owned()];
        assert_eq!(next_free("green", &existing), "green-3.out");
        assert_eq!(deadline_minutes(5, false), 10);
        assert_eq!(deadline_minutes(5, true), 30);
        assert_eq!(deadline_minutes(45, true), 45);
    }
}
