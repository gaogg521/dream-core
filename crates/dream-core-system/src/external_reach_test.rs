//! Tests for the per-conversation external-reach tally.
//!
//! What these pin down is the alarm's shape, not the arithmetic: a notice the
//! user gets once per host is useful, and one they get per call is noise they
//! will turn off — at which point the feature has done nothing.

use super::*;

fn hosts(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn a_host_is_announced_on_its_first_touch_and_never_again() {
    let ledger = ExternalReachLedger::new();

    let first = ledger.record("conv", &hosts(&["member.bilibili.com"]));
    assert_eq!(first, vec!["member.bilibili.com".to_owned()]);

    let second = ledger.record("conv", &hosts(&["member.bilibili.com"]));
    assert!(
        second.is_empty(),
        "a host already announced must not be announced again, or the notice becomes noise"
    );

    let reach = ledger.summary("conv").expect("conversation was recorded");
    assert_eq!(reach.calls, 2);
    assert_eq!(reach.hosts.get("member.bilibili.com"), Some(&2));
}

#[test]
fn a_new_host_in_a_conversation_that_already_reached_others_is_still_announced() {
    let ledger = ExternalReachLedger::new();
    ledger.record("conv", &hosts(&["member.bilibili.com"]));

    // This is the field report's shape: a session told to stay on one platform
    // reaches a second one. The whole point is that this says something.
    let announced = ledger.record("conv", &hosts(&["www.xiaohongshu.com"]));
    assert_eq!(announced, vec!["www.xiaohongshu.com".to_owned()]);
}

#[test]
fn hosts_are_compared_case_insensitively_and_without_a_trailing_dot() {
    let ledger = ExternalReachLedger::new();
    ledger.record("conv", &hosts(&["Member.BiliBili.com"]));

    let announced = ledger.record("conv", &hosts(&["member.bilibili.com."]));
    assert!(
        announced.is_empty(),
        "`Member.BiliBili.com` and `member.bilibili.com.` are one host; announcing twice would \
         teach the user the notice is unreliable"
    );
    let reach = ledger.summary("conv").expect("conversation was recorded");
    assert_eq!(reach.hosts.len(), 1);
    assert_eq!(reach.hosts.get("member.bilibili.com"), Some(&2));
}

#[test]
fn each_conversation_keeps_its_own_tally() {
    let ledger = ExternalReachLedger::new();
    ledger.record("conv-a", &hosts(&["a.example"]));

    let announced = ledger.record("conv-b", &hosts(&["a.example"]));
    assert_eq!(
        announced,
        vec!["a.example".to_owned()],
        "a host another conversation reached is still new to this one — the scope the user reasons \
         about is the session"
    );
    assert_eq!(ledger.summary("conv-a").expect("recorded").calls, 1);
    assert_eq!(ledger.summary("conv-b").expect("recorded").calls, 1);
}

#[test]
fn a_call_naming_no_host_records_nothing() {
    let ledger = ExternalReachLedger::new();
    assert!(ledger.record("conv", &[]).is_empty());
    assert!(
        ledger.summary("conv").is_none(),
        "`ls` and `cargo build` must not create a tally; the summary counts calls that went out"
    );
}

#[test]
fn a_call_with_no_conversation_is_dropped_rather_than_pooled() {
    let ledger = ExternalReachLedger::new();
    assert!(ledger.record("", &hosts(&["a.example"])).is_empty());
    assert!(
        ledger.summary("").is_none(),
        "an empty id is absence, not a conversation every caller without one shares"
    );
}

#[test]
fn a_runaway_conversation_stops_learning_names_but_says_so() {
    let ledger = ExternalReachLedger::new();
    for index in 0..MAX_HOSTS_PER_CONVERSATION {
        ledger.record("conv", &hosts(&[&format!("host{index}.example")]));
    }
    let reach = ledger.summary("conv").expect("recorded");
    assert_eq!(reach.hosts.len(), MAX_HOSTS_PER_CONVERSATION);
    assert!(!reach.hosts_truncated);

    let announced = ledger.record("conv", &hosts(&["one-too-many.example"]));
    assert!(
        announced.is_empty(),
        "a host that was not kept must not be announced as kept"
    );

    let reach = ledger.summary("conv").expect("recorded");
    assert_eq!(reach.hosts.len(), MAX_HOSTS_PER_CONVERSATION);
    assert!(
        reach.hosts_truncated,
        "`12 sites` and `at least 64 sites` are different answers; the summary must not pass the \
         second off as the first"
    );
    assert_eq!(reach.calls, MAX_HOSTS_PER_CONVERSATION as u64 + 1);
}

#[test]
fn the_oldest_conversation_is_dropped_once_too_many_are_held() {
    let ledger = ExternalReachLedger::new();
    for index in 0..MAX_CONVERSATIONS {
        ledger.record(&format!("conv-{index}"), &hosts(&["a.example"]));
    }
    // Touch the first one so it is no longer the least recently active.
    ledger.record("conv-0", &hosts(&["b.example"]));
    ledger.record("conv-new", &hosts(&["c.example"]));

    assert!(
        ledger.summary("conv-0").is_some(),
        "the recently active one must survive"
    );
    assert!(ledger.summary("conv-new").is_some());
    assert!(
        ledger.summary("conv-1").is_none(),
        "the least recently active conversation is the one to drop"
    );
}

#[test]
fn forgetting_a_conversation_clears_it_and_lets_its_hosts_announce_again() {
    let ledger = ExternalReachLedger::new();
    ledger.record("conv", &hosts(&["a.example"]));
    ledger.forget("conv");

    assert!(ledger.summary("conv").is_none());
    assert_eq!(
        ledger.record("conv", &hosts(&["a.example"])),
        vec!["a.example".to_owned()],
        "after the user clears the tally the next touch is a first touch again"
    );
}

#[test]
fn one_call_naming_a_host_twice_counts_it_once() {
    // A Bash tool call carries its command in both the title and the raw
    // input, so the flattened text names the same URL twice. Counting that as
    // two touches was wrong on the ledger's own terms — the count is "how many
    // calls named it" — and it showed up as `calls: 1, hosts: {x: 2}` on a
    // real session before this was fixed.
    let ledger = ExternalReachLedger::new();
    let announced = ledger.record("conv", &hosts(&["a.example", "a.example"]));

    assert_eq!(announced, vec!["a.example".to_owned()], "one notice, not two");
    let reach = ledger.summary("conv").expect("recorded");
    assert_eq!(reach.calls, 1);
    assert_eq!(reach.hosts.get("a.example"), Some(&1));
}

#[test]
fn two_hosts_in_one_call_are_both_counted() {
    let ledger = ExternalReachLedger::new();
    let announced = ledger.record("conv", &hosts(&["a.example", "b.example", "a.example"]));

    assert_eq!(announced.len(), 2, "de-duplication must not drop a genuinely new host");
    let reach = ledger.summary("conv").expect("recorded");
    assert_eq!(reach.hosts.get("a.example"), Some(&1));
    assert_eq!(reach.hosts.get("b.example"), Some(&1));
}
