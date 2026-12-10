//! The behaviour every [`EventStore`] backend must show. A backend's tests call [`run_all`] with a
//! constructor for a brand-new, empty store; the same assertions then run against the in-memory
//! reference and against PostgreSQL, so the two cannot drift apart. The first test pins the hash format
//! to vectors produced by an independent (Python) implementation of the same specification.
//!
//! This is test support: it panics with a message when a backend misbehaves.

#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

use crate::{
    genesis_hash, verify_partition, Clock, Command, EventStore, Expected, ManualClock, NewEvent,
    Outcome, StoreError,
};
use sov_evidence::Digest;

const T0: i64 = 1_700_000_000_000_000;

fn hex(d: Digest) -> String {
    d.to_hex()
}

fn event(kind: &str, schema: u32, payload: &[u8], valid: i64) -> NewEvent {
    NewEvent {
        event_type: kind.to_owned(),
        schema_version: schema,
        payload: payload.to_vec(),
        valid_time_us: valid,
    }
}

fn command(id: &str, stream: &str, expected: Expected, events: Vec<NewEvent>) -> Command {
    Command {
        command_id: id.to_owned(),
        actor: "u:ann".to_owned(),
        correlation_id: "corr".to_owned(),
        stream: stream.to_owned(),
        expected,
        events,
    }
}

/// Runs every conformance test; `fresh` builds a new, empty store driven by the given clock.
pub fn run_all<S: EventStore>(mut fresh: impl FnMut(ManualClock) -> S) {
    known_answer_hashes(&mut fresh);
    append_and_read_back(&mut fresh);
    expected_version_rules(&mut fresh);
    idempotent_retries(&mut fresh);
    failed_appends_leave_nothing(&mut fresh);
    bitemporal_reads(&mut fresh);
    recorded_time_never_goes_back(&mut fresh);
    partitions_are_independent(&mut fresh);
    malformed_commands_are_rejected(&mut fresh);
    a_long_history_verifies(&mut fresh);
    conditional_appends(&mut fresh);
}

fn known_answer_hashes<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let clock = ManualClock::new(T0 + 5_000_000);
    let mut s = fresh(clock.clone());
    assert_eq!(
        hex(genesis_hash("acme")),
        "828709b9a35ca326903ae9e13a6c1a74166cd499e006f62c2fe609c90885cd82"
    );
    assert_eq!(hex(s.head("acme").unwrap().hash), hex(genesis_hash("acme")));

    let mut c1 = command(
        "cmd-1",
        "acct-1",
        Expected::NoStream,
        vec![event("JournalPosted", 1, br#"{"amount":"100.00"}"#, T0)],
    );
    c1.correlation_id = String::from("corr-1");
    let r1 = s.append("acme", &c1).unwrap();
    assert_eq!(
        hex(r1.head),
        "3aef0a1b159e6ce963a99b14a724ef7c8dd7c01b89c3a9f17559decde87b4e1a"
    );

    clock.set(T0 + 6_000_000);
    let mut c2 = command(
        "cmd-2",
        "acct-1",
        Expected::Version(1),
        vec![
            event("JournalCorrected", 2, b"", -5),
            event("JournalPosted", 1, &[0, 255, 10], 0),
        ],
    );
    c2.actor = String::from("u:zo\u{eb}");
    c2.correlation_id = String::new();
    let r2 = s.append("acme", &c2).unwrap();
    assert_eq!((r2.first_seq, r2.last_seq, r2.stream_version), (2, 3, 3));
    assert_eq!(
        hex(r2.head),
        "52bf7a71c314e8695295db425c9cee8b3c6004c80c279a699cbf4d86923fb734"
    );
    let all = s.read_partition("acme", 0, 10).unwrap();
    assert_eq!(
        hex(all[1].hash),
        "497a2cebe4a6ff33c69ce4f5f9b49d4a2ec6f1b9f178b50a872d3c18a1f78e93"
    );
    verify_partition(&mut s, "acme").unwrap();
}

fn append_and_read_back<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let clock = ManualClock::new(T0);
    let mut s = fresh(clock);
    assert_eq!(s.head("p").unwrap().seq, 0);
    let r = s
        .append(
            "p",
            &command(
                "c1",
                "s1",
                Expected::Any,
                vec![event("A", 1, b"x", 10), event("B", 3, b"yy", 20)],
            ),
        )
        .unwrap();
    assert_eq!(
        (r.outcome, r.first_seq, r.last_seq, r.stream_version),
        (Outcome::Written, 1, 2, 2)
    );
    s.append(
        "p",
        &command("c2", "s2", Expected::Any, vec![event("C", 1, b"", 30)]),
    )
    .unwrap();
    s.append(
        "p",
        &command("c3", "s1", Expected::Any, vec![event("D", 1, b"z", 40)]),
    )
    .unwrap();

    let s1 = s.read_stream("p", "s1", 1).unwrap();
    assert_eq!(
        s1.iter().map(|e| e.stream_version).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(
        s1.iter().map(|e| e.event_type.as_str()).collect::<Vec<_>>(),
        vec!["A", "B", "D"]
    );
    assert_eq!(s1[1].schema_version, 3);
    assert_eq!(s1[1].payload, b"yy");
    assert_eq!((s1[0].batch_index, s1[1].batch_index), (0, 1));
    assert_eq!(s.read_stream("p", "s1", 3).unwrap().len(), 1);
    assert_eq!(s.read_stream("p", "nope", 1).unwrap().len(), 0);
    let page = s.read_partition("p", 1, 2).unwrap();
    assert_eq!(page.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![2, 3]);
    assert_eq!(s.head("p").unwrap().seq, 4);
    verify_partition(&mut s, "p").unwrap();
}

fn expected_version_rules<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let mut s = fresh(ManualClock::new(T0));
    let ev = || vec![event("A", 1, b"", 0)];
    assert!(matches!(
        s.append("p", &command("c1", "s", Expected::Version(1), ev())),
        Err(StoreError::WrongExpectedVersion { actual: 0, .. })
    ));
    s.append("p", &command("c2", "s", Expected::NoStream, ev()))
        .unwrap();
    assert!(matches!(
        s.append("p", &command("c3", "s", Expected::NoStream, ev())),
        Err(StoreError::WrongExpectedVersion { actual: 1, .. })
    ));
    assert!(matches!(
        s.append("p", &command("c4", "s", Expected::Version(0), ev())),
        Err(StoreError::WrongExpectedVersion { actual: 1, .. })
    ));
    s.append("p", &command("c5", "s", Expected::Version(1), ev()))
        .unwrap();
    s.append("p", &command("c6", "s", Expected::Any, ev()))
        .unwrap();
    assert_eq!(s.read_stream("p", "s", 1).unwrap().len(), 3);
}

fn idempotent_retries<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let clock = ManualClock::new(T0);
    let mut s = fresh(clock.clone());
    let c = command(
        "same",
        "s",
        Expected::NoStream,
        vec![event("A", 1, b"1", 5), event("B", 1, b"2", 6)],
    );
    let first = s.append("p", &c).unwrap();
    assert_eq!(first.outcome, Outcome::Written);
    clock.set(T0 + 999);
    // A retry is recognised even though the stream has moved on from what `expected` says.
    let again = s.append("p", &c).unwrap();
    assert_eq!(again.outcome, Outcome::Replayed);
    assert_eq!(
        (again.first_seq, again.last_seq, again.head),
        (first.first_seq, first.last_seq, first.head)
    );
    assert_eq!(s.head("p").unwrap().seq, 2, "nothing was written twice");
    let mut different = c.clone();
    different.events[1].payload = b"changed".to_vec();
    assert_eq!(
        s.append("p", &different),
        Err(StoreError::IdempotencyConflict("same".to_owned()))
    );
    let mut other_stream = c;
    other_stream.stream = String::from("t");
    assert!(matches!(
        s.append("p", &other_stream),
        Err(StoreError::IdempotencyConflict(_))
    ));
    assert_eq!(s.head("p").unwrap().seq, 2);
}

fn failed_appends_leave_nothing<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let mut s = fresh(ManualClock::new(T0));
    s.append(
        "p",
        &command("c1", "s", Expected::NoStream, vec![event("A", 1, b"", 0)]),
    )
    .unwrap();
    let before = s.head("p").unwrap();
    let bad = command(
        "c2",
        "s",
        Expected::Version(7),
        vec![event("B", 1, b"", 0), event("C", 1, b"", 0)],
    );
    assert!(s.append("p", &bad).is_err());
    assert_eq!(s.head("p").unwrap(), before);
    assert_eq!(s.read_stream("p", "s", 1).unwrap().len(), 1);
    // The failed command id was not consumed: it can be used again, correctly.
    let good = command("c2", "s", Expected::Version(1), vec![event("B", 1, b"", 0)]);
    assert_eq!(s.append("p", &good).unwrap().outcome, Outcome::Written);
}

fn bitemporal_reads<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let clock = ManualClock::new(1_000);
    let mut s = fresh(clock.clone());
    // Recorded at 1000: the balance was set on day 100.
    s.append(
        "p",
        &command(
            "c1",
            "acct",
            Expected::NoStream,
            vec![event("Set", 1, b"100", 100)],
        ),
    )
    .unwrap();
    // Recorded at 2000: a late entry about day 50 (valid earlier than what we already had).
    clock.set(2_000);
    s.append(
        "p",
        &command(
            "c2",
            "acct",
            Expected::Any,
            vec![event("Late", 1, b"50", 50)],
        ),
    )
    .unwrap();
    // Recorded at 3000: a correction valid from day 100.
    clock.set(3_000);
    s.append(
        "p",
        &command(
            "c3",
            "acct",
            Expected::Any,
            vec![event("Fix", 1, b"100b", 100)],
        ),
    )
    .unwrap();

    let kinds =
        |v: Vec<crate::StoredEvent>| v.into_iter().map(|e| e.event_type).collect::<Vec<_>>();
    // What we believed at time 1500 about day 100: only the first event.
    assert_eq!(
        kinds(s.as_of("p", "acct", 100, 1_500).unwrap()),
        vec!["Set"]
    );
    // At 2500 we also knew the late entry (valid at 50).
    assert_eq!(
        kinds(s.as_of("p", "acct", 100, 2_500).unwrap()),
        vec!["Set", "Late"]
    );
    // Asking about day 60 hides what is valid later, however recently it was learned.
    assert_eq!(
        kinds(s.as_of("p", "acct", 60, 9_999).unwrap()),
        vec!["Late"]
    );
    // Today's view includes the correction.
    assert_eq!(
        kinds(s.as_of("p", "acct", 100, 9_999).unwrap()),
        vec!["Set", "Late", "Fix"]
    );
    // Nothing was known before it was recorded.
    assert!(s.as_of("p", "acct", 1_000, 999).unwrap().is_empty());
    assert!(s.as_of("p", "other", 1_000, 9_999).unwrap().is_empty());
}

fn recorded_time_never_goes_back<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let clock = ManualClock::new(5_000);
    let mut s = fresh(clock.clone());
    s.append(
        "p",
        &command("c1", "s", Expected::Any, vec![event("A", 1, b"", 0)]),
    )
    .unwrap();
    clock.set(1_000); // the clock jumps back (a bad NTP step, a restored VM)
    s.append(
        "p",
        &command("c2", "s", Expected::Any, vec![event("B", 1, b"", 0)]),
    )
    .unwrap();
    clock.set(6_000);
    s.append(
        "p",
        &command("c3", "s", Expected::Any, vec![event("C", 1, b"", 0)]),
    )
    .unwrap();
    let times: Vec<i64> = s
        .read_stream("p", "s", 1)
        .unwrap()
        .iter()
        .map(|e| e.recorded_time_us)
        .collect();
    assert_eq!(times, vec![5_000, 5_000, 6_000]);
    assert_eq!(s.head("p").unwrap().recorded_time_us, 6_000);
    verify_partition(&mut s, "p").unwrap();
}

fn partitions_are_independent<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let mut s = fresh(ManualClock::new(T0));
    let ev = || vec![event("A", 1, b"", 0)];
    s.append("one", &command("c", "s", Expected::NoStream, ev()))
        .unwrap();
    // The same command id, stream and expectation are fine in another partition.
    let r = s
        .append("two", &command("c", "s", Expected::NoStream, ev()))
        .unwrap();
    assert_eq!((r.outcome, r.first_seq), (Outcome::Written, 1));
    assert_ne!(
        s.head("one").unwrap().hash,
        s.head("two").unwrap().hash,
        "different genesis, different chain"
    );
    assert_eq!(s.read_partition("one", 0, 10).unwrap().len(), 1);
    verify_partition(&mut s, "one").unwrap();
    verify_partition(&mut s, "two").unwrap();
}

fn malformed_commands_are_rejected<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let mut s = fresh(ManualClock::new(T0));
    let ok = command("c", "s", Expected::Any, vec![event("A", 1, b"", 0)]);
    let mut empty = ok.clone();
    empty.events.clear();
    assert!(matches!(s.append("p", &empty), Err(StoreError::Invalid(_))));
    let mut no_id = ok.clone();
    no_id.command_id.clear();
    assert!(matches!(s.append("p", &no_id), Err(StoreError::Invalid(_))));
    let mut v0 = ok.clone();
    v0.events[0].schema_version = 0;
    assert!(matches!(s.append("p", &v0), Err(StoreError::Invalid(_))));
    assert!(matches!(s.append("", &ok), Err(StoreError::Invalid(_))));
    assert_eq!(s.head("p").unwrap().seq, 0);
    // Strings with every kind of awkward character survive exactly.
    let mut odd = ok;
    odd.actor = String::from("u:\u{1F600} quote\"slash\\ tab\t nul-free");
    odd.events[0].payload = (0..=255u8).collect();
    s.append("p", &odd).unwrap();
    let back = &s.read_stream("p", "s", 1).unwrap()[0];
    assert_eq!(back.actor, odd.actor);
    assert_eq!(back.payload, odd.events[0].payload);
    verify_partition(&mut s, "p").unwrap();
}

fn a_long_history_verifies<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let clock = ManualClock::new(T0);
    let mut s = fresh(clock.clone());
    for i in 0..250u32 {
        clock.set(T0 + i64::from(i));
        let stream = format!("s{}", i % 7);
        let c = command(
            &format!("c{i}"),
            &stream,
            Expected::Any,
            vec![event("E", 1, &i.to_be_bytes(), i64::from(i))],
        );
        s.append("p", &c).unwrap();
    }
    let head = verify_partition(&mut s, "p").unwrap();
    assert_eq!(head.seq, 250);
    let streams: usize = (0..7)
        .map(|k| s.read_stream("p", &format!("s{k}"), 1).unwrap().len())
        .sum();
    assert_eq!(streams, 250);
}

/// Satisfies the compiler that [`Clock`] is used by this module's public signature.
#[allow(dead_code)]
fn _uses_clock<C: Clock>(_: C) {}

fn conditional_appends<S: EventStore>(fresh: &mut impl FnMut(ManualClock) -> S) {
    let mut s = fresh(ManualClock::new(T0));
    let ev = || vec![event("A", 1, b"x", 0)];
    // An empty partition is at 0.
    let first = command("c1", "s", Expected::Any, ev());
    let r1 = s.append_at("p", &first, 0).unwrap();
    assert_eq!((r1.outcome, r1.first_seq), (Outcome::Written, 1));
    // The partition has moved to 1: a writer that still believes it is at 0 is told so, and nothing is written.
    let second = command("c2", "s", Expected::Any, ev());
    assert_eq!(
        s.append_at("p", &second, 0),
        Err(StoreError::StaleHead {
            expected: 0,
            actual: 1
        })
    );
    assert_eq!(s.head("p").unwrap().seq, 1);
    // Refreshing and retrying with the right position works.
    assert_eq!(s.append_at("p", &second, 1).unwrap().last_seq, 2);
    // Too far ahead is also stale.
    assert_eq!(
        s.append_at("p", &command("c3", "s", Expected::Any, ev()), 9),
        Err(StoreError::StaleHead {
            expected: 9,
            actual: 2
        })
    );
    // A retry of an applied command is a replay whatever the head says (the lost-acknowledgement case).
    let again = s.append_at("p", &first, 0).unwrap();
    assert_eq!((again.outcome, again.first_seq), (Outcome::Replayed, 1));
    // Different content under a used command id is still a conflict, not a stale head.
    let mut changed = first.clone();
    changed.events[0].payload = b"other".to_vec();
    assert!(matches!(
        s.append_at("p", &changed, 0),
        Err(StoreError::IdempotencyConflict(_))
    ));
    // The head is checked before the stream's expected version.
    let wrong_version = command("c4", "s", Expected::Version(99), ev());
    assert!(matches!(
        s.append_at("p", &wrong_version, 0),
        Err(StoreError::StaleHead { .. })
    ));
    assert!(matches!(
        s.append_at("p", &wrong_version, 2),
        Err(StoreError::WrongExpectedVersion { .. })
    ));
    // Plain appends still work alongside, and a conditional one then sees the new head.
    s.append("p", &command("c5", "s", Expected::Any, ev()))
        .unwrap();
    assert!(matches!(
        s.append_at("p", &command("c6", "s", Expected::Any, ev()), 2),
        Err(StoreError::StaleHead { actual: 3, .. })
    ));
    verify_partition(&mut s, "p").unwrap();
}
