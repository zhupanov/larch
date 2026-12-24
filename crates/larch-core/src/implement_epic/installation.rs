//! The installation a run of `/implement-epic` keeps (#9735): the pin file
//! `installation.tsv`, and what differs between it and an installation found.

use super::version::{UNKNOWN, commit_or_unknown, or_unknown};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The pin's file name, in the loop directory and in each run directory.
pub const INSTALLATION_FILE: &str = "installation.tsv";

/// The pin's first line: its form's number.
const FORM: &str = "installation\t1";

/// Settings a run keeps for itself: the snapshot, in the loop directory,
/// that replaces the installed defaults file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Saved {
    /// The snapshot's file name in the loop directory.
    pub snapshot: String,
    /// The snapshot's SHA-256.
    pub sha: String,
}

/// One installation of larch: where it is, what it says it is, and the
/// SHA-256 of its executable and of every other file a run reads from it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Installation {
    pub root: String,
    pub version: String,
    pub projection: String,
    pub source: String,
    /// The SHA-256 of the running executable.
    pub executable: String,
    /// Path under `root` to SHA-256.
    pub files: BTreeMap<String, String>,
    /// Path under `root` of a defaults file to the settings saved from it.
    pub saved: BTreeMap<String, Saved>,
}

fn is_sha(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `path` is relative, with no empty, `.` or `..` part and no
/// control character.
fn is_inner(path: &str) -> bool {
    !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains('\\'))
}

impl Installation {
    /// The pin file's text.
    ///
    /// # Errors
    /// Refuses a path the file's lines cannot hold.
    pub fn render(&self) -> Result<String, String> {
        let mut text = format!(
            "{FORM}\nroot\t{}\nversion\t{}\nprojection\t{}\nsource\t{}\nexecutable\t{}\n",
            self.root, self.version, self.projection, self.source, self.executable
        );
        for (path, sha) in &self.files {
            let _ = writeln!(text, "file\t{sha}\t{path}");
        }
        for (path, saved) in &self.saved {
            let _ = writeln!(text, "saved\t{}\t{path}\t{}", saved.sha, saved.snapshot);
        }
        if Self::parse(&text).as_ref() == Ok(self) {
            Ok(text)
        } else {
            Err(format!(
                "the installation at `{}` cannot be recorded",
                self.root
            ))
        }
    }

    /// Read a pin file whole.
    ///
    /// # Errors
    /// Names the first line that is not of the form, or what is missing.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = |line: &str| format!("`{line}` is no installation line");
        if !text.ends_with('\n') {
            return Err("the installation record is cut short".to_owned());
        }
        let mut lines = text.lines();
        let mut field = |key: &str| {
            lines
                .next()
                .and_then(|line| line.strip_prefix(key)?.strip_prefix('\t'))
                .map(str::to_owned)
                .ok_or_else(|| format!("the installation record has no `{key}` line"))
        };
        if field("installation")? != "1" {
            return Err("the installation record is of an unknown form".to_owned());
        }
        let mut pin = Self {
            root: field("root")?,
            version: field("version")?,
            projection: field("projection")?,
            source: field("source")?,
            executable: field("executable")?,
            ..Self::default()
        };
        if !pin.root.starts_with('/') || pin.root.chars().any(char::is_control) {
            return Err(bad(&format!("root\t{}", pin.root)));
        }
        if or_unknown(&pin.version) != pin.version
            || commit_or_unknown(Some(&pin.projection)) != pin.projection
            || commit_or_unknown(Some(&pin.source)) != pin.source
            || !is_sha(&pin.executable)
        {
            return Err("the installation record's identity is malformed".to_owned());
        }
        for line in lines {
            let cells: Vec<&str> = line.split('\t').collect();
            let fresh = match cells.as_slice() {
                ["file", sha, path] if is_sha(sha) && is_inner(path) => pin
                    .files
                    .insert((*path).to_owned(), (*sha).to_owned())
                    .is_none(),
                ["saved", sha, path, snapshot]
                    if is_sha(sha)
                        && is_inner(path)
                        && is_inner(snapshot)
                        && !snapshot.contains('/') =>
                {
                    let saved = Saved {
                        snapshot: (*snapshot).to_owned(),
                        sha: (*sha).to_owned(),
                    };
                    pin.saved.insert((*path).to_owned(), saved).is_none()
                }
                _ => false,
            };
            if !fresh {
                return Err(bad(line));
            }
        }
        if pin.files.is_empty() {
            return Err("the installation record names no file".to_owned());
        }
        Ok(pin)
    }

    /// The installation in a refusal's words.
    #[must_use]
    pub fn named(&self) -> String {
        let commit = |sha: &str| sha.get(..12).unwrap_or(UNKNOWN).to_owned();
        format!(
            "larch {} (projection {}, source {}, executable {}) at {}",
            self.version,
            commit(&self.projection),
            commit(&self.source),
            commit(&self.executable),
            self.root
        )
    }

    /// What of `found` is not what this pin records, the executable first.
    /// A defaults file whose settings are saved is not compared, there or
    /// not: its snapshot stands for it. Where the installation is does not
    /// count here.
    #[must_use]
    pub fn differences(&self, found: &Self) -> Vec<String> {
        let mut out = Vec::new();
        for (what, pinned, other) in [
            ("executable", &self.executable, &found.executable),
            ("version", &self.version, &found.version),
            ("projection", &self.projection, &found.projection),
            ("source", &self.source, &found.source),
        ] {
            if pinned != other {
                out.push(what.to_owned());
            }
        }
        let paths: std::collections::BTreeSet<&String> =
            self.files.keys().chain(found.files.keys()).collect();
        for path in paths {
            if self.saved.contains_key(path) {
                continue;
            }
            match (self.files.get(path), found.files.get(path)) {
                (Some(_), None) => out.push(format!("{path} (missing)")),
                (None, Some(_)) => out.push(format!("{path} (added)")),
                (pinned, other) if pinned != other => out.push(path.clone()),
                _ => {}
            }
        }
        out
    }
}

/// `differences` in a refusal's words: the first four, and how many more.
#[must_use]
pub fn differences_text(differences: &[String]) -> String {
    let shown = differences.iter().take(4).cloned().collect::<Vec<_>>();
    let more = differences.len() - shown.len();
    let tail = if more == 0 {
        String::new()
    } else {
        format!(" and {more} more")
    };
    format!("{}{tail}", shown.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin() -> Installation {
        Installation {
            root: "/opt/larch/60.0.0".to_owned(),
            version: "60.0.0".to_owned(),
            projection: "1".repeat(40),
            source: "-".to_owned(),
            executable: "a".repeat(64),
            files: [("skills/a.md", "b"), ("skills/prices.tsv", "c")]
                .map(|(path, sha)| (path.to_owned(), sha.repeat(64)))
                .into(),
            saved: BTreeMap::new(),
        }
    }

    #[test]
    fn a_pin_reads_back_whole_and_a_broken_one_is_refused() {
        let mut pin = pin();
        pin.saved.insert(
            "skills/prices.tsv".to_owned(),
            Saved {
                snapshot: "prices.tsv".to_owned(),
                sha: "d".repeat(64),
            },
        );
        let text = pin.render().expect("render");
        assert_eq!(Installation::parse(&text), Ok(pin.clone()));
        let row = format!("file\t{}\tskills/a.md\n", "b".repeat(64));
        for bad in [
            String::new(),
            text.trim_end().to_owned(),
            text.replace("installation\t1", "installation\t2"),
            text.replace("version\t60.0.0", "version\tnew"),
            text.replace("root\t/opt", "root\topt"),
            text.replace("skills/a.md", "../a.md"),
            text.replace("\tprices.tsv\n", "\t../prices.tsv\n"),
            format!("{text}{row}"),
            format!("{text}later\tx\n"),
            text.lines()
                .take(6)
                .fold(String::new(), |all, line| all + line + "\n"),
        ] {
            assert!(Installation::parse(&bad).is_err(), "{bad}");
        }
        pin.root = "/opt/a\nb".to_owned();
        assert!(pin.render().is_err());
    }

    #[test]
    fn differences_name_the_parts_and_leave_out_saved_settings() {
        let pinned = pin();
        let mut found = pin();
        found.root = "/elsewhere".to_owned();
        assert_eq!(pinned.differences(&found), Vec::<String>::new());
        found.executable = "e".repeat(64);
        found.files.remove("skills/a.md");
        found.files.insert("skills/b.md".to_owned(), "f".repeat(64));
        found
            .files
            .insert("skills/prices.tsv".to_owned(), "f".repeat(64));
        let all = pinned.differences(&found);
        assert_eq!(
            all,
            [
                "executable",
                "skills/a.md (missing)",
                "skills/b.md (added)",
                "skills/prices.tsv"
            ]
        );
        assert_eq!(differences_text(&all), all.join(", "));
        let mut five = all;
        five.push("x".to_owned());
        assert!(differences_text(&five).ends_with(" and 1 more"));
    }
}
