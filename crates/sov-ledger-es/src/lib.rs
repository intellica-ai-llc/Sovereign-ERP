//! Event-sourced ledger (arc42 foundation F2, ADR eng-0020).
//!
//! [`EventLedger`] implements the engine-neutral [`LedgerPort`] on the hash-chained event store
//! ([`sov_eventstore`]). The event store is the truth; the balances are a view folded from it.
//!
//! **Decisions are made by the reference ledger.** Every call is first applied to a copy of the
//! model-checked [`MemLedger`] (the executable form of arc42 Appendix D); only calls it accepts are
//! stored, so the history contains accepted operations and nothing else, and the rules live in exactly
//! one place.
//!
//! **Safe with more than one writer.** The append is conditional on the partition still being at the
//! position the decision was made on ([`EventStore::append_at`]). If another writer got there first the
//! ledger refreshes (folding the new events) and decides again, so two writers can never both spend the
//! same balance of a guarded account. A *rejection* is likewise returned only once the view is confirmed
//! current: a decision to say no on out-of-date state is not a decision.
//!
//! **Safe to retry.** Each operation has a deterministic command id (`create-transfer/7`, `post/7`, ...).
//! If a store failure hides whether a write happened ([`LedgerError::Unavailable`]), retrying is safe:
//! the store recognises the command and the ledger folds the original event instead of writing twice.
//!
//! **Recovery proves integrity.** [`EventLedger::open`] reads the whole partition, checks every link of
//! the hash chain, folds the events, requires that no event is rejected by the rules, runs the ledger
//! invariants on the result and compares the head with the store's. Anything else is an error, not a
//! guess.
//!
//! Cost and limits: each call clones the in-memory state (O(accounts and transfers)) and reads the
//! partition's new events back; this is the simple, obviously-correct form, measured nowhere yet.

use sov_eventstore::{
    ChainError, ChainVerifier, Clock, Command, EventStore, Expected, NewEvent, StoreError,
    StoredEvent,
};
use sov_ledger_port::invariants::check_invariants;
use sov_ledger_port::{
    AccountId, AccountView, LedgerError, LedgerPort, MemLedger, NewTransfer, TransferId,
    TransferKind, TransferRecord,
};
use std::fmt;

/// Event types, with payload layout (all integers big-endian), payload schema version 1.
pub mod kind {
    /// `account_id: u32, guarded: u8`
    pub const ACCOUNT_OPENED: &str = "AccountOpened";
    /// `id: u64, debit: u32, credit: u32, amount: u64, kind: u8 (0 immediate, 1 pending)`
    pub const TRANSFER_CREATED: &str = "TransferCreated";
    /// `id: u64`
    pub const TRANSFER_POSTED: &str = "TransferPosted";
    /// `id: u64`
    pub const TRANSFER_VOIDED: &str = "TransferVoided";
}

const SCHEMA: u32 = 1;
const MAX_ATTEMPTS: usize = 64;
/// Pause per lost race, growing with the attempt number up to a cap, so contending writers spread out.
const BACKOFF_STEP_US: u64 = 150;
const BACKOFF_CAP_STEPS: u64 = 20;
const PAGE: usize = 1000;

/// A ledger operation, before it becomes an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Open an account.
    OpenAccount {
        /// The account.
        id: AccountId,
        /// Whether the guard rule applies.
        guarded: bool,
    },
    /// Create a transfer.
    CreateTransfer(NewTransfer),
    /// Post a pending transfer.
    Post(TransferId),
    /// Void a pending transfer.
    Void(TransferId),
}

impl Op {
    fn apply(self, l: &mut MemLedger) -> Result<(), LedgerError> {
        match self {
            Self::OpenAccount { id, guarded } => l.open_account(id, guarded),
            Self::CreateTransfer(t) => l.create_transfer(t),
            Self::Post(id) => l.post_pending(id),
            Self::Void(id) => l.void_pending(id),
        }
    }

    /// The command id: unique per operation, so a retry of the same call is recognised.
    #[must_use]
    pub fn command_id(self) -> String {
        match self {
            Self::OpenAccount { id, .. } => format!("open-account/{}", id.0),
            Self::CreateTransfer(t) => format!("create-transfer/{}", t.id.0),
            Self::Post(id) => format!("post/{}", id.0),
            Self::Void(id) => format!("void/{}", id.0),
        }
    }

    fn stream(self) -> String {
        match self {
            Self::OpenAccount { id, .. } => format!("account/{}", id.0),
            Self::CreateTransfer(t) => format!("transfer/{}", t.id.0),
            Self::Post(id) | Self::Void(id) => format!("transfer/{}", id.0),
        }
    }

    fn event(self, valid_time_us: i64) -> NewEvent {
        let (event_type, payload) = match self {
            Self::OpenAccount { id, guarded } => {
                let mut p = id.0.to_be_bytes().to_vec();
                p.push(u8::from(guarded));
                (kind::ACCOUNT_OPENED, p)
            }
            Self::CreateTransfer(t) => {
                let mut p = t.id.0.to_be_bytes().to_vec();
                p.extend(t.debit.0.to_be_bytes());
                p.extend(t.credit.0.to_be_bytes());
                p.extend(t.amount.to_be_bytes());
                p.push(match t.kind {
                    TransferKind::Single => 0,
                    TransferKind::Pending => 1,
                });
                (kind::TRANSFER_CREATED, p)
            }
            Self::Post(id) => (kind::TRANSFER_POSTED, id.0.to_be_bytes().to_vec()),
            Self::Void(id) => (kind::TRANSFER_VOIDED, id.0.to_be_bytes().to_vec()),
        };
        NewEvent {
            event_type: event_type.to_owned(),
            schema_version: SCHEMA,
            payload,
            valid_time_us,
        }
    }

    /// Reads an operation back from a stored event.
    ///
    /// # Errors
    /// [`RecoverError::BadEvent`] if the type, schema version or payload is not one this ledger wrote.
    pub fn decode(e: &StoredEvent) -> Result<Self, RecoverError> {
        let bad = |why: &str| RecoverError::BadEvent {
            seq: e.seq,
            why: why.to_owned(),
        };
        if e.schema_version != SCHEMA {
            return Err(bad("unknown schema version"));
        }
        let p = e.payload.as_slice();
        let u32_at = |i: usize| -> Option<u32> {
            Some(u32::from_be_bytes(p.get(i..i + 4)?.try_into().ok()?))
        };
        let u64_at = |i: usize| -> Option<u64> {
            Some(u64::from_be_bytes(p.get(i..i + 8)?.try_into().ok()?))
        };
        match (e.event_type.as_str(), p.len()) {
            (kind::ACCOUNT_OPENED, 5) => {
                let guarded = match p[4] {
                    0 => false,
                    1 => true,
                    _ => return Err(bad("guarded flag is not 0 or 1")),
                };
                Ok(Self::OpenAccount {
                    id: AccountId(u32_at(0).ok_or_else(|| bad("short payload"))?),
                    guarded,
                })
            }
            (kind::TRANSFER_CREATED, 25) => {
                let kind = match p[24] {
                    0 => TransferKind::Single,
                    1 => TransferKind::Pending,
                    _ => return Err(bad("transfer kind is not 0 or 1")),
                };
                Ok(Self::CreateTransfer(NewTransfer {
                    id: TransferId(u64_at(0).ok_or_else(|| bad("short payload"))?),
                    debit: AccountId(u32_at(8).ok_or_else(|| bad("short payload"))?),
                    credit: AccountId(u32_at(12).ok_or_else(|| bad("short payload"))?),
                    amount: u64_at(16).ok_or_else(|| bad("short payload"))?,
                    kind,
                }))
            }
            (kind::TRANSFER_POSTED, 8) => Ok(Self::Post(TransferId(
                u64_at(0).ok_or_else(|| bad("short payload"))?,
            ))),
            (kind::TRANSFER_VOIDED, 8) => Ok(Self::Void(TransferId(
                u64_at(0).ok_or_else(|| bad("short payload"))?,
            ))),
            _ => Err(bad("unknown event type or wrong payload length")),
        }
    }
}

/// Why a ledger could not be opened or refreshed from its store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoverError {
    /// The store failed.
    Store(StoreError),
    /// The hash chain is broken.
    Chain(ChainError),
    /// An event is not one this ledger wrote.
    BadEvent {
        /// Its position.
        seq: u64,
        /// What is wrong.
        why: String,
    },
    /// An event is well-formed but the ledger rules reject it, so the history is not a valid ledger
    /// history.
    Rejected {
        /// Its position.
        seq: u64,
        /// The rule that rejected it.
        error: LedgerError,
    },
    /// The folded state breaks a ledger invariant.
    Invariant(String),
}

impl fmt::Display for RecoverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(e) => write!(f, "store: {e}"),
            Self::Chain(e) => write!(f, "chain: {e}"),
            Self::BadEvent { seq, why } => write!(f, "event {seq} is not a ledger event: {why}"),
            Self::Rejected { seq, error } => {
                write!(f, "event {seq} is rejected by the ledger rules: {error}")
            }
            Self::Invariant(why) => write!(f, "ledger invariant broken: {why}"),
        }
    }
}

impl std::error::Error for RecoverError {}

impl From<StoreError> for RecoverError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

/// A ledger whose truth is the event store.
pub struct EventLedger<S: EventStore, C: Clock> {
    store: S,
    clock: C,
    partition: String,
    writer: String,
    state: MemLedger,
    verifier: ChainVerifier,
    seq: u64,
}

impl<S: EventStore, C: Clock> fmt::Debug for EventLedger<S, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventLedger")
            .field("partition", &self.partition)
            .field("seq", &self.seq)
            .finish_non_exhaustive()
    }
}

impl<S: EventStore, C: Clock> EventLedger<S, C> {
    /// Opens the ledger of `partition`, rebuilding its state from the store and proving the history on
    /// the way (see the crate documentation). An empty partition is an empty ledger.
    ///
    /// `writer` names this writer and is recorded as the actor of every event it appends. It must be
    /// stable across this writer's restarts (so its own retries are recognised) and **unique among
    /// concurrent writers** (so that another writer's identical command is not mistaken for a retry).
    ///
    /// # Errors
    /// [`RecoverError`] if the history cannot be proved a valid ledger history.
    pub fn open(store: S, partition: &str, clock: C, writer: &str) -> Result<Self, RecoverError> {
        let mut ledger = Self {
            store,
            clock,
            partition: partition.to_owned(),
            writer: writer.to_owned(),
            state: MemLedger::new(),
            verifier: ChainVerifier::new(partition),
            seq: 0,
        };
        ledger.refresh()?;
        Ok(ledger)
    }

    /// Folds events appended since this ledger last looked (by this or any other writer), verifying
    /// each one. Reads are served from the state as of the last refresh.
    ///
    /// # Errors
    /// [`RecoverError`] if new events break the chain, are not ledger events, are rejected by the rules,
    /// or leave the state breaking an invariant.
    pub fn refresh(&mut self) -> Result<(), RecoverError> {
        loop {
            let page = self.store.read_partition(&self.partition, self.seq, PAGE)?;
            if page.is_empty() {
                break;
            }
            for e in &page {
                self.verifier.push(e).map_err(RecoverError::Chain)?;
                let op = Op::decode(e)?;
                op.apply(&mut self.state)
                    .map_err(|error| RecoverError::Rejected { seq: e.seq, error })?;
                self.seq = e.seq;
            }
        }
        let head = self.store.head(&self.partition)?;
        let verified = self.verifier.head();
        if head.seq != verified.seq || head.hash != verified.hash {
            return Err(RecoverError::Chain(ChainError {
                seq: verified.seq,
                problem: sov_eventstore::ChainProblem::BrokenLink,
            }));
        }
        check_invariants(&self.state).map_err(|v| RecoverError::Invariant(format!("{v:?}")))
    }

    /// The partition position this ledger has folded up to.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.seq
    }

    /// The backing store.
    pub fn store(&mut self) -> &mut S {
        &mut self.store
    }

    /// Gives back the store (to reopen the ledger from it, as a restart would).
    #[must_use]
    pub fn into_store(self) -> S {
        self.store
    }

    /// Runs one operation: decide on a copy of the state, append conditionally, refresh.
    ///
    /// # Errors
    /// The rule that rejected it, or [`LedgerError::Unavailable`] if the store failed or the history
    /// could not be proved.
    pub fn execute(&mut self, op: Op) -> Result<(), LedgerError> {
        for attempt in 0..MAX_ATTEMPTS {
            if attempt > 0 {
                let steps = u64::try_from(attempt)
                    .unwrap_or(u64::MAX)
                    .min(BACKOFF_CAP_STEPS);
                std::thread::sleep(std::time::Duration::from_micros(BACKOFF_STEP_US * steps));
            }
            let mut next = self.state.clone();
            if let Err(rejection) = op.apply(&mut next) {
                // A rejection is only as good as the view it was decided on. If another writer has
                // added events since, the account may exist now, the balance may have changed: look
                // again before saying no. (Acceptances are protected by the conditional append below.)
                let head = self
                    .store
                    .head(&self.partition)
                    .map_err(|e| LedgerError::Unavailable(e.to_string()))?;
                if head.seq == self.seq {
                    return Err(rejection);
                }
                self.refresh()
                    .map_err(|e| LedgerError::Unavailable(e.to_string()))?;
                continue;
            }
            let command = Command {
                command_id: op.command_id(),
                actor: self.writer.clone(),
                correlation_id: String::new(),
                stream: op.stream(),
                expected: match op {
                    Op::OpenAccount { .. } | Op::CreateTransfer(_) => Expected::NoStream,
                    Op::Post(_) | Op::Void(_) => Expected::Version(1),
                },
                events: vec![op.event(self.clock.now_us())],
            };
            match self.store.append_at(&self.partition, &command, self.seq) {
                Ok(_) => {
                    return self
                        .refresh()
                        .map_err(|e| LedgerError::Unavailable(e.to_string()))
                }
                // Someone else got there first (the position moved, the stream moved, or an identical
                // command from another writer exists): look again and re-decide.
                Err(
                    StoreError::StaleHead { .. }
                    | StoreError::WrongExpectedVersion { .. }
                    | StoreError::IdempotencyConflict(_),
                ) => {
                    self.refresh()
                        .map_err(|e| LedgerError::Unavailable(e.to_string()))?;
                }
                Err(e) => return Err(LedgerError::Unavailable(e.to_string())),
            }
        }
        Err(LedgerError::Unavailable(
            "too many concurrent writers".to_owned(),
        ))
    }
}

impl<S: EventStore, C: Clock> LedgerPort for EventLedger<S, C> {
    fn open_account(&mut self, id: AccountId, guarded: bool) -> Result<(), LedgerError> {
        self.execute(Op::OpenAccount { id, guarded })
    }

    fn create_transfer(&mut self, t: NewTransfer) -> Result<(), LedgerError> {
        self.execute(Op::CreateTransfer(t))
    }

    fn post_pending(&mut self, id: TransferId) -> Result<(), LedgerError> {
        self.execute(Op::Post(id))
    }

    fn void_pending(&mut self, id: TransferId) -> Result<(), LedgerError> {
        self.execute(Op::Void(id))
    }

    fn accounts(&self) -> Vec<AccountView> {
        self.state.accounts()
    }

    fn transfers(&self) -> Vec<TransferRecord> {
        self.state.transfers()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use sov_eventstore::{memory::MemoryStore, ManualClock};

    fn stored(event: NewEvent) -> StoredEvent {
        StoredEvent {
            seq: 1,
            stream: "s".to_owned(),
            stream_version: 1,
            event_type: event.event_type,
            schema_version: event.schema_version,
            payload: event.payload,
            valid_time_us: 0,
            recorded_time_us: 0,
            actor: String::new(),
            correlation_id: String::new(),
            command_id: String::new(),
            batch_index: 0,
            prev_hash: sov_eventstore::genesis_hash("p"),
            hash: sov_eventstore::genesis_hash("p"),
        }
    }

    #[test]
    fn every_operation_survives_encode_then_decode() {
        let ops = [
            Op::OpenAccount {
                id: AccountId(7),
                guarded: true,
            },
            Op::OpenAccount {
                id: AccountId(u32::MAX),
                guarded: false,
            },
            Op::CreateTransfer(NewTransfer {
                id: TransferId(u64::MAX),
                debit: AccountId(1),
                credit: AccountId(2),
                amount: u64::MAX,
                kind: TransferKind::Pending,
            }),
            Op::CreateTransfer(NewTransfer {
                id: TransferId(0),
                debit: AccountId(0),
                credit: AccountId(3),
                amount: 1,
                kind: TransferKind::Single,
            }),
            Op::Post(TransferId(42)),
            Op::Void(TransferId(43)),
        ];
        for op in ops {
            assert_eq!(Op::decode(&stored(op.event(5))).unwrap(), op);
        }
    }

    #[test]
    fn malformed_events_are_refused_not_guessed() {
        let good = stored(Op::Post(TransferId(1)).event(0));
        let mut short = good.clone();
        short.payload.pop();
        let mut long = good.clone();
        long.payload.push(0);
        let mut other_type = good.clone();
        other_type.event_type = "Mystery".to_owned();
        let mut other_schema = good.clone();
        other_schema.schema_version = 2;
        let mut bad_flag = stored(
            Op::OpenAccount {
                id: AccountId(1),
                guarded: true,
            }
            .event(0),
        );
        bad_flag.payload[4] = 7;
        let mut bad_kind = stored(
            Op::CreateTransfer(NewTransfer {
                id: TransferId(1),
                debit: AccountId(1),
                credit: AccountId(2),
                amount: 1,
                kind: TransferKind::Single,
            })
            .event(0),
        );
        bad_kind.payload[24] = 9;
        for e in [short, long, other_type, other_schema, bad_flag, bad_kind] {
            assert!(
                matches!(Op::decode(&e), Err(RecoverError::BadEvent { .. })),
                "{e:?}"
            );
        }
    }

    #[test]
    fn the_event_ledger_passes_the_ledger_port_suite() {
        sov_ledger_port::suite::run(|| {
            EventLedger::open(
                MemoryStore::new(ManualClock::new(1)),
                "p",
                ManualClock::new(1),
                "w",
            )
            .unwrap()
        });
    }

    #[test]
    fn command_ids_are_distinct_per_operation() {
        let t = NewTransfer {
            id: TransferId(7),
            debit: AccountId(1),
            credit: AccountId(2),
            amount: 1,
            kind: TransferKind::Pending,
        };
        let ids = [
            Op::OpenAccount {
                id: AccountId(7),
                guarded: false,
            }
            .command_id(),
            Op::CreateTransfer(t).command_id(),
            Op::Post(TransferId(7)).command_id(),
            Op::Void(TransferId(7)).command_id(),
        ];
        let mut sorted = ids.to_vec();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 4);
    }
}
