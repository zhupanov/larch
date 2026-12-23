//! Find a session's transcripts on this machine: its drivers' (#9219), and its
//! owners' and skill-step agents' (#9220).
//!
//! Only the binding `loop-start` wrote in larch's state directory names a
//! transcript, never the epic: a path from forge text could point the audit
//! at any file. A bound path is checked by `/implement-epic`'s own rules, and
//! a refusal names the rule and no path.

use crate::implement_epic_commands::{
    bindings::read_binding,
    watching::{BadTranscript, checked_transcript, session_dir_of, transcript_root},
};
use larch_core::audit_epic_run::read::{
    Session,
    transcripts::{
        Found,
        agents::{agent_ids, waiting_children},
        session_agent,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

/// A transcript under `root`: its resolved path and its text. `None` for a
/// file that isn't there, as after Claude Code's own cleanup.
fn read_transcript(path: &Path, root: &Path) -> Result<Option<(PathBuf, String)>, String> {
    let resolved = match checked_transcript(path, root) {
        Ok(resolved) => resolved,
        Err(BadTranscript::Unreadable(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(why) => return Err(why.to_string()),
    };
    let bytes = fs::read(&resolved).map_err(|error| format!("is unreadable: {error}"))?;
    // A half-written last line may end inside a character.
    Ok(Some((
        resolved,
        String::from_utf8_lossy(&bytes).into_owned(),
    )))
}

/// `session`'s transcripts, by its binding for `epic`.
pub fn find(session: &Session, epic: &str) -> Found {
    let mut found = Found::default();
    let binding = match read_binding(&session.key, epic) {
        Ok(Some(binding)) => binding,
        Ok(None) => return found,
        // The reason may quote a path of this machine.
        Err(_) => {
            found
                .faults
                .push("the session's binding is unreadable or malformed".to_owned());
            return found;
        }
    };
    let root = transcript_root();
    let transcript = PathBuf::from(&binding.transcript);
    let named = transcript.file_name().and_then(|name| name.to_str())
        == Some(&format!("{}.jsonl", binding.transcript_id));
    let is_bound = |id: &&str| binding.agents.iter().any(|agent| agent == id);
    let agent = session_agent(session).filter(is_bound);
    found.binding = Some(binding.clone());
    let Some(root) = root.ok().filter(|root| root.is_dir()) else {
        return found;
    };
    let refused = |what: &str, why: &str| format!("the {what}'s transcript {why}");
    // A relative path would be read against whatever directory the audit runs in.
    if !transcript.is_absolute() {
        found
            .faults
            .push(refused("loop driver", "is not an absolute path"));
        return found;
    }
    if !named {
        found.faults.push(refused(
            "loop driver",
            "is not named <transcript_id>.jsonl, by the binding's transcript_id",
        ));
        return found;
    }
    // The others lie beside the loop driver's: with that one refused, nothing
    // is read.
    let directory = match read_transcript(&transcript, &root) {
        Ok(Some((resolved, text))) => {
            found.loop_driver = Some(text);
            session_dir_of(&resolved)
        }
        Ok(None) => session_dir_of(&transcript),
        Err(why) => {
            found.faults.push(refused("loop driver", &why));
            return found;
        }
    };
    let subagents = directory.join("subagents");
    // `agent` is a plain name.
    let mut read = |agent: &str, what: &str| match read_transcript(
        &subagents.join(format!("agent-{agent}.jsonl")),
        &root,
    ) {
        Ok(read) => read.map(|(_, text)| text),
        Err(why) => {
            found.faults.push(refused(what, &why));
            None
        }
    };
    let session_text = agent.and_then(|agent| read(agent, "session agent"));
    let mut read_all = |ids: BTreeSet<String>| -> BTreeMap<String, String> {
        ids.into_iter()
            .filter_map(|id| {
                let text = read(&id, &format!("agent {id}"))?;
                Some((id, text))
            })
            .collect()
    };
    let bound = agent_ids(session).into_iter().filter(is_bound);
    let agents = read_all(bound.map(str::to_owned).collect());
    let children = read_all(waiting_children(session, &agents));
    found.session_agent = session_text;
    found.agents = agents;
    found.children = children;
    found
}
