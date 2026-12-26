//! The environment each fake reviewer CLI's process really has (#9785).

use super::super::{
    bindings::{env_os, set_test_var},
    review_cli::{CallSetup, call_environment, review_cli},
};
use super::{World, block_on};
use crate::implement_epic_commands::{Outcome, ReviewCliArgs, Verb};
use larch_core::implement_epic::{panel_pins::PanelPins, settings::cli_limits};
use std::{env, fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

pub const OPENAI: &str = "sentinel-openai";
pub const CURSOR: &str = "sentinel-cursor";

/// What the operator's shell may hold beside the two keys.
const AMBIENT: [(&str, &str); 7] = [
    ("SSH_AUTH_SOCK", "/tmp/sentinel-agent"),
    ("SSH_AGENT_PID", "4242"),
    ("GH_TOKEN", "sentinel-forge"),
    ("GITLAB_TOKEN", "sentinel-forge"),
    ("ANTHROPIC_API_KEY", "sentinel-anthropic"),
    ("BASH_ENV", "/dev/null"),
    ("SHELL", "/bin/sentinel-shell"),
];

/// Call through [`call_environment`], with both keys set, the first to
/// `openai`.
pub fn call(world: &World, bin: &Path, openai: &str, args: &ReviewCliArgs) -> Outcome {
    try_call(world, bin, openai, args).expect("a call")
}

/// [`call`], which may be refused.
pub fn try_call(world: &World, bin: &Path, openai: &str, args: &ReviewCliArgs) -> Verb {
    set_test_var("PATH", &format!("{}:/usr/bin:/bin", bin.display()));
    set_test_var("OPENAI_API_KEY", openai);
    set_test_var("CURSOR_API_KEY", CURSOR);
    let given = call_environment();
    let setup = CallSetup {
        pins: &PanelPins::shipped().expect("pins"),
        limits: &cli_limits(|_| None).expect("limits"),
        environment: &given.variables,
        codex_env_key: given.codex_env_key,
        codex_route: given.codex_route,
        account: None,
    };
    let stop = std::future::pending();
    block_on(review_cli(
        world.dyn_forge(),
        &world.run,
        args,
        &setup,
        stop,
    ))
}

/// Have the fake `name` record its arguments and environment, and say its
/// keys on its error output, before it does what it did.
pub fn spy(bin: &Path, name: &str) {
    let (path, real) = (bin.join(name), bin.join(format!("{name}-real")));
    fs::rename(&path, &real).expect("fake CLI");
    let script = format!(
        "#!/bin/sh\n{{ echo \"CALL {name} $*\"; env; }} >> '{0}/spied'\necho \"$OPENAI_API_KEY $CURSOR_API_KEY\" >&2\nexec '{0}/{name}-real' \"$@\"\n",
        bin.display()
    );
    fs::write(&path, script).expect("spy");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// Take the calls recorded since the last look: each one's arguments. Each
/// must have had exactly the allowed variables, and `key` alone of the keys.
pub fn spied(bin: &Path, key: Option<(&str, &str)>) -> Vec<String> {
    let text = fs::read_to_string(bin.join("spied")).expect("a call");
    fs::remove_file(bin.join("spied")).expect("taken");
    let home = env_os("HOME").expect("home").into_string().expect("home");
    let mut want = vec![
        format!("HOME={home}"),
        "NO_OPEN_BROWSER=1".to_owned(),
        format!("PATH={}:/usr/bin:/bin", bin.display()),
    ];
    want.extend(key.map(|(name, value)| format!("{name}={value}")));
    want.sort();
    text.split("CALL ")
        .skip(1)
        .map(|call| {
            let (arguments, variables) = call.split_once('\n').expect("a record");
            // What the shell and macOS set themselves.
            let own = [
                "PWD=",
                "OLDPWD=",
                "SHLVL=",
                "_=",
                "__CF_USER_TEXT_ENCODING=",
            ];
            let mut had: Vec<_> = variables
                .lines()
                .filter(|line| !own.iter().any(|name| line.starts_with(name)))
                .collect();
            had.sort_unstable();
            assert_eq!(had, want, "{arguments}");
            arguments.to_owned()
        })
        .collect()
}

/// No sentinel is in `said`, on the forge, or in a file under the run
/// directory, the reviewers' clones and raw output included.
pub fn no_sentinel(world: &World, said: &[String]) {
    let mut texts = said.to_vec();
    for change in world.forge.state().changes.values() {
        texts.extend(change.comments.iter().map(|comment| comment.body.clone()));
    }
    let mut left = vec![world.run.dir.clone()];
    while let Some(path) = left.pop() {
        let kind = fs::symlink_metadata(&path).expect("entry").file_type();
        if kind.is_dir() {
            let entries = fs::read_dir(&path).expect("directory");
            left.extend(entries.map(|entry| entry.expect("entry").path()));
        } else if kind.is_file() {
            let bytes = fs::read(&path).expect("file");
            texts.push(format!(
                "{}: {}",
                path.display(),
                String::from_utf8_lossy(&bytes)
            ));
        }
    }
    for text in texts {
        assert!(!text.contains("sentinel-"), "{text}");
    }
}

/// Run `test` of `module` again in a process whose own environment holds
/// [`AMBIENT`]: the runner copies from the process, not from the test's.
pub fn again_with_ambient(module: &str, test: &str) {
    let (_, module) = module.split_once("::").expect("a crate's module");
    let mut command = Command::new(env::current_exe().expect("test executable")); // lint-subprocess-via-runner: ok test-only child
    let output = command
        .args([&format!("{module}::{test}"), "--exact"])
        .envs(AMBIENT)
        .output()
        .expect("the test");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{said}");
    assert!(said.contains(" 1 passed"), "{said}");
}
