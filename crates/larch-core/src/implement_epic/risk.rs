//! A step's risk and the review panel it picks (#9171), under protocol 2.
//!
//! The owner logs `risk: <level> <reason>` once the PR is ready and before
//! the first review. [`check`] is `log`'s check of that line, the step's note
//! can force the level up ([`note_floor`]), the step's risk is the last risk
//! line of its log ([`last_risk`]), and [`panel`] turns it into the reviewers
//! of the step's first review.

use super::{
    panel_pins::{Cli, PanelPins},
    timeline::{Form, Level, Risk, parse_timeline},
};

/// The form a refused risk text is told to follow.
pub const WANT: &str = "want <easy|moderate|hard|risky> <reason>";

/// Check a risk text as `log` takes it under protocol 2: a lower-case level,
/// one space, and a reason that is not blank, all on one line; and no lower
/// than the level the step's note forces.
///
/// # Errors
/// [`WANT`] for a text of another form; the note, when it forces a higher
/// level.
pub fn check(text: &str, note: &str) -> Result<Risk, String> {
    let risk = parse(text).ok_or_else(|| WANT.to_owned())?;
    if let Some((floor, phrase)) = note_floor(note)
        && risk.level < floor
    {
        return Err(format!(
            "the step's note `{note}` says `{phrase}`: log `{}` or higher, not `{}`",
            floor.as_str(),
            risk.level.as_str()
        ));
    }
    Ok(risk)
}

/// A risk text of exactly the form `<level> <reason>`.
fn parse(text: &str) -> Option<Risk> {
    if text.contains(['\n', '\r']) {
        return None;
    }
    Risk::parse(text).filter(|risk| !risk.reason.starts_with(char::is_whitespace))
}

/// The level a step's note forces: `risk: hard` or `risk: risky` in any
/// case, the higher when it says both, with the words as the note writes them.
#[must_use]
pub fn note_floor(note: &str) -> Option<(Level, String)> {
    let lower = note.to_ascii_lowercase();
    [Level::Risky, Level::Hard].into_iter().find_map(|level| {
        let phrase = format!("risk: {}", level.as_str());
        let mut from = 0;
        while let Some(at) = lower[from..].find(&phrase).map(|at| at + from) {
            let end = at + phrase.len();
            let before = lower[..at].chars().next_back();
            let after = lower[end..].chars().next();
            if !before.is_some_and(char::is_alphanumeric)
                && !after.is_some_and(char::is_alphanumeric)
            {
                return Some((level, note[at..end].to_owned()));
            }
            from = end;
        }
        None
    })
}

/// A step's risk: the last risk line of its `log.md` that reads as one.
#[must_use]
pub fn last_risk(log: &str) -> Option<Risk> {
    let (entries, _) = parse_timeline(&format!("### step\n{log}"));
    entries
        .iter()
        .rev()
        .filter(|entry| entry.phase == "risk")
        .find_map(|entry| Risk::parse(&entry.text))
}

/// Why `panel` prints nothing for a step with no risk line.
#[must_use]
pub fn no_risk(step: &str) -> String {
    format!("no risk logged for {step}: log its risk before the first review")
}

/// The reviewers an `--add` names, each one the pins file lists.
///
/// # Errors
/// Names a reviewer the pins file does not list, and the ones it does.
pub fn reviewers(names: &[String], pins: &PanelPins) -> Result<Vec<Cli>, String> {
    let known: Vec<Cli> = Cli::ALL
        .into_iter()
        .filter(|cli| pins.pins().iter().any(|pin| pin.cli == *cli))
        .collect();
    names
        .iter()
        .map(|name| {
            Cli::parse(name)
                .filter(|cli| known.contains(cli))
                .ok_or_else(|| {
                    let known: Vec<&str> = known.iter().map(|cli| cli.as_str()).collect();
                    format!(
                        "unknown reviewer `{name}`: reviewers.tsv lists {}",
                        known.join(" ")
                    )
                })
        })
        .collect()
}

/// The panel a level picks: Codex and Cursor, Opus too for `hard` and
/// `risky`, then each added reviewer once.
#[must_use]
pub fn panel(level: Level, added: &[Cli]) -> Vec<Cli> {
    let mut panel = vec![Cli::Codex, Cli::Cursor];
    if level >= Level::Hard {
        panel.push(Cli::Opus);
    }
    for cli in added {
        if !panel.contains(cli) {
            panel.push(*cli);
        }
    }
    panel
}

/// Leads the note of the panel a step was given.
const PANEL_NOTE: &str = "its review panel: ";

/// The note of the panel a step was given, `--add` included.
#[must_use]
pub fn panel_note(panel: &[Cli]) -> String {
    let names: Vec<&str> = panel.iter().map(|cli| cli.as_str()).collect();
    format!("{PANEL_NOTE}{}", names.join(" "))
}

/// The panel a step was given: its log's last [`panel_note`]; `None` when
/// `panel` never ran for it.
#[must_use]
pub fn last_panel(log: &str) -> Option<Vec<Cli>> {
    let (entries, _) = parse_timeline(&format!("### step\n{log}"));
    entries
        .iter()
        .rev()
        .filter(|entry| entry.phase == "note")
        .find_map(|entry| {
            let names = entry.text.strip_prefix(PANEL_NOTE)?;
            names.split(' ').map(Cli::parse).collect()
        })
}

/// `panel <reviewer> <reviewer>…`.
#[must_use]
pub fn panel_line(panel: &[Cli]) -> String {
    let names: Vec<&str> = panel.iter().map(|cli| cli.as_str()).collect();
    format!("panel {}", names.join(" "))
}

#[cfg(test)]
mod tests;
