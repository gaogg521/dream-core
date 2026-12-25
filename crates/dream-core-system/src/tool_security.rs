//! Local enforcement of the company's tool-call security policy.
//!
//! # Why this exists in the personal-edition crate
//!
//! An enterprise member on the desktop client runs their conversations on the
//! co-located backend, which is a personal build: every `#[cfg(feature =
//! "enterprise")]` gate — including the platform one that reads
//! `one_security_policy` — is not merely unused there, it is not compiled in.
//! So an administrator could set the strict tier, watch the member's client
//! receive all nine policy fields, and still have the agent run `rm -rf` and
//! reach the open internet, because nothing on that machine had ever heard of
//! the policy.
//!
//! Content inspection already solved the same problem the same way (see
//! `content_inspection.rs`): the decision has to be made where the tool call
//! is made, so the policy comes *down* and is evaluated locally. This is that
//! pattern applied to the other half of the policy.
//!
//! # What this does and does not cover
//!
//! Two of the three tool-call dimensions are pure functions of the policy and
//! are enforced here: the destructive-command block and the default-deny on
//! external network access.
//!
//! Terminal-tool **approval** is the third. It cannot be decided from a local
//! copy alone — it means "block until a human on the admin console decides",
//! which needs a round trip to the company server. What makes it enforceable
//! on a client is the enterprise upstream channel (`dream-core-app`'s
//! `enterprise_upstream`): the renderer pushes the server address and the
//! member's token here, and the gate holds the tool call while it drives the
//! company's own `/api/workflow/tasks` over that channel. The flag travels in
//! this policy so the gate knows the dimension is demanded; the *mechanism*
//! lives where the HTTP client lives. When the channel has not been synced
//! yet, the gate fails closed — the company asked for approval, so a silent
//! allow would be weaker than what the administrator configured.
//!
//! # What this is not
//!
//! Not a defence against a member who controls their own machine — the same
//! honest limit `content_inspection` states. It enforces the policy for
//! someone using the product as shipped, and that is the population the
//! policy is for.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// The subset of `one_security_policy` a client can act on by itself.
///
/// Deliberately not the whole DTO: fields the local backend cannot honour
/// (approval, the send-rate budget, message scanning — that last one is
/// content inspection's job and already delivered) are left out rather than
/// accepted and ignored, so a reader of this struct cannot mistake "stored
/// here" for "enforced here".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSecurityPolicy {
    /// Refuse commands containing any `blocked_command_patterns` entry.
    #[serde(default)]
    pub destructive_commands_blocked: bool,
    /// Case-insensitive substrings. Empty entries are ignored — an empty
    /// pattern matches everything, which is never what an administrator typing
    /// into a list meant.
    #[serde(default)]
    pub blocked_command_patterns: Vec<String>,
    /// Refuse tool calls that reach the network.
    #[serde(default)]
    pub external_network_denied_by_default: bool,
    /// Hosts the agent may reach. Empty = no host restriction.
    ///
    /// An allowlist, unlike every other field here: it says what is permitted
    /// rather than what is refused. A blocklist cannot express "this machine
    /// only talks to bilibili.com" — you would have to enumerate the internet.
    /// See [`host_is_allowed`] for the matching rule.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// Terminal tool calls must be approved by an administrator before they
    /// run (C0-1). Enforced by the gate through the enterprise upstream
    /// channel — a company server round trip, not a local decision.
    #[serde(default)]
    pub terminal_tools_require_approval: bool,
}

impl ToolSecurityPolicy {
    /// Whether this policy would demand anything at all.
    ///
    /// The default — every flag off — is the personal-edition posture, and the
    /// gate short-circuits on it so a standalone user pays nothing.
    pub fn is_permissive(&self) -> bool {
        !self.destructive_commands_blocked
            && !self.external_network_denied_by_default
            && !self.terminal_tools_require_approval
            && self.allowed_hosts.is_empty()
    }
}

/// Client-preference key the machine's own policy is stored under.
///
/// Per-user in the store, machine-wide in effect — the same shape the company
/// policy already has, and the honest one for a desktop install with one
/// person at the keyboard. A multi-user deployment that needs per-user rules
/// would need the gate to hold more than one, which nothing asks for yet.
pub const LOCAL_TOOL_POLICY_KEY: &str = "toolSecurityLocalPolicy";

/// What the person at this machine asked for, independent of any company.
///
/// Held in its own slot rather than merged into [`ToolSecurityPolicy`]: that one
/// is replaced wholesale on every sync from the company server, and an
/// all-default body is a legitimate "no enforcement" instruction there, so
/// anything merged in would be erased by the next sync. The two are evaluated
/// one after the other and neither can relax the other — a standalone user
/// gains a guardrail, an enterprise member cannot use it to loosen one.
///
/// This is the half that was missing: the gate has always been compiled into
/// the personal build and has always been asked on every tool call, but nothing
/// could put a rule into it except an enterprise sync. A standalone install
/// therefore ran with an empty policy forever, which reads from the outside as
/// "this product has no tool-call boundary at all".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalToolPolicy {
    /// Hosts the agent may reach from this machine. Empty = no restriction.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// Additional local exclusions. Never reinterpret existing allowlists.
    #[serde(default)]
    pub blocked_hosts: Vec<String>,
    /// Extra command substrings to refuse, case-insensitively.
    ///
    /// Separate from the company list so a sync cannot drop the user's own
    /// entries, and so the refusal can say which side asked for it.
    #[serde(default)]
    pub blocked_command_patterns: Vec<String>,
}

impl LocalToolPolicy {
    /// Whether this policy would demand anything at all.
    pub fn is_permissive(&self) -> bool {
        self.allowed_hosts.is_empty() && self.blocked_hosts.is_empty() && self.blocked_command_patterns.is_empty()
    }
}

/// Whether `host` is covered by one of `patterns`.
///
/// A pattern covers the host it names and everything under it:
/// `bilibili.com` covers `bilibili.com` and `member.bilibili.com`, but not
/// `notbilibili.com`. A leading `*.` is accepted and stripped, because that is
/// what people type — and read as the same rule, so `*.bilibili.com` still
/// covers the apex rather than silently excluding it, which is the surprise
/// that would make someone think the allowlist was broken.
///
/// Comparison is case-insensitive and ignores a trailing dot (`example.com.`
/// is the same host).
pub fn host_is_allowed(host: &str, patterns: &[String]) -> bool {
    let host = normalize_host(host);
    patterns.iter().any(|pattern| {
        let pattern = normalize_host(pattern.trim().trim_start_matches("*."));
        !pattern.is_empty() && (host == pattern || host.ends_with(&format!(".{pattern}")))
    })
}

fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_lowercase()
}

/// Every host named by a `scheme://host` URL in `text`, in order of appearance.
///
/// Deliberately only URLs with a scheme. A bare `member.bilibili.com` in a
/// shell line is indistinguishable from `config.release.json` or a version
/// string without guessing at TLDs, and a guardrail that refuses a command
/// because it mentioned a filename is worse than one with a stated blind spot.
/// That blind spot is in the refusal's own wording, so nobody has to infer it.
pub fn hosts_in_text(text: &str) -> Vec<String> {
    const SCHEME_SEP: &str = "://";
    let mut hosts = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(SCHEME_SEP) {
        let after = &rest[at + SCHEME_SEP.len()..];
        let authority: String = after
            .chars()
            .take_while(|c| {
                !c.is_whitespace() && !matches!(c, '/' | '?' | '#' | '"' | '\'' | '`' | '<' | '>' | ')' | ',')
            })
            .collect();
        // Strip userinfo and port: `user:pass@host:8080` -> `host`.
        let host = authority.rsplit('@').next().unwrap_or(&authority);
        let host = host.split(':').next().unwrap_or(host);
        if !host.is_empty() {
            hosts.push(host.to_owned());
        }
        rest = after;
    }
    hosts
}

/// Holds the distributed policy for this machine.
///
/// One instance per process, shared with the agent factory's gate. Starts
/// empty: a client that has never synced, or a standalone install that never
/// will, allows everything — the pre-existing behaviour.
#[derive(Debug, Default)]
pub struct ToolSecurityService {
    policy: RwLock<ToolSecurityPolicy>,
    local: RwLock<LocalToolPolicy>,
    /// Whether the stored local policy has been read yet.
    ///
    /// The service has no database of its own, so the gate loads the policy on
    /// its first call and records the fact here. Without this the first tool
    /// call of every process would run against an empty policy — which, for a
    /// guardrail, is the one moment it must not.
    local_loaded: AtomicBool,
}

impl ToolSecurityService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the policy wholesale.
    ///
    /// Replace rather than merge, and an all-default policy is a legitimate
    /// instruction: an administrator relaxing the tier has to be able to
    /// actually turn enforcement off, and a merge would make relaxation
    /// impossible to express.
    pub fn set_policy(&self, policy: ToolSecurityPolicy) {
        if let Ok(mut guard) = self.policy.write() {
            *guard = policy;
        }
    }

    pub fn policy(&self) -> ToolSecurityPolicy {
        self.policy.read().map(|guard| guard.clone()).unwrap_or_default()
    }

    /// Replace this machine's own policy. Same replace-not-merge reasoning as
    /// [`set_policy`](Self::set_policy): the user has to be able to clear a
    /// list, and a merge makes clearing inexpressible.
    pub fn set_local_policy(&self, policy: LocalToolPolicy) {
        if let Ok(mut guard) = self.local.write() {
            *guard = policy;
        }
        // An explicit write is the truth; no later load should replace it.
        self.local_loaded.store(true, Ordering::SeqCst);
    }

    /// Whether the stored local policy has been read (or explicitly set).
    pub fn local_policy_loaded(&self) -> bool {
        self.local_loaded.load(Ordering::SeqCst)
    }

    /// Record that the store held nothing, so the empty policy is an answer
    /// rather than "not read yet" and the lookup is not repeated per call.
    pub fn mark_local_policy_loaded(&self) {
        self.local_loaded.store(true, Ordering::SeqCst);
    }

    pub fn local_policy(&self) -> LocalToolPolicy {
        self.local.read().map(|guard| guard.clone()).unwrap_or_default()
    }

    /// `None` to allow, `Some(reason)` to refuse.
    ///
    /// The reason is shown to the member in the transcript, so it names the
    /// pattern that matched: "blocked by company policy" with nothing else
    /// leaves someone re-running the same command hoping for a different
    /// answer.
    pub fn check(&self, command_text: &str, is_network_fetch: bool) -> Option<String> {
        self.check_in_conversation(command_text, is_network_fetch, &[])
    }

    /// `None` to allow, `Some(reason)` to refuse.
    ///
    /// `conversation_hosts` is the allowlist this one conversation carries, if
    /// any. It is checked **in addition to** the machine-wide lists, never
    /// instead of them: a conversation is something the agent can be talked
    /// into creating, so letting one widen the machine's boundary would make
    /// the boundary decorative.
    pub fn check_in_conversation(
        &self,
        command_text: &str,
        is_network_fetch: bool,
        conversation_hosts: &[String],
    ) -> Option<String> {
        if let Some(reason) = self.check_company(command_text, is_network_fetch) {
            return Some(reason);
        }
        self.check_local(command_text, conversation_hosts)
    }

    fn check_company(&self, command_text: &str, is_network_fetch: bool) -> Option<String> {
        let policy = self.policy();
        if policy.is_permissive() {
            return None;
        }

        if is_network_fetch && policy.external_network_denied_by_default {
            return Some("blocked by company security policy (external network access denied by default)".to_owned());
        }

        if policy.destructive_commands_blocked {
            let haystack = command_text.to_lowercase();
            if let Some(pattern) = policy
                .blocked_command_patterns
                .iter()
                .find(|pattern| !pattern.is_empty() && haystack.contains(&pattern.to_lowercase()))
            {
                return Some(format!("blocked by company security policy (matches '{pattern}')"));
            }
        }

        if let Some(host) = first_disallowed_host(command_text, &policy.allowed_hosts) {
            return Some(format!(
                "blocked by company security policy (host '{host}' is not on the allowed list)"
            ));
        }

        None
    }

    /// The machine's own rules, plus this conversation's own allowlist.
    ///
    /// The refusal says "your own settings" rather than "company policy" — the
    /// two are configured in different places by different people, and a member
    /// who cannot tell which one refused cannot act on either.
    fn check_local(&self, command_text: &str, conversation_hosts: &[String]) -> Option<String> {
        let local = self.local_policy();
        if local.is_permissive() && conversation_hosts.is_empty() {
            return None;
        }

        let haystack = command_text.to_lowercase();
        if let Some(pattern) = local
            .blocked_command_patterns
            .iter()
            .find(|pattern| !pattern.trim().is_empty() && haystack.contains(&pattern.trim().to_lowercase()))
        {
            return Some(format!("blocked by your own tool rules (matches '{}')", pattern.trim()));
        }

        if !local.blocked_hosts.is_empty()
            && let Some(host) = hosts_in_text(command_text)
                .into_iter()
                .find(|host| host_is_allowed(host, &local.blocked_hosts))
        {
            return Some(format!(
                "blocked by your own tool rules: host '{host}' is on the blocked list."
            ));
        }

        if let Some(host) = first_disallowed_host(command_text, &local.allowed_hosts) {
            return Some(format!(
                "blocked by your own tool rules: host '{host}' is not on the allowed list. \
                 Only URLs with a scheme are inspected, so a bare hostname is not checked."
            ));
        }

        if let Some(host) = first_disallowed_host(command_text, conversation_hosts) {
            return Some(format!(
                "blocked by this conversation's allowed hosts: '{host}' is not on its list. \
                 Only URLs with a scheme are inspected, so a bare hostname is not checked."
            ));
        }

        None
    }
}

/// The first host named in `text` that `allowed` does not cover, if any.
///
/// An empty `allowed` means "no host restriction" and never refuses — the
/// allowlist has to be opt-in, or every existing install would lose the network
/// on upgrade.
fn first_disallowed_host(text: &str, allowed: &[String]) -> Option<String> {
    if allowed.iter().all(|pattern| pattern.trim().is_empty()) {
        return None;
    }
    hosts_in_text(text)
        .into_iter()
        .find(|host| !host_is_allowed(host, allowed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strict() -> ToolSecurityPolicy {
        ToolSecurityPolicy {
            destructive_commands_blocked: true,
            terminal_tools_require_approval: false,
            blocked_command_patterns: vec!["rm -rf".into(), "shutdown".into()],
            external_network_denied_by_default: true,
            allowed_hosts: Vec::new(),
        }
    }

    #[test]
    fn an_unsynced_machine_allows_everything() {
        let svc = ToolSecurityService::new();
        assert_eq!(svc.check("rm -rf /", false), None);
        assert_eq!(svc.check("curl example.com", true), None);
    }

    #[test]
    fn a_blocked_pattern_is_refused_and_named() {
        let svc = ToolSecurityService::new();
        svc.set_policy(strict());
        let refusal = svc.check("sudo RM -RF /var", false).expect("must refuse");
        assert!(
            refusal.contains("rm -rf"),
            "the reason must name the pattern: {refusal}"
        );
    }

    #[test]
    fn matching_is_case_insensitive_and_ignores_empty_patterns() {
        let svc = ToolSecurityService::new();
        svc.set_policy(ToolSecurityPolicy {
            destructive_commands_blocked: true,
            terminal_tools_require_approval: false,
            // An empty entry would otherwise match every command ever run.
            blocked_command_patterns: vec![String::new(), "MKFS".into()],
            external_network_denied_by_default: false,
            allowed_hosts: Vec::new(),
        });
        assert!(svc.check("mkfs.ext4 /dev/sda", false).is_some());
        assert_eq!(svc.check("echo hello", false), None);
    }

    #[test]
    fn network_calls_are_refused_only_when_the_policy_says_so() {
        let svc = ToolSecurityService::new();
        svc.set_policy(strict());
        assert!(svc.check("fetch", true).is_some());

        svc.set_policy(ToolSecurityPolicy {
            external_network_denied_by_default: false,
            ..strict()
        });
        assert_eq!(svc.check("fetch", true), None);
    }

    /// Relaxing the tier has to actually relax it. A merge-style update would
    /// leave the old flags standing and make "turn this off" unexpressible.
    #[test]
    fn relaxing_the_policy_turns_enforcement_off() {
        let svc = ToolSecurityService::new();
        svc.set_policy(strict());
        assert!(svc.check("rm -rf /", false).is_some());

        svc.set_policy(ToolSecurityPolicy::default());
        assert_eq!(svc.check("rm -rf /", false), None);
    }

    // ── Host allowlist ──────────────────────────────────────────────────

    fn hosts(patterns: &[&str]) -> Vec<String> {
        patterns.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn a_pattern_covers_the_host_it_names_and_everything_under_it() {
        let allowed = hosts(&["bilibili.com"]);
        assert!(host_is_allowed("bilibili.com", &allowed));
        assert!(host_is_allowed("member.bilibili.com", &allowed));
        assert!(host_is_allowed("a.b.bilibili.com", &allowed));
        // The suffix must sit on a label boundary, or `notbilibili.com` would
        // sail through an allowlist its owner never put it on.
        assert!(!host_is_allowed("notbilibili.com", &allowed));
        assert!(!host_is_allowed("bilibili.com.evil.test", &allowed));
    }

    #[test]
    fn a_leading_star_dot_reads_as_the_same_rule() {
        // People type `*.example.com` and mean the apex too. Excluding it would
        // look like the allowlist was simply broken.
        let allowed = hosts(&["*.bilibili.com"]);
        assert!(host_is_allowed("bilibili.com", &allowed));
        assert!(host_is_allowed("member.bilibili.com", &allowed));
    }

    #[test]
    fn host_matching_ignores_case_and_a_trailing_dot() {
        let allowed = hosts(&["  BiliBili.COM. "]);
        assert!(host_is_allowed("MEMBER.bilibili.com.", &allowed));
    }

    #[test]
    fn only_urls_with_a_scheme_are_read_as_hosts() {
        // A bare `member.bilibili.com` cannot be told apart from
        // `config.release.json` without guessing at TLDs, and refusing a
        // command because it mentioned a filename is the worse failure.
        assert_eq!(
            hosts_in_text("curl https://member.bilibili.com/x -d @config.release.json"),
            vec!["member.bilibili.com".to_owned()]
        );
        assert!(hosts_in_text("cat config.release.json").is_empty());
    }

    #[test]
    fn userinfo_and_ports_are_stripped_before_matching() {
        assert_eq!(
            hosts_in_text("curl http://user:pw@127.0.0.1:10086/command"),
            vec!["127.0.0.1".to_owned()]
        );
    }

    #[test]
    fn every_url_in_one_command_is_inspected() {
        // A command that reaches an allowed host and a disallowed one in the
        // same line must not pass on the strength of the first.
        let text = "curl https://api.bilibili.com/a && curl https://www.xiaoheihe.cn/b";
        assert_eq!(
            hosts_in_text(text),
            vec!["api.bilibili.com".to_owned(), "www.xiaoheihe.cn".to_owned()]
        );
        assert_eq!(
            first_disallowed_host(text, &hosts(&["bilibili.com"])).as_deref(),
            Some("www.xiaoheihe.cn")
        );
    }

    #[test]
    fn an_empty_allowlist_never_refuses() {
        // Opt-in: every existing install would otherwise lose the network the
        // moment it upgraded.
        assert_eq!(first_disallowed_host("curl https://anything.test/", &[]), None);
        assert_eq!(
            first_disallowed_host("curl https://anything.test/", &hosts(&["", "   "])),
            None
        );
    }

    // ── The machine's own policy ────────────────────────────────────────

    #[test]
    fn local_exclusions_are_opt_in_and_include_subdomains() {
        let svc = ToolSecurityService::new();
        let command = "open https://other.test https://sub.example.org/path";
        assert!(svc.check(command, true).is_none());
        svc.set_local_policy(LocalToolPolicy {
            blocked_hosts: hosts(&["Example.ORG."]),
            ..LocalToolPolicy::default()
        });
        assert!(svc.check(command, true).unwrap().contains("sub.example.org"));
        assert!(svc.check("open https://example.org", true).is_some());
        assert!(svc.check("open https://notexample.org", true).is_none());
        assert!(svc.check("open https://other.test", true).is_none());
    }

    #[test]
    fn local_exclusions_narrow_legacy_allowlists() {
        let mut policy: LocalToolPolicy = serde_json::from_str(r#"{"allowedHosts":["example.org"]}"#).unwrap();
        assert!(policy.blocked_hosts.is_empty());
        policy.blocked_hosts = hosts(&["private.example.org"]);
        assert_eq!(
            serde_json::to_value(&policy).unwrap()["blockedHosts"][0],
            "private.example.org"
        );
        let svc = ToolSecurityService::new();
        svc.set_local_policy(policy);
        assert!(svc.check("open https://private.example.org", true).is_some());
        assert!(svc.check("open https://public.example.org", true).is_none());
        assert!(svc.check("open https://other.test", true).is_some());
    }

    #[test]
    fn a_standalone_machine_can_now_set_a_rule_of_its_own() {
        // This is the gap: the gate has always run on every tool call, but
        // until now only an enterprise sync could put a rule into it.
        let svc = ToolSecurityService::new();
        svc.set_local_policy(LocalToolPolicy {
            allowed_hosts: hosts(&["bilibili.com"]),
            blocked_command_patterns: hosts(&["kimi-webbridge"]),
            ..LocalToolPolicy::default()
        });

        let refusal = svc
            .check("curl https://www.xiaoheihe.cn/post", true)
            .expect("an off-list host must be refused");
        assert!(refusal.contains("www.xiaoheihe.cn"), "{refusal}");
        assert!(
            refusal.contains("your own tool rules"),
            "the refusal must say which side asked for it: {refusal}"
        );
        assert!(
            refusal.contains("bare hostname is not checked"),
            "the blind spot belongs in the refusal, not in a doc nobody reads: {refusal}"
        );

        assert!(svc.check("kimi-webbridge.exe --serve", false).is_some());
        assert_eq!(svc.check("curl https://api.bilibili.com/x", true), None);
    }

    #[test]
    fn a_company_sync_cannot_erase_the_machines_own_rules() {
        // `set_policy` replaces the company policy wholesale, and an
        // all-default body is a legitimate "no enforcement" instruction there.
        // Anything merged into it would be gone on the next sync.
        let svc = ToolSecurityService::new();
        svc.set_local_policy(LocalToolPolicy {
            allowed_hosts: hosts(&["bilibili.com"]),
            ..LocalToolPolicy::default()
        });
        svc.set_policy(strict());
        svc.set_policy(ToolSecurityPolicy::default());

        assert!(
            svc.check("curl https://www.xiaoheihe.cn/", true).is_some(),
            "the user's own allowlist must survive a company policy reset"
        );
    }

    #[test]
    fn the_company_policy_is_answered_first() {
        // Both layers refuse this; the company's wording has to win, because
        // that is the one the member cannot change by themselves.
        let svc = ToolSecurityService::new();
        svc.set_policy(strict());
        svc.set_local_policy(LocalToolPolicy {
            blocked_command_patterns: hosts(&["rm -rf"]),
            ..LocalToolPolicy::default()
        });

        let refusal = svc.check("rm -rf /", false).expect("must refuse");
        assert!(refusal.contains("company security policy"), "{refusal}");
    }

    #[test]
    fn a_company_allowlist_is_enforced_too() {
        let svc = ToolSecurityService::new();
        svc.set_policy(ToolSecurityPolicy {
            allowed_hosts: hosts(&["bilibili.com"]),
            ..ToolSecurityPolicy::default()
        });
        let refusal = svc.check("curl https://evil.test/", true).expect("must refuse");
        assert!(refusal.contains("company security policy"), "{refusal}");
        assert_eq!(svc.check("curl https://bilibili.com/", true), None);
    }

    // ── Conversation scope ──────────────────────────────────────────────

    #[test]
    fn a_conversations_allowlist_narrows_but_cannot_widen() {
        let svc = ToolSecurityService::new();
        svc.set_local_policy(LocalToolPolicy {
            allowed_hosts: hosts(&["bilibili.com", "xiaohongshu.com"]),
            ..LocalToolPolicy::default()
        });

        // Narrower: this conversation is only allowed bilibili, so the
        // machine-wide xiaohongshu is refused here.
        let refusal = svc
            .check_in_conversation("curl https://www.xiaohongshu.com/", true, &hosts(&["bilibili.com"]))
            .expect("the conversation's own list must narrow the machine's");
        assert!(refusal.contains("this conversation's allowed hosts"), "{refusal}");

        // It cannot widen: a conversation is something the agent can be talked
        // into creating, so letting one add a host would make the machine's
        // boundary decorative.
        assert!(
            svc.check_in_conversation("curl https://evil.test/", true, &hosts(&["evil.test"]))
                .is_some(),
            "a conversation must not be able to add a host the machine refuses"
        );

        assert_eq!(
            svc.check_in_conversation("curl https://api.bilibili.com/", true, &hosts(&["bilibili.com"])),
            None
        );
    }

    #[test]
    fn a_conversation_list_alone_is_enough_to_restrict() {
        // No machine-wide policy at all, just this one conversation's scope.
        let svc = ToolSecurityService::new();
        assert!(
            svc.check_in_conversation("curl https://www.xiaoheihe.cn/", true, &hosts(&["bilibili.com"]))
                .is_some()
        );
        assert_eq!(
            svc.check_in_conversation("curl https://bilibili.com/", true, &hosts(&["bilibili.com"])),
            None
        );
    }
}
