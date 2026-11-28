//! Which claude / codex executable a managed ACP adapter drives.
//!
//! Each adapter ships its own copy and runs it unless an environment variable
//! points elsewhere. A newer install of the user's own takes over; an older or
//! broken one is left alone, so installing nothing — or something stale — still
//! gives a working agent. An install that was picked here but cannot start a
//! session is set aside in favour of the shipped copy.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use dream_core_api_types::{AgentMetadata, AgentSource};
use dream_core_common::EnvVar;
use dream_core_runtime::{ManagedAcpToolId, offline_managed_acp_executable, resolve_command_path};
use dream_core_session::parse_cli_version;
use tracing::{info, warn};

/// Shipped executables never change under the same path, so each is asked for
/// its version once per process.
static SHIPPED_VERSIONS: LazyLock<Mutex<HashMap<PathBuf, Vec<u32>>>> = LazyLock::new(Mutex::default);

/// Installs that failed to start a session which the shipped copy then started.
/// Keyed by version too, so an upgrade or downgrade is tried afresh; forgotten
/// when the app restarts.
static DISTRUSTED: LazyLock<Mutex<HashSet<Install>>> = LazyLock::new(Mutex::default);

/// Releases known not to work, so they never replace the shipped copy.
/// codex 0.147.0 never completes a turn (see `dream_core_session`'s
/// `cli_version`), which a session start cannot detect.
const BROKEN_RELEASES: &[(ManagedAcpToolId, [u32; 3])] = &[(ManagedAcpToolId::CodexAcp, [0, 147, 0])];

/// One release of one CLI at one path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Install {
    path: PathBuf,
    version: Vec<u32>,
}

/// The user's own CLI, chosen to run a session.
#[derive(Debug, Clone)]
pub(super) struct UserCli {
    /// Points the adapter at the install.
    pub env: EnvVar,
    /// Set when the install was picked by version, which is when the shipped
    /// copy may stand in for it. A path the user typed in has no stand-in.
    pub replaceable: Option<Install>,
}

/// The variable each adapter reads to locate the executable it drives.
fn executable_env_key(tool: ManagedAcpToolId) -> &'static str {
    match tool {
        ManagedAcpToolId::ClaudeAgentAcp => "CLAUDE_CODE_EXECUTABLE",
        ManagedAcpToolId::CodexAcp => "CODEX_PATH",
    }
}

/// The user's own CLI if the adapter should run it, or `None` to leave it on
/// the shipped copy.
pub(super) async fn select(meta: &AgentMetadata) -> Option<UserCli> {
    if meta.agent_source != AgentSource::Builtin {
        return None;
    }
    let tool = ManagedAcpToolId::from_backend(meta.backend.as_deref()?)?;
    let key = executable_env_key(tool);
    // An explicit setting already reaches the adapter and wins.
    if meta.env.iter().any(|entry| entry.name == key) || std::env::var_os(key).is_some() {
        return None;
    }

    let found = resolve_command_path(crate::cli_probe::command_name(meta)?)?;
    let launch = launchable_path(tool, &found, cfg!(windows))?;

    // A command path the user typed in is a choice, whatever its version.
    let replaceable = if meta.has_command_override {
        None
    } else {
        let shipped = offline_managed_acp_executable(tool)?;
        let Some(shipped_version) = shipped_version(&shipped).await else {
            warn!(
                tool = tool.slug(),
                "could not read the shipped copy's version; keeping it"
            );
            return None;
        };
        let Some(version) = version_of(&found).await else {
            warn!(
                tool = tool.slug(),
                "could not read the installed CLI's version; keeping the shipped copy"
            );
            return None;
        };
        let install = Install { version, path: found };
        if !should_replace_shipped(tool, &install, &shipped_version) {
            info!(
                tool = tool.slug(),
                user_version = ?install.version,
                ?shipped_version,
                "keeping the shipped copy over the installed CLI"
            );
            return None;
        }
        Some(install)
    };

    info!(tool = tool.slug(), path = %launch.display(), "using the user's own CLI");
    Some(UserCli {
        env: EnvVar {
            name: key.to_owned(),
            value: launch.to_string_lossy().into_owned(),
        },
        replaceable,
    })
}

/// Stop picking `install` until the app restarts.
pub(super) fn distrust(install: Install) {
    if let Ok(mut distrusted) = DISTRUSTED.lock() {
        distrusted.insert(install);
    }
}

fn should_replace_shipped(tool: ManagedAcpToolId, install: &Install, shipped: &[u32]) -> bool {
    let broken = BROKEN_RELEASES
        .iter()
        .any(|(broken_tool, version)| *broken_tool == tool && install.version == version);
    let distrusted = DISTRUSTED.lock().is_ok_and(|set| set.contains(install));
    install.version.as_slice() > shipped && !broken && !distrusted
}

async fn version_of(path: &Path) -> Option<Vec<u32>> {
    parse_cli_version(&crate::cli_probe::reported_version(path).await?)
}

async fn shipped_version(path: &Path) -> Option<Vec<u32>> {
    if let Some(version) = SHIPPED_VERSIONS.lock().ok()?.get(path) {
        return Some(version.clone());
    }
    let version = version_of(path).await?;
    SHIPPED_VERSIONS
        .lock()
        .ok()?
        .insert(path.to_path_buf(), version.clone());
    Some(version)
}

/// The path to hand the adapter for an executable found on `$PATH`.
///
/// The Claude adapter spawns the path directly, which Windows cannot do with the
/// `.cmd` shim npm installs, so the shim is followed to the program behind it.
/// The Codex adapter goes through a shell on Windows and takes the shim as is.
fn launchable_path(tool: ManagedAcpToolId, found: &Path, windows: bool) -> Option<PathBuf> {
    let is_native = found
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    if !windows || tool != ManagedAcpToolId::ClaudeAgentAcp || is_native {
        return Some(found.to_path_buf());
    }

    let package = found
        .parent()?
        .join("node_modules")
        .join("@anthropic-ai")
        .join("claude-code");
    [package.join("bin").join("claude.exe"), package.join("cli.js")]
        .into_iter()
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(path: &str, version: [u32; 3]) -> Install {
        Install {
            path: PathBuf::from(path),
            version: version.to_vec(),
        }
    }

    #[test]
    fn only_a_strictly_newer_install_replaces_the_shipped_copy() {
        let tool = ManagedAcpToolId::ClaudeAgentAcp;
        let shipped = [2, 1, 205];

        assert!(should_replace_shipped(tool, &install("newer", [2, 1, 1000]), &shipped));
        assert!(!should_replace_shipped(tool, &install("older", [2, 1, 153]), &shipped));
        assert!(!should_replace_shipped(tool, &install("same", [2, 1, 205]), &shipped));
    }

    #[test]
    fn a_known_broken_release_never_replaces_the_shipped_copy() {
        let tool = ManagedAcpToolId::CodexAcp;
        let shipped = [0, 144, 6];

        assert!(!should_replace_shipped(tool, &install("codex", [0, 147, 0]), &shipped));
        assert!(should_replace_shipped(tool, &install("codex", [0, 148, 0]), &shipped));
    }

    #[test]
    fn a_distrusted_install_is_retried_only_after_its_version_changes() {
        let tool = ManagedAcpToolId::CodexAcp;
        let shipped = [0, 144, 6];
        let failed = install("distrusted/codex", [0, 150, 0]);

        distrust(failed.clone());

        assert!(!should_replace_shipped(tool, &failed, &shipped));
        assert!(should_replace_shipped(
            tool,
            &install("distrusted/codex", [0, 151, 0]),
            &shipped
        ));
    }

    #[test]
    fn claude_npm_shim_is_followed_to_the_program_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("claude.cmd");
        let program = dir.path().join("node_modules/@anthropic-ai/claude-code/bin/claude.exe");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, b"").unwrap();

        let launch = launchable_path(ManagedAcpToolId::ClaudeAgentAcp, &shim, true).unwrap();

        assert_eq!(launch, program);
    }

    #[test]
    fn claude_shim_with_nothing_behind_it_keeps_the_shipped_copy() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("claude.cmd");

        assert_eq!(launchable_path(ManagedAcpToolId::ClaudeAgentAcp, &shim, true), None);
    }

    #[test]
    fn native_executables_codex_shims_and_unix_paths_are_passed_through() {
        for (tool, path, windows) in [
            (ManagedAcpToolId::ClaudeAgentAcp, "bin/claude.exe", true),
            (ManagedAcpToolId::CodexAcp, "npm/codex.cmd", true),
            (ManagedAcpToolId::ClaudeAgentAcp, "bin/claude", false),
        ] {
            let found = Path::new(path);
            assert_eq!(launchable_path(tool, found, windows).as_deref(), Some(found));
        }
    }
}
