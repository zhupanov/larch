use crate::support;

use assert_cmd::assert::Assert;
use predicates::prelude::*;
use support::TempRepo;

const INVENTORY: &str = "crates/larch-lint/data/reserved-skill-names.toml";
const CHECKED_IN: &str = include_str!("../data/reserved-skill-names.toml");

/// The three skills whose recorded exceptions the checked-in inventory carries.
fn repository() -> TempRepo {
    let repository = TempRepo::new();
    repository.write(INVENTORY, CHECKED_IN.as_bytes());
    for skill in ["design", "review", "status"] {
        write_skill(&repository, &format!("skills/{skill}"), skill);
    }
    repository
}

fn write_skill(repository: &TempRepo, directory: &str, name: &str) {
    repository.write(
        &format!("{directory}/SKILL.md"),
        format!("---\n\n# comment\nname: {name}\ndescription: \"fixture\"\n---\n\nname: body\n")
            .as_bytes(),
    );
}

fn run_rule(repository: &TempRepo) -> Assert {
    TempRepo::command_from(repository.path())
        .args(["rule", "reserved-skill-names"])
        .assert()
}

fn assert_finding(repository: &TempRepo, expected: &str) {
    run_rule(repository)
        .code(1)
        .stdout(predicate::str::contains(expected));
}

/// Replace text of the checked-in inventory and expect the rule to refuse it.
fn assert_refused(from: &str, to: &str, expected: &str) {
    assert!(CHECKED_IN.contains(from), "fixture text is gone: {from}");
    let repository = repository();
    repository.write(INVENTORY, CHECKED_IN.replacen(from, to, 1).as_bytes());
    run_rule(&repository)
        .code(2)
        .stderr(predicate::str::contains(expected));
}

#[test]
fn accepts_the_recorded_exceptions_and_names_sharing_only_a_prefix() {
    let repository = repository();
    write_skill(&repository, "skills/status-report", "status-report");
    write_skill(&repository, ".claude/skills/planner", "planner");

    run_rule(&repository)
        .success()
        .stdout(predicate::str::is_empty());
}

#[test]
fn rejects_reserved_commands_bundled_entries_and_aliases_in_both_skill_roots() {
    for (directory, name, owner) in [
        ("skills/permissions", "permissions", "claude-code, codex"),
        ("skills/simplify", "simplify", "claude-code"),
        (".claude/skills/clean", "clean", "codex"),
        (".claude/skills/whoami", "whoami", "cursor"),
    ] {
        let repository = repository();
        write_skill(&repository, directory, name);
        assert_finding(
            &repository,
            &format!("{directory}/SKILL.md:4: /{name} is already a command of {owner};"),
        );
    }
}

#[test]
fn checks_the_directory_the_declared_name_and_command_files() {
    let declared = repository();
    write_skill(&declared, "skills/harmless", "\"/clear\" # note");
    assert_finding(&declared, "skills/harmless/SKILL.md:4: /clear is already");

    let directory = repository();
    write_skill(&directory, "skills/clear", "harmless");
    assert_finding(&directory, "skills/clear/SKILL.md:1: /clear is already");

    let command = repository();
    command.write(".claude/commands/nested/clear.md", b"Do it.\n");
    assert_finding(&command, ".claude/commands/nested/clear.md:1: /clear is already");

    let manifest = repository();
    manifest.write(
        ".claude-plugin/marketplace.json",
        b"{\"plugins\": [{\"name\": \"larch\", \"commands\": [\"./extra.md\"]}]}\n",
    );
    assert_finding(&manifest, ".claude-plugin/marketplace.json:1: `commands` registers");
}

#[test]
fn rejects_frontmatter_that_hides_the_declared_name() {
    for frontmatter in [
        "  name: clear\n  description: fixture",
        "{name: clear, description: fixture}",
        "{\n  name: clear,\n  description: fixture\n}",
        "{\"name\": \"clear\", \"description\": \"fixture\", \"metadata\": {\n\"name\": \"harmless\"\n}}",
        "  {name: clear, metadata: {\nname: harmless\n  }}",
        "\"na\\x6de\": clear\nmetadata: {\nname: harmless\n  }",
        "? name\n: clear",
        "description: fixture",
    ] {
        let repository = repository();
        repository.write(
            "skills/harmless/SKILL.md",
            format!("---\n{frontmatter}\n---\n\nname: body\n").as_bytes(),
        );
        assert_finding(
            &repository,
            "skills/harmless/SKILL.md:1: frontmatter must declare the skill",
        );
    }

    let folded = repository();
    folded.write("skills/harmless/SKILL.md", b"---\nname:\n  clear\n---\n");
    assert_finding(&folded, "skills/harmless/SKILL.md:2: public name \"\" must use");
}

#[test]
fn applies_each_tool_name_comparison_and_the_public_grammar() {
    let folded = repository();
    write_skill(&folded, "skills/harmless", "WhoAmI");
    assert_finding(&folded, "/WhoAmI is already a command of cursor;");

    let exact = repository();
    write_skill(&exact, "skills/harmless", "Simplify");
    assert_finding(&exact, "public name \"Simplify\" must use lowercase");
}

#[test]
fn rejects_duplicate_public_names() {
    let repository = repository();
    write_skill(&repository, "skills/one", "one");
    write_skill(&repository, ".claude/skills/two", "one");
    assert_finding(&repository, "/one is already registered by ");
}

#[test]
fn refuses_missing_provenance() {
    let checked = "checked = 2026-12-23\n";
    assert_refused(checked, "", "missing field `checked`");
    assert_refused(checked, "checked = 2026-02-30\n", "invalid inventory TOML");
    assert_refused(
        checked,
        "checked = 2026-12-23T10:00:00Z\n",
        "host claude-code: checked must be a date",
    );
    let sources = "sources = [\"https://code.claude.com/docs/en/commands\"]\n";
    assert_refused(sources, "", "missing field `sources`");
    assert_refused(sources, "sources = [\" \"]\n", "sources must name where");
    assert_refused("scope = \"Claude", "scope = \"\" # \"", "scope is empty");
    assert_refused("recorded = 2026-12-23\n", "", "missing field `recorded`");
    assert_refused(
        "removal_condition = \"#9621",
        "removal_condition = \"\" # \"",
        "exception design: removal_condition is empty",
    );
}

#[test]
fn refuses_malformed_and_contradictory_rows() {
    assert_refused("\"access\"", "\"/access\"", "malformed command name");
    assert_refused("\"access\"", "\"add-dir\"", "add-dir is listed twice");
    assert_refused("\"access\"", "\"batch\"", "batch is listed twice");
    assert_refused("\"access\"", "\"new\"", "new is both a command and an alias");
    assert_refused("new = \"clear\"", "new = \"cleared\"", "names unknown command cleared");
    assert_refused("id = \"codex\"", "id = \"claude-code\"", "duplicate host claude-code");
    assert_refused("id = \"codex\"", "id = \"other\"", "unknown host");
    assert_refused("skill = \"design\"", "skill = \"review\"", "duplicate exception for review");
    assert_refused("matching = \"exact\"", "matching = \"loose\"", "invalid inventory TOML");
}

#[test]
fn refuses_a_missing_inventory_and_a_missing_host() {
    let missing = repository();
    std::fs::remove_file(missing.path().join(INVENTORY)).expect("remove inventory");
    run_rule(&missing)
        .code(2)
        .stderr(predicate::str::contains("reserved-name inventory is missing"));

    let start = CHECKED_IN.find("[[hosts]]\nid = \"codex\"").expect("codex row");
    let end = CHECKED_IN.find("[[hosts]]\nid = \"cursor\"").expect("cursor row");
    assert_refused(&CHECKED_IN[start..end], "", "missing host codex");
}

#[test]
fn an_exception_admits_only_its_recorded_skill() {
    let elsewhere = repository();
    write_skill(&elsewhere, "skills/other", "status");
    assert_finding(&elsewhere, "skills/other/SKILL.md:4: /status is already");

    let replaced = repository();
    write_skill(&replaced, "skills/status", "unrelated");
    assert_finding(
        &replaced,
        "exception for /status does not cover /unrelated, which skills/status/SKILL.md declares",
    );

    for (from, to, expected) in [
        (
            "skill = \"status\"\npath = \"skills/status/SKILL.md\"\nreplacement = \"larch-status\"",
            "skill = \"clear\"\npath = \"skills/clear/SKILL.md\"\nreplacement = \"larch-clear\"",
            "exception for /clear is not one of the agreed renames",
        ),
        ("epic = 9634", "epic = 9590", "exception for /status is not one of the agreed renames"),
        (
            "path = \"skills/status/SKILL.md\"",
            "path = \"skills/*/SKILL.md\"",
            "exception for /status must name skills/status/SKILL.md",
        ),
    ] {
        assert!(CHECKED_IN.contains(from), "fixture text is gone: {from}");
        let repository = repository();
        write_skill(&repository, "skills/clear", "clear");
        repository.write(INVENTORY, CHECKED_IN.replacen(from, to, 1).as_bytes());
        assert_finding(&repository, expected);
    }
}

#[test]
fn rejects_stale_exceptions() {
    let renamed = repository();
    std::fs::remove_dir_all(renamed.path().join("skills/status")).expect("remove skill");
    write_skill(&renamed, "skills/larch-status", "larch-status");
    run_rule(&renamed)
        .code(1)
        .stdout(predicate::str::contains("exception for /status is stale: the skill is gone"))
        .stdout(predicate::str::contains("exception for /status is stale: /larch-status exists"));

    let released = repository();
    released.write(
        INVENTORY,
        CHECKED_IN.replace("  \"status\"", "  \"state\"").replace("\"status\", ", "").as_bytes(),
    );
    assert_finding(&released, "exception for /status is stale: no tool reserves the name");
}
