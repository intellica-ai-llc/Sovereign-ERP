//! Append-only, bitemporal, hash-chained event store (ADR eng-0018).
//!
//! Every fact in the system is an immutable event appended to a **partition** (a tenant or a cell;
//! chains are per partition so partitions never contend). This crate defines the contract
//! ([`EventStore`]), the exact bytes that are hashed, a verifier ([`ChainVerifier`]) that re-checks a
//! stored history using nothing but SHA-256, and a reference implementation
//! ([`memory::MemoryStore`]). The PostgreSQL backend lives in its own crate so that this one keeps no
//! third-party dependency (ADR eng-0003); the verifier is what makes that safe: a driver or a database
//! that drops, reorders or alters events is detected here, not trusted.
//!
//! # Two times
//! * **Valid time** is when the thing happened in the world; the caller supplies it and may supply a
//!   time in the past (a late entry, a correction).
//! * **Recorded time** is when the store learned of it; the *store* assigns it, from an injected
//!   [`Clock`], and it never goes backwards within a partition.
//!
//! History is never edited. A correction is a new event recorded later and valid earlier. "What did we
//! believe at time K about the world at time V" is [`EventStore::as_of`].
//!
//! # The chain
//! Event *n* of a partition is hashed together with the hash of event *n−1*; the first event chains to
//! a per-partition genesis hash. [`event_hash`] fixes the byte layout (domain-separated, every
//! variable-length field length-prefixed, integers big-endian) so an independent implementation can
//! reproduce it; the known-answer vectors in the conformance suite were produced by one.

use sov_evidence::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;

pub mod conformance;
pub mod memory;

/// Domain separator hashed before every event.
pub const EVENT_DOMAIN: &[u8] = b"SOV-EVENT-v1\0";
/// Domain separator hashed before a partition name to make its genesis hash.
pub const GENESIS_DOMAIN: &[u8] = b"SOV-GENESIS-v1\0";

/// Source of recorded time, in microseconds since the Unix epoch. Injected so that tests and the
/// deterministic simulator never read the wall clock.
pub trait Clock {
    /// Current time in microseconds since the Unix epoch.
    fn now_us(&mut self) -> i64;
}

/// A hand-set clock that can be shared between a test and the store it drives.
#[derive(Clone, Debug)]
pub struct ManualClock(std::sync::Arc<std::sync::atomic::AtomicI64>);

impl ManualClock {
    /// A clock showing `start_us`.
    #[must_use]
    pub fn new(start_us: i64) -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicI64::new(
            start_us,
        )))
    }

    /// Sets the time.
    pub fn set(&self, us: i64) {
        self.0.store(us, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_us(&mut self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The hash a partition's first event chains to.
#[must_use]
pub fn genesis_hash(partition: &str) -> Digest {
    let mut h = Sha256::new();
    h.update(GENESIS_DOMAIN);
    h.update(partition.as_bytes());
    h.finalize()
}

/// What the caller asserts about a stream's current version before appending (optimistic concurrency).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expected {
    /// No assertion.
    Any,
    /// The stream must not exist yet.
    NoStream,
    /// The stream must be at exactly this version.
    Version(u64),
}

/// One event as supplied by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEvent {
    /// Type name, for example `JournalPosted`.
    pub event_type: String,
    /// Version of the payload's schema (at least 1); old versions are upcast on read, never rewritten.
    pub schema_version: u32,
    /// Opaque payload bytes.
    pub payload: Vec<u8>,
    /// When it happened in the world, microseconds since the Unix epoch.
    pub valid_time_us: i64,
}

/// A command's events, appended atomically to one stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// Unique per partition; a retry with the same id is recognised and not applied twice.
    pub command_id: String,
    /// Who did it.
    pub actor: String,
    /// Groups related commands (may be empty).
    pub correlation_id: String,
    /// The stream (aggregate) the events belong to.
    pub stream: String,
    /// The concurrency assertion.
    pub expected: Expected,
    /// The events, in order; at least one.
    pub events: Vec<NewEvent>,
}

/// An event as stored: the caller's fields plus what the store assigned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredEvent {
    /// Position in the partition, starting at 1 with no gaps.
    pub seq: u64,
    /// The stream.
    pub stream: String,
    /// Position in the stream, starting at 1 with no gaps.
    pub stream_version: u64,
    /// Type name.
    pub event_type: String,
    /// Payload schema version.
    pub schema_version: u32,
    /// Payload.
    pub payload: Vec<u8>,
    /// When it happened.
    pub valid_time_us: i64,
    /// When the store recorded it.
    pub recorded_time_us: i64,
    /// Who did it.
    pub actor: String,
    /// Correlation id.
    pub correlation_id: String,
    /// The command it came from.
    pub command_id: String,
    /// Position within the command's batch, from 0.
    pub batch_index: u32,
    /// Hash of the previous event (or the genesis hash).
    pub prev_hash: Digest,
    /// This event's hash.
    pub hash: Digest,
}

fn put_bytes(h: &mut Sha256, b: &[u8]) {
    h.update(&(b.len() as u64).to_be_bytes());
    h.update(b);
}

/// The hash of `e` within `partition`, computed from every field except `e.hash`. This function *is*
/// the format; change it and every stored chain becomes unverifiable, so it is pinned by known-answer
/// vectors produced by an independent implementation.
#[must_use]
pub fn event_hash(partition: &str, e: &StoredEvent) -> Digest {
    let mut h = Sha256::new();
    h.update(EVENT_DOMAIN);
    put_bytes(&mut h, partition.as_bytes());
    h.update(&e.seq.to_be_bytes());
    put_bytes(&mut h, e.stream.as_bytes());
    h.update(&e.stream_version.to_be_bytes());
    put_bytes(&mut h, e.event_type.as_bytes());
    h.update(&e.schema_version.to_be_bytes());
    h.update(&e.valid_time_us.to_be_bytes());
    h.update(&e.recorded_time_us.to_be_bytes());
    put_bytes(&mut h, e.actor.as_bytes());
    put_bytes(&mut h, e.correlation_id.as_bytes());
    put_bytes(&mut h, e.command_id.as_bytes());
    h.update(&e.batch_index.to_be_bytes());
    put_bytes(&mut h, &e.payload);
    h.update(&e.prev_hash.0);
    h.finalize()
}

/// Whether an append wrote new events or recognised a retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// New events were written.
    Written,
    /// The command id was already applied with identical content; nothing was written.
    Replayed,
}

/// The result of an append.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// Written or replayed.
    pub outcome: Outcome,
    /// Partition position of the command's first event.
    pub first_seq: u64,
    /// Partition position of the command's last event.
    pub last_seq: u64,
    /// The stream's version after the command.
    pub stream_version: u64,
    /// Hash of the command's last event.
    pub head: Digest,
}

/// The newest position of a partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// Position of the newest event; 0 for an empty partition.
    pub seq: u64,
    /// Its hash; the genesis hash for an empty partition.
    pub hash: Digest,
    /// Its recorded time; 0 for an empty partition.
    pub recorded_time_us: i64,
}

/// Why a store operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// The stream was not at the version the caller expected.
    WrongExpectedVersion {
        /// What the caller asserted.
        expected: Expected,
        /// What the stream actually was (0 if it does not exist).
        actual: u64,
    },
    /// A conditional append found the partition had moved on: the caller's view is stale and must be
    /// refreshed before retrying.
    StaleHead {
        /// The position the caller expected the partition to be at.
        expected: u64,
        /// Where the partition actually is.
        actual: u64,
    },
    /// The command id was used before with different content.
    IdempotencyConflict(String),
    /// The command was malformed; the text says how.
    Invalid(String),
    /// Stored history failed verification.
    Corrupt(ChainError),
    /// The backend failed (connection, disk, protocol).
    Backend(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongExpectedVersion { expected, actual } => {
                write!(
                    f,
                    "wrong expected version: wanted {expected:?}, stream is at {actual}"
                )
            }
            Self::StaleHead { expected, actual } => {
                write!(
                    f,
                    "stale head: expected the partition at {expected}, it is at {actual}"
                )
            }
            Self::IdempotencyConflict(id) => {
                write!(
                    f,
                    "command {id:?} was already applied with different content"
                )
            }
            Self::Invalid(why) => write!(f, "invalid command: {why}"),
            Self::Corrupt(e) => write!(f, "stored history is corrupt: {e}"),
            Self::Backend(why) => write!(f, "backend failure: {why}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Checks a command before any backend sees it, so every backend rejects the same things.
///
/// # Errors
/// [`StoreError::Invalid`] naming the first problem.
pub fn validate(partition: &str, c: &Command) -> Result<(), StoreError> {
    let bad = |why: &str| Err(StoreError::Invalid(why.to_owned()));
    if partition.is_empty() {
        return bad("partition is empty");
    }
    if c.command_id.is_empty() {
        return bad("command_id is empty");
    }
    if c.stream.is_empty() {
        return bad("stream is empty");
    }
    if c.events.is_empty() {
        return bad("a command needs at least one event");
    }
    if u32::try_from(c.events.len()).is_err() {
        return bad("too many events in one command");
    }
    for e in &c.events {
        if e.event_type.is_empty() {
            return bad("event_type is empty");
        }
        if e.schema_version == 0 {
            return bad("schema_version must be at least 1");
        }
    }
    Ok(())
}

/// Whether a stored command's events are exactly what `c` would write (used for retries).
#[must_use]
pub fn same_command(stored: &[StoredEvent], c: &Command) -> bool {
    stored.len() == c.events.len()
        && stored.iter().zip(&c.events).all(|(s, e)| {
            s.stream == c.stream
                && s.actor == c.actor
                && s.correlation_id == c.correlation_id
                && s.event_type == e.event_type
                && s.schema_version == e.schema_version
                && s.payload == e.payload
                && s.valid_time_us == e.valid_time_us
        })
}

/// The contract every backend implements. All methods take `&mut self` so that a backend may own a
/// connection.
pub trait EventStore {
    /// Appends a command's events atomically to its stream, or recognises a retry.
    ///
    /// # Errors
    /// See [`StoreError`]. On any error nothing was written.
    fn append(&mut self, partition: &str, command: &Command) -> Result<Receipt, StoreError>;

    /// Like [`EventStore::append`], but only if the partition's newest position is exactly
    /// `head_seq`; otherwise [`StoreError::StaleHead`]. This is how a writer that keeps a derived view
    /// (a ledger's balances) stays correct when other writers exist: it decided on the state at
    /// `head_seq`, and the append succeeds only if nothing has been added since. Order of checks: a
    /// retry of an already-applied command is recognised first (and succeeds as a replay whatever the
    /// head), then the head, then the stream's expected version.
    ///
    /// # Errors
    /// As [`EventStore::append`], plus [`StoreError::StaleHead`].
    fn append_at(
        &mut self,
        partition: &str,
        command: &Command,
        head_seq: u64,
    ) -> Result<Receipt, StoreError>;

    /// A stream's events with `stream_version >= from_version`, in order.
    ///
    /// # Errors
    /// [`StoreError::Backend`] if the backend fails.
    fn read_stream(
        &mut self,
        partition: &str,
        stream: &str,
        from_version: u64,
    ) -> Result<Vec<StoredEvent>, StoreError>;

    /// Up to `limit` events of the partition with `seq > after_seq`, in order.
    ///
    /// # Errors
    /// [`StoreError::Backend`] if the backend fails.
    fn read_partition(
        &mut self,
        partition: &str,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StoreError>;

    /// The partition's newest position.
    ///
    /// # Errors
    /// [`StoreError::Backend`] if the backend fails.
    fn head(&mut self, partition: &str) -> Result<Head, StoreError>;

    /// A stream as it was believed at `known_at_us` about the world at `valid_at_us`: events with
    /// `recorded_time_us <= known_at_us` and `valid_time_us <= valid_at_us`, in stream order.
    ///
    /// # Errors
    /// [`StoreError::Backend`] if the backend fails.
    fn as_of(
        &mut self,
        partition: &str,
        stream: &str,
        valid_at_us: i64,
        known_at_us: i64,
    ) -> Result<Vec<StoredEvent>, StoreError>;
}

/// What a failed verification found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainError {
    /// Position of the first bad event.
    pub seq: u64,
    /// What was wrong.
    pub problem: ChainProblem,
}

/// The ways a stored history can be wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainProblem {
    /// A position is missing or repeated.
    SequenceGap,
    /// An event does not chain to the one before it.
    BrokenLink,
    /// An event's stored hash is not the hash of its contents.
    HashMismatch,
    /// Recorded time went backwards.
    TimeWentBackwards,
    /// A stream's versions are not 1, 2, 3 without gaps.
    StreamVersionGap,
}

impl fmt::Display for ChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event {}: {:?}", self.seq, self.problem)
    }
}

impl std::error::Error for ChainError {}

/// Re-checks a partition's history from its first event, one event at a time, using only SHA-256.
#[derive(Debug)]
pub struct ChainVerifier {
    partition: String,
    next_seq: u64,
    prev: Digest,
    last_recorded: i64,
    versions: HashMap<String, u64>,
}

impl ChainVerifier {
    /// A verifier expecting the partition's first event.
    #[must_use]
    pub fn new(partition: &str) -> Self {
        Self {
            partition: partition.to_owned(),
            next_seq: 1,
            prev: genesis_hash(partition),
            last_recorded: i64::MIN,
            versions: HashMap::new(),
        }
    }

    /// Checks the next event.
    ///
    /// # Errors
    /// [`ChainError`] describing the first problem; the verifier should not be used afterwards.
    pub fn push(&mut self, e: &StoredEvent) -> Result<(), ChainError> {
        let fail = |problem| {
            Err(ChainError {
                seq: e.seq,
                problem,
            })
        };
        if e.seq != self.next_seq {
            return fail(ChainProblem::SequenceGap);
        }
        if e.prev_hash != self.prev {
            return fail(ChainProblem::BrokenLink);
        }
        if event_hash(&self.partition, e) != e.hash {
            return fail(ChainProblem::HashMismatch);
        }
        if e.recorded_time_us < self.last_recorded {
            return fail(ChainProblem::TimeWentBackwards);
        }
        let expected_version = self.versions.get(&e.stream).copied().unwrap_or(0) + 1;
        if e.stream_version != expected_version {
            return fail(ChainProblem::StreamVersionGap);
        }
        self.versions.insert(e.stream.clone(), e.stream_version);
        self.next_seq += 1;
        self.prev = e.hash;
        self.last_recorded = e.recorded_time_us;
        Ok(())
    }

    /// The head the verified prefix ends at.
    #[must_use]
    pub fn head(&self) -> Head {
        Head {
            seq: self.next_seq - 1,
            hash: self.prev,
            recorded_time_us: if self.next_seq == 1 {
                0
            } else {
                self.last_recorded
            },
        }
    }
}

/// Reads a whole partition from `store` in pages and verifies it.
///
/// # Errors
/// [`StoreError::Corrupt`] if the history fails verification; [`StoreError::Backend`] if reading fails;
/// and also `Corrupt` if the stored head does not match the verified one.
pub fn verify_partition<S: EventStore + ?Sized>(
    store: &mut S,
    partition: &str,
) -> Result<Head, StoreError> {
    const PAGE: usize = 1000;
    let mut verifier = ChainVerifier::new(partition);
    let mut after = 0u64;
    loop {
        let page = store.read_partition(partition, after, PAGE)?;
        if page.is_empty() {
            break;
        }
        for e in &page {
            verifier.push(e).map_err(StoreError::Corrupt)?;
        }
        after = page.last().map_or(after, |e| e.seq);
    }
    let head = verifier.head();
    let stored = store.head(partition)?;
    if stored.seq != head.seq || stored.hash != head.hash {
        return Err(StoreError::Corrupt(ChainError {
            seq: head.seq,
            problem: ChainProblem::BrokenLink,
        }));
    }
    Ok(head)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn ev(seq: u64, stream: &str, version: u64, prev: Digest, recorded: i64) -> StoredEvent {
        let mut e = StoredEvent {
            seq,
            stream: stream.to_owned(),
            stream_version: version,
            event_type: "T".to_owned(),
            schema_version: 1,
            payload: vec![1, 2, 3],
            valid_time_us: 0,
            recorded_time_us: recorded,
            actor: "a".to_owned(),
            correlation_id: String::new(),
            command_id: format!("c{seq}"),
            batch_index: 0,
            prev_hash: prev,
            hash: Digest([0; 32]),
        };
        e.hash = event_hash("p", &e);
        e
    }

    fn chain(n: u64) -> Vec<StoredEvent> {
        let mut out: Vec<StoredEvent> = Vec::new();
        for i in 1..=n {
            let prev = out.last().map_or_else(|| genesis_hash("p"), |e| e.hash);
            out.push(ev(i, "s", i, prev, i64::try_from(i).unwrap() * 10));
        }
        out
    }

    fn check(events: &[StoredEvent]) -> Result<Head, ChainError> {
        let mut v = ChainVerifier::new("p");
        for e in events {
            v.push(e)?;
        }
        Ok(v.head())
    }

    #[test]
    fn a_good_chain_verifies_and_reports_its_head() {
        let events = chain(5);
        let head = check(&events).unwrap();
        assert_eq!((head.seq, head.hash), (5, events[4].hash));
        assert_eq!(check(&[]).unwrap().seq, 0);
    }

    #[test]
    fn every_kind_of_tampering_is_detected_at_the_right_event() {
        let good = chain(5);
        let mut altered = good.clone();
        altered[2].payload.push(9);
        assert_eq!(
            check(&altered).unwrap_err(),
            ChainError {
                seq: 3,
                problem: ChainProblem::HashMismatch
            }
        );

        let mut removed = good.clone();
        removed.remove(1);
        assert_eq!(
            check(&removed).unwrap_err(),
            ChainError {
                seq: 3,
                problem: ChainProblem::SequenceGap
            }
        );

        let mut reordered = good.clone();
        reordered.swap(1, 2);
        assert_eq!(
            check(&reordered).unwrap_err().problem,
            ChainProblem::SequenceGap
        );

        let mut relinked = good.clone();
        relinked[3].prev_hash = Digest([7; 32]);
        relinked[3].hash = event_hash("p", &relinked[3]);
        assert_eq!(
            check(&relinked).unwrap_err(),
            ChainError {
                seq: 4,
                problem: ChainProblem::BrokenLink
            }
        );

        // An attacker who rewrites an event and every later hash is still caught if the head differs.
        let mut rewritten = good.clone();
        rewritten[1].payload = vec![42];
        rewritten[1].hash = event_hash("p", &rewritten[1]);
        for i in 2..rewritten.len() {
            rewritten[i].prev_hash = rewritten[i - 1].hash;
            rewritten[i].hash = event_hash("p", &rewritten[i]);
        }
        let new_head = check(&rewritten).unwrap();
        assert_ne!(
            new_head.hash, good[4].hash,
            "a rewrite changes the head, so a recorded head exposes it"
        );
    }

    #[test]
    fn time_and_stream_rules_are_enforced() {
        let g = genesis_hash("p");
        let a = ev(1, "s", 1, g, 100);
        let back = ev(2, "s", 2, a.hash, 99);
        assert_eq!(
            check(&[a.clone(), back]).unwrap_err().problem,
            ChainProblem::TimeWentBackwards
        );
        let skipped = ev(2, "s", 3, a.hash, 100);
        assert_eq!(
            check(&[a.clone(), skipped]).unwrap_err().problem,
            ChainProblem::StreamVersionGap
        );
        let other = ev(2, "t", 1, a.hash, 100);
        assert!(check(&[a, other]).is_ok());
    }

    #[test]
    fn genesis_differs_per_partition_and_hashes_depend_on_the_partition() {
        assert_ne!(genesis_hash("a"), genesis_hash("b"));
        let e = chain(1).remove(0);
        assert_ne!(event_hash("p", &e), event_hash("q", &e));
    }

    #[test]
    fn validation_rejects_malformed_commands() {
        let ok = Command {
            command_id: "c".to_owned(),
            actor: "a".to_owned(),
            correlation_id: String::new(),
            stream: "s".to_owned(),
            expected: Expected::Any,
            events: vec![NewEvent {
                event_type: "T".to_owned(),
                schema_version: 1,
                payload: vec![],
                valid_time_us: 0,
            }],
        };
        assert!(validate("p", &ok).is_ok());
        assert!(validate("", &ok).is_err());
        let mut c = ok.clone();
        c.command_id.clear();
        assert!(validate("p", &c).is_err());
        let mut c = ok.clone();
        c.stream.clear();
        assert!(validate("p", &c).is_err());
        let mut c = ok.clone();
        c.events.clear();
        assert!(validate("p", &c).is_err());
        let mut c = ok.clone();
        c.events[0].schema_version = 0;
        assert!(validate("p", &c).is_err());
        let mut c = ok;
        c.events[0].event_type.clear();
        assert!(validate("p", &c).is_err());
    }
}
