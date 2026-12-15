//! Protocol 2's transcripts (#9150): the per-machine binding of a session to
//! the Claude Code transcript that ran it, and the session numbers a
//! transcript already holds.
//!
//! A binding file holds tab-separated `key value` lines: `epic`, `loop`,
//! `session`, `number`, `transcript`, and `transcript_id` once each, then
//! `loop_id` and `launched` once each when `loop-start` wrote them (#9157),
//! then one `agent` line per agent of the session, in the order first seen.

use super::is_token;
use std::fmt::Write as _;

/// One session's binding.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Binding {
    pub epic: String,
    /// The loop directory, absolute.
    pub loop_dir: String,
    /// The session's key; the binding file's name.
    pub session: String,
    pub number: u32,
    /// The loop driver's transcript, absolute.
    pub transcript: String,
    /// The transcript's file name without `.jsonl`.
    pub transcript_id: String,
    /// The loop's id (#9157); none in a binding written before it.
    pub loop_id: Option<String>,
    /// When the session was launched, to the millisecond (#9157).
    pub launched: Option<String>,
    pub agents: Vec<String>,
}

const KEYS: [&str; 6] = [
    "epic",
    "loop",
    "session",
    "number",
    "transcript",
    "transcript_id",
];

/// Render a binding file.
#[must_use]
pub fn render_binding(binding: &Binding) -> String {
    let mut text = String::new();
    let number = binding.number.to_string();
    let values = [
        binding.epic.as_str(),
        binding.loop_dir.as_str(),
        binding.session.as_str(),
        number.as_str(),
        binding.transcript.as_str(),
        binding.transcript_id.as_str(),
    ];
    for (key, value) in KEYS.iter().zip(values) {
        let _ = writeln!(text, "{key}\t{value}");
    }
    for (key, value) in [
        ("loop_id", &binding.loop_id),
        ("launched", &binding.launched),
    ] {
        if let Some(value) = value {
            let _ = writeln!(text, "{key}\t{value}");
        }
    }
    for agent in &binding.agents {
        let _ = writeln!(text, "agent\t{agent}");
    }
    text
}

/// Read a binding file.
///
/// # Errors
/// Refuses an unknown or repeated key, a missing key, a value with a tab or
/// an empty value, a number that is not one, and a malformed session key,
/// transcript id, or agent id.
pub fn parse_binding(text: &str) -> Result<Binding, String> {
    let mut binding = Binding::default();
    let mut seen = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('\t') else {
            return Err(format!("`{line}` is no `key<TAB>value` line"));
        };
        if value.is_empty() || value.contains('\t') {
            return Err(format!("`{key}` has no single value"));
        }
        if key == "agent" {
            if !is_token(value) {
                return Err(format!("`{value}` is no agent id"));
            }
            binding.agents.push(value.to_owned());
            continue;
        }
        if seen.contains(&key) {
            return Err(format!("`{key}` is given twice"));
        }
        seen.push(key);
        match key {
            "epic" => value.clone_into(&mut binding.epic),
            "loop" => value.clone_into(&mut binding.loop_dir),
            "session" => value.clone_into(&mut binding.session),
            "number" => {
                binding.number = value
                    .parse()
                    .map_err(|_| format!("`{value}` is no session number"))?;
            }
            "transcript" => value.clone_into(&mut binding.transcript),
            "transcript_id" => value.clone_into(&mut binding.transcript_id),
            "loop_id" => binding.loop_id = Some(value.to_owned()),
            "launched" => binding.launched = Some(value.to_owned()),
            other => return Err(format!("`{other}` is no binding key")),
        }
    }
    if let Some(missing) = KEYS.iter().find(|key| !seen.contains(key)) {
        return Err(format!("`{missing}` is missing"));
    }
    for (what, value) in [
        ("session key", &binding.session),
        ("transcript id", &binding.transcript_id),
    ] {
        if !is_token(value) {
            return Err(format!("`{value}` is no {what}"));
        }
    }
    Ok(binding)
}

/// Whether a binding read from the file named `file` answers for `epic`: it
/// names that epic, and its session key is the file's name.
#[must_use]
pub fn binding_answers(binding: &Binding, file: &str, epic: &str) -> bool {
    binding.epic == epic && binding.session == file
}

/// Add the agents the binding doesn't list yet, in the order given; true
/// when any was added.
pub fn add_agents<'a>(binding: &mut Binding, agents: impl IntoIterator<Item = &'a str>) -> bool {
    let before = binding.agents.len();
    for agent in agents {
        if !binding.agents.iter().any(|known| known == agent) {
            binding.agents.push(agent.to_owned());
        }
    }
    binding.agents.len() > before
}

/// A transcript file name's id: `<id>.jsonl`, the id a safe token.
#[must_use]
pub fn transcript_id(file_name: &str) -> Option<&str> {
    file_name.strip_suffix(".jsonl").filter(|id| is_token(id))
}

/// The `n` of a description that is exactly `session <n>`.
#[must_use]
pub fn session_number(description: &str) -> Option<u32> {
    let rest = description.strip_prefix("session ")?;
    let number: u32 = rest.parse().ok()?;
    (number.to_string() == rest).then_some(number)
}

/// The next session's number: one more than the greatest of the ledger's
/// and every `session <n>` among the transcript's agent descriptions.
#[must_use]
pub fn next_session<'a>(ledger: u32, descriptions: impl IntoIterator<Item = &'a str>) -> u32 {
    descriptions
        .into_iter()
        .filter_map(session_number)
        .fold(ledger, u32::max)
        .saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Binding {
        Binding {
            epic: "acme/widgets#12".to_owned(),
            loop_dir: "/abs/loop".to_owned(),
            session: "20260102T030405Z-9f3a".to_owned(),
            number: 3,
            transcript: "/home/u/.claude/projects/-home-u-widgets/0b6fd1c2.jsonl".to_owned(),
            transcript_id: "0b6fd1c2".to_owned(),
            loop_id: Some("20260102T030401Z-0001".to_owned()),
            launched: Some("2026-01-02T03:04:05.678Z".to_owned()),
            agents: vec!["4f1e2d".to_owned()],
        }
    }

    #[test]
    fn a_binding_reads_back_as_written() {
        let text = render_binding(&sample());
        assert!(text.starts_with("epic\tacme/widgets#12\nloop\t/abs/loop\n"));
        assert!(text.ends_with(
            "transcript_id\t0b6fd1c2\nloop_id\t20260102T030401Z-0001\nlaunched\t2026-01-02T03:04:05.678Z\nagent\t4f1e2d\n"
        ));
        assert_eq!(parse_binding(&text), Ok(sample()));
        let older = Binding {
            loop_id: None,
            launched: None,
            ..sample()
        };
        assert_eq!(parse_binding(&render_binding(&older)), Ok(older));
    }

    #[test]
    fn a_malformed_binding_is_refused() {
        let good = render_binding(&sample());
        for (bad, why) in [
            (
                good.replace("number\t3", "number\tthree"),
                "no session number",
            ),
            (good.replace("epic\t", "epoch\t"), "no binding key"),
            (format!("{good}epic\tx\n"), "given twice"),
            (good.replace("loop\t/abs/loop\n", ""), "`loop` is missing"),
            (good.replace("agent\t4f1e2d", "agent\t../x"), "no agent id"),
            (
                good.replace("\t0b6fd1c2\n", "\t../0b\n"),
                "no transcript id",
            ),
            (format!("{good}stray\n"), "no `key<TAB>value` line"),
        ] {
            let error = parse_binding(&bad).expect_err(why);
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn a_binding_answers_only_for_its_epic_and_file() {
        let binding = sample();
        assert!(binding_answers(
            &binding,
            "20260102T030405Z-9f3a",
            "acme/widgets#12"
        ));
        assert!(!binding_answers(
            &binding,
            "20260102T030405Z-9f3a",
            "acme/widgets#13"
        ));
        assert!(!binding_answers(&binding, "other", "acme/widgets#12"));
    }

    #[test]
    fn agents_are_listed_once_in_the_order_first_seen() {
        let mut binding = sample();
        assert!(add_agents(&mut binding, ["b", "4f1e2d", "a", "b"]));
        assert!(!add_agents(&mut binding, ["a", "b"]));
        assert_eq!(binding.agents, ["4f1e2d", "b", "a"]);
    }

    #[test]
    fn session_numbers_count_the_transcript_and_the_ledger() {
        assert_eq!(transcript_id("0b6f-1c2.jsonl"), Some("0b6f-1c2"));
        assert_eq!(transcript_id("0b6f.json"), None);
        assert_eq!(transcript_id(".jsonl"), None);
        assert_eq!(session_number("session 3"), Some(3));
        for other in ["session 03", "session 3 own", "9150 own", "session"] {
            assert_eq!(session_number(other), None, "{other}");
        }
        assert_eq!(next_session(1, ["session 1", "session 3", "9150 own"]), 4);
        assert_eq!(next_session(5, ["session 3"]), 6);
        assert_eq!(next_session(0, []), 1);
    }
}
