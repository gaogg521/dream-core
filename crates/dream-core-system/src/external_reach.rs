//! A per-conversation tally of the hosts its tool calls actually reached.
//!
//! The field report this answers (D5) is a user who watched his real Edge fill
//! with tabs: a third-party browser bridge opened one per `navigate`, and One
//! Work showed him nothing — not while it happened, not afterwards. The host
//! allowlist in [`crate::tool_security`] answers "can it"; this answers "did
//! it, and does the user know".
//!
//! Two deliberate choices:
//!
//! - **Memory, not the database.** This records every allowed tool call that
//!   names a URL. Writing a row each time would put a write on the hot path of
//!   the very sessions that misbehave — the report's own session made hundreds
//!   of calls, and one of the users this gate serves had a database already
//!   grown to 810 MB. A tally that survives a restart is not worth that.
//! - **First touch is the alarm.** A summary at the end tells the user what
//!   already happened; the moment a conversation reaches a host it has never
//!   reached before is when they can still stop it. The ledger reports that
//!   boundary so the caller can announce it, and stays quiet afterwards — one
//!   notice per host per conversation, not one per call.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

/// Distinct hosts kept per conversation.
///
/// Past this the tally keeps counting calls but stops learning new names. A
/// runaway loop is exactly the scenario this module exists for, so it must not
/// be the thing that grows memory without bound.
const MAX_HOSTS_PER_CONVERSATION: usize = 64;

/// Conversations kept at once. Beyond this the least recently active one is
/// dropped — its summary is gone, which is the right thing to lose first.
const MAX_CONVERSATIONS: usize = 256;

/// What one conversation has reached, as the user is shown it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationReach {
    /// Host -> how many allowed tool calls named it.
    pub hosts: BTreeMap<String, u64>,
    /// Allowed tool calls that named at least one host.
    pub calls: u64,
    /// True once `hosts` stopped accepting new names. Shown to the user,
    /// because "12 sites" and "at least 64 sites" are different answers.
    pub hosts_truncated: bool,
}

impl ConversationReach {
    /// Whether anything is worth showing.
    pub fn is_empty(&self) -> bool {
        self.calls == 0
    }
}

#[derive(Debug, Default)]
struct Entry {
    reach: ConversationReach,
    /// Monotonic tick of the last write, for eviction. Wall-clock would do,
    /// but a counter cannot go backwards when the machine's clock does.
    last_touch: u64,
}

/// Per-conversation external reach for this process.
///
/// One instance, shared with the tool-call gate and the route that reads it.
#[derive(Debug, Default)]
pub struct ExternalReachLedger {
    by_conversation: RwLock<HashMap<String, Entry>>,
    tick: std::sync::atomic::AtomicU64,
}

impl ExternalReachLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `conversation_id` was allowed a tool call naming `hosts`,
    /// and return the hosts it had never reached before.
    ///
    /// The return value is the alarm: empty means the user has already been
    /// told about every host in this call.
    pub fn record(&self, conversation_id: &str, hosts: &[String]) -> Vec<String> {
        if conversation_id.is_empty() || hosts.is_empty() {
            return Vec::new();
        }
        let tick = self.tick.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Ok(mut map) = self.by_conversation.write() else {
            // A poisoned lock must not take tool calls down with it: losing
            // the tally is a worse outcome than losing nothing at all, but it
            // is a far better one than refusing the call.
            return Vec::new();
        };

        if !map.contains_key(conversation_id) && map.len() >= MAX_CONVERSATIONS {
            evict_oldest(&mut map);
        }
        let entry = map.entry(conversation_id.to_owned()).or_default();
        entry.last_touch = tick;
        entry.reach.calls = entry.reach.calls.saturating_add(1);

        let mut first_touch = Vec::new();
        // One call naming a host twice is still one call that named it: the
        // count answers "how many calls named this host", so a command whose
        // text repeats the URL — a Bash call carries it in both its title and
        // its raw input — must not read as two separate touches.
        let mut seen_in_this_call = std::collections::HashSet::new();
        for host in hosts {
            let host = host.trim().trim_end_matches('.').to_lowercase();
            if host.is_empty() || !seen_in_this_call.insert(host.clone()) {
                continue;
            }
            match entry.reach.hosts.get_mut(&host) {
                Some(count) => *count = count.saturating_add(1),
                None => {
                    if entry.reach.hosts.len() >= MAX_HOSTS_PER_CONVERSATION {
                        entry.reach.hosts_truncated = true;
                        continue;
                    }
                    entry.reach.hosts.insert(host.clone(), 1);
                    first_touch.push(host);
                }
            }
        }
        first_touch
    }

    /// What this conversation has reached so far, or `None` when it has
    /// reached nothing this process remembers.
    pub fn summary(&self, conversation_id: &str) -> Option<ConversationReach> {
        let map = self.by_conversation.read().ok()?;
        map.get(conversation_id).map(|entry| entry.reach.clone())
    }

    /// Drop one conversation's tally. Used when the user clears it.
    pub fn forget(&self, conversation_id: &str) {
        if let Ok(mut map) = self.by_conversation.write() {
            map.remove(conversation_id);
        }
    }
}

fn evict_oldest(map: &mut HashMap<String, Entry>) {
    let oldest = map
        .iter()
        .min_by_key(|(_, entry)| entry.last_touch)
        .map(|(id, _)| id.clone());
    if let Some(oldest) = oldest {
        map.remove(&oldest);
    }
}

#[cfg(test)]
#[path = "external_reach_test.rs"]
mod external_reach_test;
