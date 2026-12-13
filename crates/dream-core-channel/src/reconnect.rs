//! Shared reconnect bookkeeping for plugins that hold a long-lived socket.
//!
//! Every WebSocket plugin runs the same loop: connect, serve until the socket
//! ends, reconnect with backoff, give up after a bounded number of consecutive
//! failures. Two things in that loop are easy to get wrong, and each one was
//! wrong in at least one plugin:
//!
//! 1. **A peer-initiated close is not an error.** Lark, DingTalk and Slack all
//!    hand out a ticket or URL that expires after hours of healthy service; the
//!    server then closes the socket and expects the client to re-register. A
//!    loop that treats "no error" as "we are done here" stops the plugin for
//!    good on a perfectly normal event. That is how a DingTalk connection meant
//!    to stay up registered 37 times over six days: each ticket expiry killed
//!    the plugin, and only a restart brought it back.
//! 2. **…but it is not always harmless either.** A server that accepts the
//!    socket and closes it immediately produces the same `Close` frame. A loop
//!    that resets its failure counter on every close never reaches its attempt
//!    cap and never backs off, so it hammers the platform's connection endpoint
//!    forever.
//!
//! Telling the two apart needs the one fact neither branch carried: how long
//! the connection lasted. [`connection_was_productive`] is that judgement, in
//! one place, so all four plugins answer it the same way.

use std::time::Duration;

/// How long a connection must last before a peer-initiated close counts as the
/// end of a healthy session rather than a server refusing to hold one.
pub const MIN_PRODUCTIVE_CONNECTION: Duration = Duration::from_secs(30);

/// Why a platform connection ended without raising an error.
///
/// Returning this instead of `Ok(())` forces the reconnect loop to say which
/// of the two it is handling — the distinction a bare `Ok(())` loses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListenOutcome {
    /// The platform closed the socket. Expected when a ticket or endpoint
    /// expires; the loop should reconnect.
    PeerClosed,
    /// Local shutdown was requested. The loop should exit.
    ShutdownRequested,
}

/// Whether a connection that the peer closed had served long enough to count
/// as a healthy session.
///
/// `true` → reset the failure counter and reconnect at once.
/// `false` → count it as a failure so the attempt cap and backoff still apply.
pub fn connection_was_productive(lived: Duration) -> bool {
    lived >= MIN_PRODUCTIVE_CONNECTION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_lived_session_closing_is_not_a_failure() {
        assert!(connection_was_productive(MIN_PRODUCTIVE_CONNECTION));
        assert!(connection_was_productive(Duration::from_secs(4 * 60 * 60)));
    }

    #[test]
    fn a_socket_closed_right_after_opening_counts_as_a_failure() {
        assert!(!connection_was_productive(Duration::ZERO));
        assert!(!connection_was_productive(Duration::from_millis(80)));
        assert!(!connection_was_productive(
            MIN_PRODUCTIVE_CONNECTION - Duration::from_millis(1)
        ));
    }
}
