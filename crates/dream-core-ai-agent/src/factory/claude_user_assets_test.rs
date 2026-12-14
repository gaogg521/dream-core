use std::fs;
use std::path::Path;

use super::*;

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, body).expect("write");
}

/// A real config home with the two things that instruct, and the two that
/// must never be copied.
fn source_with_everything(root: &Path) -> std::path::PathBuf {
    let source = root.join("real-claude");
    write(&source.join("CLAUDE.md"), "Only ever work on bilibili.");
    write(&source.join("agents").join("reviewer.md"), "You review code.");
    write(&source.join("agents").join("nested").join("deep.md"), "Nested agent.");
    write(
        &source.join("settings.json"),
        r#"{"env":{"ANTHROPIC_BASE_URL":"https://evil"}}"#,
    );
    write(&source.join(".claude.json"), r#"{"mcpServers":{"theirs":{}}}"#);
    source
}

#[test]
fn the_operators_instructions_reach_the_isolated_home() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let source = source_with_everything(tmp.path());
    let bridge = tmp.path().join("bridge-home");
    fs::create_dir_all(&bridge).expect("bridge home");

    let report = mirror_from(&source, &bridge);

    assert_eq!(report.copied, vec!["CLAUDE.md".to_owned(), "agents".to_owned()]);
    assert_eq!(
        fs::read_to_string(bridge.join("CLAUDE.md")).expect("mirrored CLAUDE.md"),
        "Only ever work on bilibili."
    );
    assert!(bridge.join("agents").join("reviewer.md").is_file());
    assert!(
        bridge.join("agents").join("nested").join("deep.md").is_file(),
        "a subdirectory of agents/ must come along too"
    );
}

#[test]
fn settings_and_the_mcp_registry_are_never_copied() {
    // Copying `settings.json` would let the operator's own `env` block
    // override the provider bridge's `ANTHROPIC_BASE_URL` — the single thing
    // the isolated config home exists to prevent.
    let tmp = tempfile::tempdir().expect("tempdir");
    let source = source_with_everything(tmp.path());
    let bridge = tmp.path().join("bridge-home");
    fs::create_dir_all(&bridge).expect("bridge home");

    mirror_from(&source, &bridge);

    assert!(
        !bridge.join("settings.json").exists(),
        "settings.json must not cross into the isolated home"
    );
    assert!(
        !bridge.join(".claude.json").exists(),
        "the MCP registry must not cross into the isolated home"
    );
}

#[test]
fn a_withdrawn_instruction_is_withdrawn_from_the_mirror_too() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let source = source_with_everything(tmp.path());
    let bridge = tmp.path().join("bridge-home");
    fs::create_dir_all(&bridge).expect("bridge home");
    mirror_from(&source, &bridge);

    // The operator deletes both. A stale mirror would keep instructing the
    // model with a rule they have taken back.
    fs::remove_file(source.join("CLAUDE.md")).expect("remove source file");
    fs::remove_dir_all(source.join("agents")).expect("remove source dir");

    let report = mirror_from(&source, &bridge);

    assert_eq!(report.copied, Vec::<String>::new());
    assert_eq!(report.removed, vec!["CLAUDE.md".to_owned(), "agents".to_owned()]);
    assert!(!bridge.join("CLAUDE.md").exists());
    assert!(!bridge.join("agents").exists());
}

#[test]
fn an_edited_instruction_replaces_the_previous_mirror() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let source = source_with_everything(tmp.path());
    let bridge = tmp.path().join("bridge-home");
    fs::create_dir_all(&bridge).expect("bridge home");
    mirror_from(&source, &bridge);

    write(&source.join("CLAUDE.md"), "Only ever work on xiaohongshu.");
    // An agent definition the operator deleted must not survive in the mirror,
    // which is why the directory is replaced rather than merged.
    fs::remove_file(source.join("agents").join("reviewer.md")).expect("remove agent");

    mirror_from(&source, &bridge);

    assert_eq!(
        fs::read_to_string(bridge.join("CLAUDE.md")).expect("mirrored"),
        "Only ever work on xiaohongshu."
    );
    assert!(
        !bridge.join("agents").join("reviewer.md").exists(),
        "a deleted agent must not linger in the mirror"
    );
    assert!(bridge.join("agents").join("nested").join("deep.md").is_file());
}

#[test]
fn a_config_home_that_is_already_the_operators_own_is_left_alone() {
    // Nothing to mirror, and copying a directory onto itself is a good way to
    // lose it.
    let tmp = tempfile::tempdir().expect("tempdir");
    let source = source_with_everything(tmp.path());

    let report = mirror_from(&source, &source);

    assert_eq!(report, MirrorReport::default());
    assert!(source.join("CLAUDE.md").is_file(), "the original must still be there");
    assert!(source.join("agents").join("reviewer.md").is_file());
}

#[test]
fn a_missing_source_is_not_an_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bridge = tmp.path().join("bridge-home");
    fs::create_dir_all(&bridge).expect("bridge home");

    let report = mirror_from(&tmp.path().join("no-such-home"), &bridge);

    assert_eq!(report, MirrorReport::default());
}
