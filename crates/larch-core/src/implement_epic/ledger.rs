//! Protocol 2's loop ledger (#9157): the loop directory's name, session ids
//! and their start times, `sessions.tsv`, and when a loop is still running.
//!
//! Every function here is pure; the CLI owns the files and the clock.

use super::looping::{SessionVerdict, parse_session};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// The epic's key: `<forge host>/<normalized ref>`.
#[must_use]
pub fn loop_key(host: &str, epic: &str) -> String {
    format!("{host}/{epic}")
}

/// Write every byte outside `[A-Za-z0-9.-]` as `_` and two lowercase hex
/// digits, `_` included, so the result is one-to-one with the key.
#[must_use]
pub fn escape_key(key: &str) -> String {
    let mut escaped = String::with_capacity(key.len());
    for byte in key.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-') {
            escaped.push(char::from(byte));
        } else {
            let _ = write!(escaped, "_{byte:02x}");
        }
    }
    escaped
}

fn sha_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// An escaped key longer than this is shortened.
pub const NAME_LIMIT: usize = 200;

/// The loop directory's name for `key`: `loop-<escaped key>`, or, when the
/// escaped key passes [`NAME_LIMIT`] bytes, its first 150 bytes, `-`, and
/// the first 16 hex digits of the key's SHA-256.
#[must_use]
pub fn loop_name(key: &str) -> String {
    let escaped = escape_key(key);
    if escaped.len() <= NAME_LIMIT {
        return format!("loop-{escaped}");
    }
    // The escaped key is ASCII, so any byte offset is a char boundary.
    format!("loop-{}-{}", &escaped[..150], &sha_hex(key)[..16])
}

/// The epic's directory name in larch's state directory: the first 32 hex
/// digits of the SHA-256 of its key.
#[must_use]
pub fn state_name(key: &str) -> String {
    sha_hex(key)[..32].to_owned()
}

/// Render Unix seconds as `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn compact_seconds(seconds: i64) -> String {
    super::utc_seconds(seconds).replace(['-', ':'], "")
}

/// A session id: the start second as `YYYYMMDDTHHMMSSZ`, `-`, and four
/// lowercase hex digits.
#[must_use]
pub fn session_id(seconds: i64, suffix: u16) -> String {
    format!("{}-{suffix:04x}", compact_seconds(seconds))
}

/// Whether `text` is a start time `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn is_start_key(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 16
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'T'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'Z'
}

/// Whether `text` is a session id: a start time, `-`, four lowercase hex.
#[must_use]
pub fn is_session_id(text: &str) -> bool {
    text.is_ascii()
        && text.len() == 21
        && is_start_key(&text[..16])
        && text.as_bytes()[16] == b'-'
        && text[17..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The start second to issue: now, or one past the last one issued when
/// that is not earlier.
#[must_use]
pub fn next_start(now: i64, last: Option<i64>) -> i64 {
    last.map_or(now, |last| now.max(last.saturating_add(1)))
}

/// The `last-start` file's second, if it holds one.
#[must_use]
pub fn parse_last_start(text: &str) -> Option<i64> {
    text.trim().parse().ok()
}

/// `sessions.tsv`'s header.
pub const LEDGER_HEADER: &str = "session\tid\tloop\tlaunched\tcontinuation\tverdict\twhy";

/// A ledger verdict that is no session verdict: a broken hand-back.
pub const BROKEN: &str = "broken";

/// One line of `sessions.tsv`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LedgerRow {
    pub session: u32,
    pub id: String,
    pub loop_id: String,
    /// The launch time, to the millisecond.
    pub launched: String,
    pub continuation: String,
    /// `-` until `loop-end` reads the hand-back.
    pub verdict: String,
    pub why: String,
}

/// Read `sessions.tsv`; empty text is an empty ledger.
///
/// # Errors
/// Refuses another header, a row of another width, or a malformed number.
pub fn parse_ledger(text: &str) -> Result<Vec<LedgerRow>, String> {
    let mut lines = text.lines();
    match lines.next() {
        None => return Ok(Vec::new()),
        Some(LEDGER_HEADER) => {}
        Some(other) => return Err(format!("sessions.tsv: `{other}` is not its header")),
    }
    lines
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            let [session, id, loop_id, launched, continuation, verdict, why] = cells[..] else {
                return Err(format!("sessions.tsv: `{line}` has not 7 cells"));
            };
            Ok(LedgerRow {
                session: session
                    .parse()
                    .map_err(|_| format!("sessions.tsv: `{session}` is no session number"))?,
                id: id.to_owned(),
                loop_id: loop_id.to_owned(),
                launched: launched.to_owned(),
                continuation: continuation.to_owned(),
                verdict: verdict.to_owned(),
                why: why.to_owned(),
            })
        })
        .collect()
}

/// Render `sessions.tsv`, every cell on one line with its tabs as spaces.
#[must_use]
pub fn render_ledger(rows: &[LedgerRow]) -> String {
    let mut text = format!("{LEDGER_HEADER}\n");
    for row in rows {
        let cells = [
            row.session.to_string(),
            row.id.clone(),
            row.loop_id.clone(),
            row.launched.clone(),
            row.continuation.clone(),
            row.verdict.clone(),
            row.why.clone(),
        ];
        let cells: Vec<String> = cells.iter().map(|cell| cell_text(cell)).collect();
        let _ = writeln!(text, "{}", cells.join("\t"));
    }
    text
}

/// One cell: tabs and line breaks as spaces, `-` when empty.
#[must_use]
pub fn cell_text(text: &str) -> String {
    let flat = text.replace(['\t', '\n', '\r'], " ");
    if flat.trim().is_empty() {
        "-".to_owned()
    } else {
        flat
    }
}

/// Whether the ledger's loop is still running.
///
/// It is when its last line's verdict is `-`, `next`, `broken` once (the line before it not a `broken` of the
/// same loop), or `blocked` with `answered` (a non-empty `answers.md`).
/// Never once its last end `stopped` it whatever the verdict (#9795).
#[must_use]
pub fn ledger_running(rows: &[LedgerRow], answered: bool, stopped: bool) -> bool {
    if stopped {
        return false;
    }
    let Some(last) = rows.last() else {
        return false;
    };
    match last.verdict.as_str() {
        "-" | "next" => true,
        BROKEN => !broke_before(rows, rows.len() - 1),
        "blocked" => answered,
        _ => false,
    }
}

/// Whether the line before line `at` is a `broken` of the same loop, so a
/// break at `at` is the loop's second in a row.
#[must_use]
pub fn broke_before(rows: &[LedgerRow], at: usize) -> bool {
    at > 0 && rows[at - 1].verdict == BROKEN && rows[at - 1].loop_id == rows[at].loop_id
}

/// Whether a version-58 loop is still running.
///
/// It reads the newest session `n` in `sessions` (none when the ledger is
/// empty), that session's hand-back text (none when the file is missing),
/// whether the `broken` marker is there, and whether `answers.md` is
/// non-empty.
#[must_use]
pub fn v58_running(
    newest: Option<u32>,
    handback: Option<&str>,
    broken: bool,
    answered: bool,
) -> bool {
    let Some(n) = newest else {
        return false;
    };
    let Some(text) = handback else {
        return true;
    };
    if text.trim().is_empty() {
        return broken;
    }
    match parse_session(text, n) {
        Ok(handback) => match handback.verdict {
            SessionVerdict::Next => true,
            SessionVerdict::Blocked => answered,
            _ => false,
        },
        Err(_) => broken,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_escape_one_to_one_and_long_ones_are_shortened() {
        assert_eq!(
            loop_name(&loop_key("github.com", "acme/widgets#12")),
            "loop-github.com_2facme_2fwidgets_2312"
        );
        assert_eq!(escape_key("a_b"), "a_5fb");
        assert_ne!(
            loop_name(&loop_key("gitlab.example.com", "acme/tools&7")),
            loop_name(&loop_key("gitlab.example.com", "acme-tools&7"))
        );
        let long = loop_key("github.com", &format!("{}/r#1", "o".repeat(300)));
        let name = loop_name(&long);
        assert_eq!(name.len(), "loop-".len() + 150 + 1 + 16, "{name}");
        assert!(name.starts_with("loop-github.com_2fooo"), "{name}");
        assert_ne!(
            name,
            loop_name(&loop_key("github.com", &format!("{}/r#2", "o".repeat(300))))
        );
        let edge = "x".repeat(NAME_LIMIT);
        assert_eq!(loop_name(&edge), format!("loop-{edge}"));
        assert_eq!(state_name("k").len(), 32);
    }

    #[test]
    fn session_ids_and_start_times() {
        let id = session_id(1_767_323_045, 0x9f3a);
        assert_eq!(id, "20260102T030405Z-9f3a");
        assert!(is_session_id(&id));
        for bad in [
            "20260102T030405Z",
            "20260102T030405Z-9F3A",
            "20260102T030405Z-9f3",
            "20260102T030405Z_9f3a",
            "2026010xT030405Z-9f3a",
            // 21 bytes, with a slice point inside the `é`.
            "20260102T030405é9f3a",
            "20260102T030405Zé9f3",
        ] {
            assert!(!is_session_id(bad), "{bad}");
        }
        assert!(is_start_key("20260102T030405Z"));
        assert_eq!(next_start(10, None), 10);
        assert_eq!(next_start(10, Some(10)), 11);
        assert_eq!(next_start(10, Some(3)), 10);
        assert_eq!(next_start(10, Some(12)), 13);
        assert_eq!(parse_last_start("12\n"), Some(12));
        assert_eq!(parse_last_start("x"), None);
    }

    fn row(session: u32, verdict: &str) -> LedgerRow {
        LedgerRow {
            session,
            id: format!("20260102T03040{session}Z-0000"),
            loop_id: "20260102T030401Z-0000".to_owned(),
            launched: "2026-01-02T03:04:05.678Z".to_owned(),
            continuation: "epic".to_owned(),
            verdict: verdict.to_owned(),
            why: "-".to_owned(),
        }
    }

    #[test]
    fn the_ledger_round_trips_and_flattens_cells() {
        let mut rows = vec![row(1, "next"), row(2, "-")];
        rows[0].why = "a\tb\nc".to_owned();
        let text = render_ledger(&rows);
        let read = parse_ledger(&text).expect("ledger");
        assert_eq!(read[0].why, "a b c");
        assert_eq!(read[1], rows[1]);
        assert_eq!(parse_ledger(""), Ok(Vec::new()));
        assert!(parse_ledger("session\n").is_err());
        assert!(parse_ledger(&format!("{LEDGER_HEADER}\n1\tx\n")).is_err());
    }

    #[test]
    fn a_loop_runs_until_its_ledger_records_an_end() {
        assert!(!ledger_running(&[], false, false));
        for (verdicts, answered, running) in [
            (&["-"][..], false, true),
            (&["next"][..], false, true),
            (&["next", "broken"][..], false, true),
            (&["broken"][..], false, true),
            (&["broken", "broken"][..], false, false),
            (&["blocked"][..], false, false),
            (&["blocked"][..], true, true),
            (&["done"][..], true, false),
            (&["tripwire"][..], false, false),
            (&["denied"][..], false, false),
        ] {
            let rows: Vec<LedgerRow> = verdicts
                .iter()
                .zip(1..)
                .map(|(verdict, n)| row(n, verdict))
                .collect();
            assert_eq!(
                ledger_running(&rows, answered, false),
                running,
                "{verdicts:?}"
            );
            assert!(!ledger_running(&rows, answered, true), "{verdicts:?}");
        }
        // A new loop's first break follows the last loop's second.
        let mut rows = vec![row(1, "broken"), row(2, "broken"), row(3, "broken")];
        rows[2].loop_id = "20260102T030409Z-0000".to_owned();
        assert!(ledger_running(&rows, false, false));
        assert!(!broke_before(&rows, 2));
        assert!(broke_before(&rows, 1));
    }

    fn v58(verdict: &str, summary: &str) -> String {
        format!(
            "session: 3\nverdict: {verdict}\nrun: /r\ncontinuation: /c\nsummary: {summary}\nwhy: w\n"
        )
    }

    #[test]
    fn a_version_58_loop_runs_by_its_newest_hand_back() {
        assert!(!v58_running(None, None, false, false));
        assert!(v58_running(Some(3), None, false, false), "no hand-back yet");
        assert!(v58_running(
            Some(3),
            Some(&v58("next", "none")),
            false,
            false
        ));
        assert!(!v58_running(
            Some(3),
            Some(&v58("blocked", "none")),
            false,
            false
        ));
        assert!(v58_running(
            Some(3),
            Some(&v58("blocked", "none")),
            false,
            true
        ));
        assert!(!v58_running(
            Some(3),
            Some(&v58("done", "/s")),
            false,
            false
        ));
        assert!(!v58_running(
            Some(3),
            Some(&v58("tripwire", "none")),
            false,
            true
        ));
        assert!(!v58_running(Some(3), Some("junk\n"), false, false));
        assert!(
            v58_running(Some(3), Some("junk\n"), true, false),
            "a first break"
        );
        assert!(v58_running(Some(3), Some(""), true, false));
    }
}
