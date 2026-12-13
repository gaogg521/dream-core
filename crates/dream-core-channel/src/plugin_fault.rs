//! Terminal-fault reporting from a plugin's background task.
//!
//! Every long-lived plugin runs its platform connection in a detached task
//! (WebSocket stream, long-poll loop). Those loops reconnect with backoff and
//! give up after a bounded number of consecutive failures.
//!
//! Before this module existed the give-up branch only logged and returned. The
//! task was gone, but nothing else changed: the plugin instance stayed in the
//! manager's map, `ChannelPlugin::status()` kept answering `Running`, and the
//! `channel_plugins.status` column kept saying `running` indefinitely. A
//! channel that had been dead for days still rendered as connected in Settings,
//! and no event ever told the UI otherwise.
//!
//! A [`PluginFaultReporter`] closes that loop. The plugin hands one to its
//! background task; the give-up branch calls [`PluginFaultReporter::report`],
//! which both flips the plugin's own status to `Error` (via
//! [`PluginFaultReporter::apply`]) and wakes the manager so it can persist the
//! status and broadcast it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;
use tracing::debug;

use crate::types::PluginStatus;

/// Lets a plugin's background task announce that it has stopped for good.
///
/// Cheap to clone — all clones share one fault flag and one delivery channel.
/// Reporting is idempotent: only the first fault of a plugin run is delivered,
/// so a loop with several give-up branches needs no coordination between them.
#[derive(Clone)]
pub struct PluginFaultReporter {
    faulted: Arc<AtomicBool>,
    tx: Option<mpsc::Sender<String>>,
}

impl PluginFaultReporter {
    /// Creates a reporter and the receiver that observes its first fault.
    ///
    /// The manager holds the receiver; the plugin passes clones of the reporter
    /// into its background task.
    pub fn channel() -> (Self, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel(1);
        let reporter = Self {
            faulted: Arc::new(AtomicBool::new(false)),
            tx: Some(tx),
        };
        (reporter, rx)
    }

    /// Creates a reporter with nobody listening.
    ///
    /// Used for plugins created outside the manager (credential tests, unit
    /// tests): [`apply`](Self::apply) still reflects a reported fault, but
    /// nothing is persisted or broadcast.
    pub fn detached() -> Self {
        Self {
            faulted: Arc::new(AtomicBool::new(false)),
            tx: None,
        }
    }

    /// Records that the plugin's background task has given up for good.
    ///
    /// Only the first call per plugin run has an effect. Never blocks, so
    /// reconnect loops can call it from any branch without awaiting.
    pub fn report(&self, reason: impl Into<String>) {
        if self.faulted.swap(true, Ordering::SeqCst) {
            return;
        }
        let reason = reason.into();
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        if let Err(e) = tx.try_send(reason) {
            debug!(error = %e, "no listener for channel plugin fault report");
        }
    }

    /// Whether the plugin's background task has reported a terminal fault.
    pub fn has_faulted(&self) -> bool {
        self.faulted.load(Ordering::SeqCst)
    }

    /// Rewrites a plugin's own lifecycle status to account for a dead task.
    ///
    /// A plugin sets `Running` in `start()` and never revisits it, so that
    /// field alone cannot describe a connection that later died. Only
    /// `Running` is rewritten: a plugin the user has since stopped should still
    /// read `Stopped`, and one that failed to initialize is already `Error`.
    pub fn apply(&self, status: PluginStatus) -> PluginStatus {
        if status == PluginStatus::Running && self.has_faulted() {
            PluginStatus::Error
        } else {
            status
        }
    }
}

impl Default for PluginFaultReporter {
    fn default() -> Self {
        Self::detached()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_running_plugin_reads_as_errored_once_its_task_gives_up() {
        let (reporter, mut rx) = PluginFaultReporter::channel();

        assert_eq!(reporter.apply(PluginStatus::Running), PluginStatus::Running);
        assert!(!reporter.has_faulted());

        reporter.report("max reconnect attempts reached");

        assert!(reporter.has_faulted());
        assert_eq!(reporter.apply(PluginStatus::Running), PluginStatus::Error);
        assert_eq!(rx.recv().await.as_deref(), Some("max reconnect attempts reached"));
    }

    #[tokio::test]
    async fn only_the_first_fault_of_a_run_is_delivered() {
        let (reporter, mut rx) = PluginFaultReporter::channel();

        // A loop with several give-up branches may report more than once; the
        // channel has capacity 1 and must not drop the first reason for a later
        // one, nor wake the manager twice for the same dead task.
        reporter.clone().report("registration failed");
        reporter.report("connection error");

        assert_eq!(rx.recv().await.as_deref(), Some("registration failed"));
        drop(reporter);
        assert_eq!(rx.recv().await, None);
    }

    #[test]
    fn a_fault_never_rewrites_a_status_other_than_running() {
        let reporter = PluginFaultReporter::detached();
        reporter.report("gave up");

        // The user may stop a plugin after its task died; it should read
        // `Stopped`, not `Error`.
        for status in [
            PluginStatus::Created,
            PluginStatus::Initializing,
            PluginStatus::Ready,
            PluginStatus::Starting,
            PluginStatus::Stopping,
            PluginStatus::Stopped,
            PluginStatus::Error,
        ] {
            assert_eq!(reporter.apply(status), status);
        }
    }

    #[test]
    fn a_detached_reporter_still_tracks_the_fault_flag() {
        let reporter = PluginFaultReporter::detached();
        assert_eq!(reporter.apply(PluginStatus::Running), PluginStatus::Running);
        reporter.report("gave up");
        assert_eq!(reporter.apply(PluginStatus::Running), PluginStatus::Error);
    }
}
