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

/// An operator who relocated their own config home must have THAT read, not
/// `~/.claude` — mirroring an empty directory over the top of their real one
/// would take their instructions away instead of carrying them across.
///
/// Our own spawn env is built separately and never set on this process, so
/// reading the variable here cannot pick up the isolated home we are about to
/// hand the child.
#[test]
fn a_relocated_config_home_is_the_one_read() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let relocated = tmp.path().join("elsewhere");
    fs::create_dir_all(&relocated).expect("relocated home");

    // SAFETY: nextest runs each test in its own process, so no other test can
    // observe this environment.
    unsafe {
        std::env::set_var(dream_core_common::CLAUDE_CONFIG_DIR_ENV_KEY, &relocated);
    }
    assert_eq!(user_claude_home().as_deref(), Some(relocated.as_path()));

    unsafe {
        std::env::set_var(dream_core_common::CLAUDE_CONFIG_DIR_ENV_KEY, "   ");
    }
    assert_eq!(
        user_claude_home(),
        dirs::home_dir().map(|home| home.join(".claude")),
        "a blank value is not a relocation"
    );

    unsafe {
        std::env::remove_var(dream_core_common::CLAUDE_CONFIG_DIR_ENV_KEY);
    }
    assert_eq!(user_claude_home(), dirs::home_dir().map(|home| home.join(".claude")));
}

#[test]
fn a_second_mirror_with_nothing_changed_copies_nothing() {
    // The directory this mirrors held 230 files on a real machine and was
    // copied whole on every bridge env resolution — which is every runtime
    // ensure and every restart.
    let root = tempfile::tempdir().unwrap();
    let source = source_with_everything(root.path());
    let bridge = root.path().join("bridge");
    std::fs::create_dir_all(&bridge).unwrap();

    let first = mirror_from(&source, &bridge);
    assert_eq!(first.copied, vec!["CLAUDE.md".to_owned(), "agents".to_owned()]);

    let second = mirror_from(&source, &bridge);
    assert_eq!(second.copied, Vec::<String>::new(), "nothing changed, nothing to copy");
    assert_eq!(second.removed, Vec::<String>::new());
    // And the mirror still holds everything it did.
    assert!(bridge.join("CLAUDE.md").is_file());
    assert!(bridge.join("agents").join("reviewer.md").is_file());
}

#[test]
fn an_edited_file_inside_the_directory_is_re_copied() {
    let root = tempfile::tempdir().unwrap();
    let source = source_with_everything(root.path());
    let bridge = root.path().join("bridge");
    std::fs::create_dir_all(&bridge).unwrap();
    mirror_from(&source, &bridge);

    // A different length is enough on its own; a same-length edit is caught by
    // the timestamp, which this sleep makes observable on a coarse clock.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write(
        &source.join("agents").join("reviewer.md"),
        "a completely different body",
    );

    let report = mirror_from(&source, &bridge);
    assert_eq!(report.copied, vec!["agents".to_owned()]);
    assert_eq!(
        std::fs::read_to_string(bridge.join("agents").join("reviewer.md")).unwrap(),
        "a completely different body"
    );
}

#[test]
fn a_definition_the_operator_deleted_is_dropped_from_the_mirror() {
    // The reason this was a wipe-and-recopy in the first place: a sync that
    // only copies would leave a withdrawn agent instructing the model forever.
    let root = tempfile::tempdir().unwrap();
    let source = source_with_everything(root.path());
    let bridge = root.path().join("bridge");
    std::fs::create_dir_all(&bridge).unwrap();
    mirror_from(&source, &bridge);
    assert!(bridge.join("agents").join("reviewer.md").is_file());

    std::fs::remove_file(source.join("agents").join("reviewer.md")).unwrap();
    let report = mirror_from(&source, &bridge);

    assert_eq!(
        report.copied,
        vec!["agents".to_owned()],
        "the sync itself changed something"
    );
    assert!(
        !bridge.join("agents").join("reviewer.md").exists(),
        "a withdrawn definition must not survive in the mirror"
    );
}
