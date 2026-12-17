//! Carry the operator's own Claude Code instructions into the bridged CLI's
//! isolated config home.
//!
//! # The gap this closes
//!
//! When the Claude provider bridge is active we point the spawned CLI at an
//! isolated `CLAUDE_CONFIG_DIR` (see
//! [`dream_core_common::claude_bridge_home`]) so the operator's real
//! `~/.claude/settings.json` cannot override the bridge's env vars. That is
//! still the right call — but `CLAUDE_CONFIG_DIR` replaces the config home
//! *wholesale*, and two of the things living there are not settings at all:
//!
//! - `CLAUDE.md` — the user-level memory. Claude Code loads it into the system
//!   prompt on every turn, which is why a rule written there survives a
//!   compaction that erases the conversation it was stated in.
//! - `agents/` — the operator's own subagent definitions.
//!
//! So a person who runs Claude Code directly has their standing instructions
//! applied on every turn, and the same person running it through this app had
//! them silently dropped. A field report spent three days watching a session
//! that was supposed to touch one platform wander onto three others after each
//! compaction; the rule it was supposed to follow was in exactly this layer.
//!
//! # What is mirrored, and what is deliberately not
//!
//! Only `CLAUDE.md` and `agents/`: content that instructs, and cannot reach
//! back out to change how the CLI is launched. **`settings.json` and
//! `.claude.json` are never copied** — overriding the bridge's env vars is the
//! very thing the isolation exists to prevent, and the MCP registry is the
//! other (copying it would put the app's MCP servers and the operator's into
//! one basket, which is the bug `agent_bridge`'s doc comment describes).
//!
//! # One-way, and re-done every launch
//!
//! The copy runs before each spawn, so edits to the real files take effect on
//! the next conversation. It never writes back: a `/memory` edit made inside
//! this app lands on the mirror, not on the operator's own file. That is the
//! conservative direction — this app silently rewriting a file the person
//! also uses outside it would be the worse surprise — but it does mean the two
//! can drift, which is why the mirror is refreshed rather than merged.

use std::path::{Path, PathBuf};

use tracing::{debug, warn};

/// The file and directory names carried over from the real config home.
const MIRRORED_FILES: [&str; 1] = ["CLAUDE.md"];
const MIRRORED_DIRS: [&str; 1] = ["agents"];

/// What a mirror pass moved, for logging and tests.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MirrorReport {
    /// Names copied in from the real config home.
    pub copied: Vec<String>,
    /// Names removed from the mirror because the source no longer has them.
    pub removed: Vec<String>,
}

impl MirrorReport {
    fn is_empty(&self) -> bool {
        self.copied.is_empty() && self.removed.is_empty()
    }
}

/// The config home Claude Code would use if this app were not involved.
///
/// Honours an operator-set `CLAUDE_CONFIG_DIR` — if they relocated their own
/// config home, that is where their `CLAUDE.md` lives, and reading `~/.claude`
/// instead would mirror an empty directory over the top of it. Our own spawn
/// env is built separately and never leaks into this process's environment.
pub(crate) fn user_claude_home() -> Option<PathBuf> {
    match std::env::var(dream_core_common::CLAUDE_CONFIG_DIR_ENV_KEY) {
        Ok(dir) if !dir.trim().is_empty() => Some(PathBuf::from(dir.trim())),
        _ => dirs::home_dir().map(|home| home.join(".claude")),
    }
}

/// Refresh the mirror of the operator's instruction files inside `bridge_home`.
///
/// Best-effort throughout: a missing source, an unreadable file or a failed
/// copy each degrade to "this item is not mirrored" with a warning, never to a
/// failed session. Losing a `CLAUDE.md` is worth a log line; refusing to start
/// the conversation over it is not.
pub(crate) fn mirror_user_claude_assets(bridge_home: &Path) -> MirrorReport {
    let Some(source) = user_claude_home() else {
        debug!("claude-bridge: no home directory; nothing to mirror");
        return MirrorReport::default();
    };
    mirror_from(&source, bridge_home)
}

/// The mirroring itself, with both ends given — the unit under test.
pub(crate) fn mirror_from(source: &Path, bridge_home: &Path) -> MirrorReport {
    let mut report = MirrorReport::default();

    // A bridge home that IS the real config home needs no mirror, and copying
    // a directory onto itself would be a good way to lose it.
    if paths_are_same(source, bridge_home) {
        debug!("claude-bridge: config home is the operator's own; nothing to mirror");
        return report;
    }

    for name in MIRRORED_FILES {
        let from = source.join(name);
        let to = bridge_home.join(name);
        if from.is_file() {
            match copy_if_changed(&from, &to) {
                Ok(true) => report.copied.push(name.to_owned()),
                Ok(false) => {}
                Err(error) => warn!(
                    error = %error,
                    from = %from.display(),
                    "claude-bridge: could not mirror the operator's instruction file"
                ),
            }
        } else if to.exists() {
            // The operator deleted theirs; a stale copy would keep instructing
            // the model with a rule they have withdrawn.
            match std::fs::remove_file(&to) {
                Ok(()) => report.removed.push(name.to_owned()),
                Err(error) => warn!(error = %error, path = %to.display(), "claude-bridge: stale mirror left in place"),
            }
        }
    }

    for name in MIRRORED_DIRS {
        let from = source.join(name);
        let to = bridge_home.join(name);
        if from.is_dir() {
            // Synced, not wiped and recopied. Still replace rather than merge
            // — a definition the operator deleted must not survive here — but
            // reached by removing what the source no longer has instead of by
            // removing everything. The real directory this mirrors held 230
            // agent files on one machine, and the whole of it was copied on
            // every single bridge env resolution, which is every runtime
            // ensure and restart.
            match sync_dir(&from, &to) {
                Ok(true) => report.copied.push(name.to_owned()),
                Ok(false) => {}
                Err(error) => warn!(
                    error = %error,
                    from = %from.display(),
                    "claude-bridge: could not mirror the operator's agents directory"
                ),
            }
        } else if to.exists() {
            match std::fs::remove_dir_all(&to) {
                Ok(()) => report.removed.push(name.to_owned()),
                Err(error) => warn!(error = %error, path = %to.display(), "claude-bridge: stale mirror left in place"),
            }
        }
    }

    if !report.is_empty() {
        debug!(
            copied = ?report.copied,
            removed = ?report.removed,
            "claude-bridge: mirrored the operator's own Claude instructions"
        );
    }
    report
}

/// Whether two paths name the same directory, as far as the filesystem will
/// say. Falls back to a literal comparison when either side cannot be
/// canonicalized (a bridge home that does not exist yet, most often).
fn paths_are_same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Copy `from` onto `to` unless `to` already holds it. Returns whether a copy
/// happened.
///
/// "Already holds it" is same length and a destination no older than the
/// source. `std::fs::copy` does not promise to carry the modification time
/// across, so this cannot compare the two for equality — but the mirror is
/// always written after the source is read, so a destination that is older
/// than its source means the source was touched since.
fn copy_if_changed(from: &Path, to: &Path) -> std::io::Result<bool> {
    if let (Ok(src), Ok(dst)) = (from.metadata(), to.metadata())
        && src.len() == dst.len()
        && let (Ok(src_at), Ok(dst_at)) = (src.modified(), dst.modified())
        && dst_at >= src_at
    {
        return Ok(false);
    }
    std::fs::copy(from, to)?;
    Ok(true)
}

/// Make `to` hold what `from` holds: copy what changed, drop what the source
/// no longer has. Returns whether anything changed.
fn sync_dir(from: &Path, to: &Path) -> std::io::Result<bool> {
    std::fs::create_dir_all(to)?;
    let mut changed = false;
    let mut kept = std::collections::HashSet::new();

    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let target = to.join(&name);
        kept.insert(name);
        // `file_type` does not follow symlinks, so a link to a directory is
        // copied as the file it points at rather than walked into — which also
        // means a link cycle cannot make this recurse forever.
        if entry.file_type()?.is_dir() {
            changed |= sync_dir(&entry.path(), &target)?;
        } else {
            if target.is_dir() {
                // The source replaced a directory with a file of the same
                // name; the stale directory has to go first.
                std::fs::remove_dir_all(&target)?;
                changed = true;
            }
            changed |= copy_if_changed(&entry.path(), &target)?;
        }
    }

    // Anything the source no longer has: this is what makes the mirror a
    // replacement rather than a merge.
    for entry in std::fs::read_dir(to)? {
        let entry = entry?;
        if kept.contains(&entry.file_name()) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
        changed = true;
    }

    Ok(changed)
}

#[cfg(test)]
#[path = "claude_user_assets_test.rs"]
mod claude_user_assets_test;
