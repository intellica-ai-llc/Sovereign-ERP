//! Deterministic simulation of the event-sourced ledger (ADR eng-0020).
//!
//! Random operations go through `EventLedger` and, in lockstep, through the model-checked reference
//! ledger. The store underneath fails at random: before writing, and after writing with the
//! acknowledgement lost (the cruel case: the caller cannot tell). The process also "restarts" at random,
//! rebuilding everything from the store. After every operation the two ledgers must agree on the
//! result and on every balance; at the end the hash chain must verify and the history must contain
//! exactly the accepted operations. Every run is reproducible from its seed.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::print_stderr
)]

use sov_eventstore::{
    memory::MemoryStore, verify_partition, Clock, Command, EventStore, Head, ManualClock, Receipt,
    StoreError, StoredEvent,
};
use sov_ledger_es::{EventLedger, Op};
use sov_ledger_port::invariants::check_invariants;
use sov_ledger_port::{
    AccountId, LedgerError, LedgerPort, MemLedger, NewTransfer, TransferId, TransferKind,
};
use sov_sim::Rng;
use std::cell::RefCell;
use std::rc::Rc;

/// A store handle that several ledgers can share (single-threaded simulation of several writers).
struct Shared<S: EventStore>(Rc<RefCell<S>>);

impl<S: EventStore> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<S: EventStore> EventStore for Shared<S> {
    fn append(&mut self, p: &str, c: &Command) -> Result<Receipt, StoreError> {
        self.0.borrow_mut().append(p, c)
    }
    fn append_at(&mut self, p: &str, c: &Command, h: u64) -> Result<Receipt, StoreError> {
        self.0.borrow_mut().append_at(p, c, h)
    }
    fn read_stream(&mut self, p: &str, s: &str, v: u64) -> Result<Vec<StoredEvent>, StoreError> {
        self.0.borrow_mut().read_stream(p, s, v)
    }
    fn read_partition(
        &mut self,
        p: &str,
        a: u64,
        l: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        self.0.borrow_mut().read_partition(p, a, l)
    }
    fn head(&mut self, p: &str) -> Result<Head, StoreError> {
        self.0.borrow_mut().head(p)
    }
    fn as_of(&mut self, p: &str, s: &str, v: i64, k: i64) -> Result<Vec<StoredEvent>, StoreError> {
        self.0.borrow_mut().as_of(p, s, v, k)
    }
}

/// Counters shared with the test so it can prove the faults really happened.
#[derive(Default, Debug)]
struct Faults {
    before: u32,
    lost_ack: u32,
}

/// Wraps a store and makes writes fail at random.
struct Faulty<S: EventStore> {
    inner: S,
    rng: Rng,
    faults: Rc<RefCell<Faults>>,
    /// Failure rates as parts per 100: before writing, and after writing (lost acknowledgement).
    before_pct: u64,
    after_pct: u64,
}

impl<S: EventStore> Faulty<S> {
    fn roll(&mut self) -> Roll {
        if self.rng.chance(self.before_pct, 100) {
            Roll::FailBefore
        } else if self.rng.chance(self.after_pct, 100) {
            Roll::LoseAck
        } else {
            Roll::Pass
        }
    }
    fn wrap(
        &mut self,
        roll: &Roll,
        result: Result<Receipt, StoreError>,
    ) -> Result<Receipt, StoreError> {
        match (roll, result) {
            (Roll::LoseAck, Ok(_)) => {
                self.faults.borrow_mut().lost_ack += 1;
                Err(StoreError::Backend(
                    "injected: committed but the acknowledgement was lost".to_owned(),
                ))
            }
            (_, r) => r,
        }
    }
}

enum Roll {
    Pass,
    FailBefore,
    LoseAck,
}

impl<S: EventStore> EventStore for Faulty<S> {
    fn append(&mut self, p: &str, c: &Command) -> Result<Receipt, StoreError> {
        let roll = self.roll();
        if matches!(roll, Roll::FailBefore) {
            self.faults.borrow_mut().before += 1;
            return Err(StoreError::Backend(
                "injected: failed before writing".to_owned(),
            ));
        }
        let r = self.inner.append(p, c);
        self.wrap(&roll, r)
    }
    fn append_at(&mut self, p: &str, c: &Command, h: u64) -> Result<Receipt, StoreError> {
        let roll = self.roll();
        if matches!(roll, Roll::FailBefore) {
            self.faults.borrow_mut().before += 1;
            return Err(StoreError::Backend(
                "injected: failed before writing".to_owned(),
            ));
        }
        let r = self.inner.append_at(p, c, h);
        self.wrap(&roll, r)
    }
    fn read_stream(&mut self, p: &str, s: &str, v: u64) -> Result<Vec<StoredEvent>, StoreError> {
        self.inner.read_stream(p, s, v)
    }
    fn read_partition(
        &mut self,
        p: &str,
        a: u64,
        l: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        self.inner.read_partition(p, a, l)
    }
    fn head(&mut self, p: &str) -> Result<Head, StoreError> {
        self.inner.head(p)
    }
    fn as_of(&mut self, p: &str, s: &str, v: i64, k: i64) -> Result<Vec<StoredEvent>, StoreError> {
        self.inner.as_of(p, s, v, k)
    }
}

fn random_op(rng: &mut Rng) -> Op {
    let account = |rng: &mut Rng| AccountId(u32::try_from(1 + rng.below(7)).unwrap());
    let transfer_id = |rng: &mut Rng| TransferId(1 + rng.below(70));
    match rng.below(10) {
        0 => Op::OpenAccount {
            id: account(rng),
            guarded: rng.chance(1, 2),
        },
        1..=5 => Op::CreateTransfer(NewTransfer {
            id: transfer_id(rng),
            debit: account(rng),
            credit: account(rng),
            amount: rng.below(45),
            kind: if rng.chance(1, 2) {
                TransferKind::Pending
            } else {
                TransferKind::Single
            },
        }),
        6..=7 => Op::Post(transfer_id(rng)),
        _ => Op::Void(transfer_id(rng)),
    }
}

fn apply_to_model(model: &mut MemLedger, op: Op) -> Result<(), LedgerError> {
    match op {
        Op::OpenAccount { id, guarded } => model.open_account(id, guarded),
        Op::CreateTransfer(t) => model.create_transfer(t),
        Op::Post(id) => model.post_pending(id),
        Op::Void(id) => model.void_pending(id),
    }
}

fn run_ledger(l: &mut dyn LedgerPort, op: Op) -> Result<(), LedgerError> {
    match op {
        Op::OpenAccount { id, guarded } => l.open_account(id, guarded),
        Op::CreateTransfer(t) => l.create_transfer(t),
        Op::Post(id) => l.post_pending(id),
        Op::Void(id) => l.void_pending(id),
    }
}

fn open<S: EventStore>(store: S) -> EventLedger<S, ManualClock> {
    open_as(store, "w")
}

fn open_as<S: EventStore>(store: S, writer: &str) -> EventLedger<S, ManualClock> {
    EventLedger::open(store, "p", ManualClock::new(1_000), writer).unwrap()
}

#[test]
fn survives_random_operations_failing_stores_and_restarts_across_many_seeds() {
    let (mut total_ok, mut total_rejected, mut total_before, mut total_lost, mut restarts) =
        (0u32, 0u32, 0u32, 0u32, 0u32);
    for seed in 1..=24u64 {
        let mut rng = Rng::new(seed);
        let faults = Rc::new(RefCell::new(Faults::default()));
        let store = Faulty {
            inner: MemoryStore::new(ManualClock::new(5_000)),
            rng: Rng::new(seed ^ 0xFA17),
            faults: Rc::clone(&faults),
            before_pct: 12,
            after_pct: 12,
        };
        let mut ledger = open(store);
        let mut model = MemLedger::new();
        let mut accepted = 0u64;
        for step in 0..320u32 {
            let op = random_op(&mut rng);
            let expected = apply_to_model(&mut model, op);
            let mut got = run_ledger(&mut ledger, op);
            let mut retries = 0;
            while matches!(got, Err(LedgerError::Unavailable(_))) {
                retries += 1;
                assert!(
                    retries < 200,
                    "seed {seed} step {step}: still unavailable after {retries} retries"
                );
                got = run_ledger(&mut ledger, op);
            }
            assert_eq!(got, expected, "seed {seed} step {step}: {op:?}");
            if expected.is_ok() {
                accepted += 1;
            }
            assert_eq!(
                ledger.accounts(),
                model.accounts(),
                "seed {seed} step {step}: accounts"
            );
            assert_eq!(
                ledger.transfers(),
                model.transfers(),
                "seed {seed} step {step}: transfers"
            );
            if rng.chance(1, 25) {
                // Restart: throw the in-memory state away and rebuild from the store.
                ledger = open(ledger.into_store());
                restarts += 1;
                assert_eq!(
                    ledger.accounts(),
                    model.accounts(),
                    "seed {seed} step {step}: after restart"
                );
                assert_eq!(
                    ledger.transfers(),
                    model.transfers(),
                    "seed {seed} step {step}: after restart"
                );
            }
        }
        check_invariants(&model).unwrap();
        let mut store = ledger.into_store();
        let head = verify_partition(&mut store, "p").unwrap();
        assert_eq!(
            head.seq, accepted,
            "seed {seed}: the history holds exactly the accepted operations"
        );
        let f = faults.borrow();
        total_before += f.before;
        total_lost += f.lost_ack;
        total_ok += u32::try_from(accepted).unwrap();
        total_rejected += 320 - u32::try_from(accepted).unwrap();
    }
    // The test has teeth only if the faults and the rejections really occurred.
    assert!(
        total_before > 100,
        "only {total_before} failures before writing were injected"
    );
    assert!(
        total_lost > 100,
        "only {total_lost} lost acknowledgements were injected"
    );
    assert!(
        total_rejected > 500 && total_ok > 500,
        "ok {total_ok}, rejected {total_rejected}"
    );
    assert!(restarts > 100, "only {restarts} restarts");
    eprintln!("simulation: {total_ok} accepted, {total_rejected} rejected by the rules, {total_before} failures before write, {total_lost} lost acknowledgements, {restarts} restarts, 24 seeds");
}

#[test]
fn a_retry_after_a_lost_acknowledgement_never_writes_twice() {
    let faults = Rc::new(RefCell::new(Faults::default()));
    let store = Faulty {
        inner: MemoryStore::new(ManualClock::new(1)),
        rng: Rng::new(1),
        faults: Rc::clone(&faults),
        before_pct: 0,
        after_pct: 100, // every write commits and then reports failure
    };
    let mut l = open(store);
    let a = Op::OpenAccount {
        id: AccountId(1),
        guarded: false,
    };
    let b = Op::OpenAccount {
        id: AccountId(2),
        guarded: false,
    };
    for op in [a, b] {
        // The first attempt commits but reports failure ...
        assert!(matches!(
            run_ledger(&mut l, op),
            Err(LedgerError::Unavailable(_))
        ));
        // ... and so does every retry, yet nothing is ever written twice. Switch the faults off to finish.
    }
    let mut store = l.into_store();
    assert_eq!(
        store.head("p").unwrap().seq,
        2,
        "two operations, each written exactly once"
    );
    store.rng = Rng::new(2);
    store.after_pct = 0;
    let mut l = open(store);
    assert_eq!(l.accounts().len(), 2);
    // Retrying an operation the ledger already knows is a rule violation, not a second write.
    assert_eq!(
        run_ledger(&mut l, a),
        Err(LedgerError::DuplicateAccount(AccountId(1)))
    );
    assert_eq!(l.store().head("p").unwrap().seq, 2);
}

#[test]
fn two_writers_cannot_spend_the_same_guarded_balance() {
    let store = Shared(Rc::new(RefCell::new(MemoryStore::new(ManualClock::new(1)))));
    let mut a = open_as(store.clone(), "writer-a");
    let mut b = open_as(store, "writer-b");
    let (funds, guarded, sink) = (AccountId(1), AccountId(2), AccountId(3));
    a.open_account(funds, false).unwrap();
    a.open_account(guarded, true).unwrap();
    a.open_account(sink, false).unwrap();
    a.create_transfer(NewTransfer {
        id: TransferId(1),
        debit: funds,
        credit: guarded,
        amount: 100,
        kind: TransferKind::Single,
    })
    .unwrap();
    // Writer b has not looked since before any of that: it does not even know the accounts exist.
    assert!(b.accounts().is_empty());
    let spend = |id| NewTransfer {
        id: TransferId(id),
        debit: guarded,
        credit: sink,
        amount: 70,
        kind: TransferKind::Single,
    };
    a.create_transfer(spend(2)).unwrap();
    // b decides on a stale view; the conditional append refuses it, b refreshes and the guard now says no.
    assert_eq!(
        b.create_transfer(spend(3)),
        Err(LedgerError::GuardViolation(guarded))
    );
    assert_eq!(b.accounts(), a.accounts(), "b caught up on the way");
    assert_eq!(b.account(guarded).unwrap().debits_posted, 70);
    let mut store = b.into_store();
    verify_partition(&mut store, "p").unwrap();
}

#[test]
fn many_writers_taking_turns_on_one_partition_agree_with_one_model() {
    for seed in 1..=10u64 {
        let mut rng = Rng::new(seed);
        let store = Shared(Rc::new(RefCell::new(MemoryStore::new(ManualClock::new(1)))));
        let mut writers: Vec<_> = (0..3)
            .map(|i| open_as(store.clone(), &format!("writer-{i}")))
            .collect();
        let mut model = MemLedger::new();
        for step in 0..240u32 {
            let op = random_op(&mut rng);
            let w = usize::try_from(rng.below(3)).unwrap();
            let expected = apply_to_model(&mut model, op);
            let got = run_ledger(&mut writers[w], op);
            assert_eq!(got, expected, "seed {seed} step {step} writer {w}: {op:?}");
        }
        for w in &mut writers {
            w.refresh().unwrap();
            assert_eq!(w.accounts(), model.accounts(), "seed {seed}");
            assert_eq!(w.transfers(), model.transfers(), "seed {seed}");
        }
        let mut s = store;
        verify_partition(&mut s, "p").unwrap();
    }
}

#[test]
fn a_tampered_history_is_refused_at_open_not_folded() {
    use sov_eventstore::{event_hash, ChainProblem};
    let mut store = MemoryStore::new(ManualClock::new(1));
    {
        let mut l = EventLedger::open(RefStore(&mut store), "p", ManualClock::new(1), "w").unwrap();
        l.open_account(AccountId(1), false).unwrap();
        l.open_account(AccountId(2), false).unwrap();
        l.create_transfer(NewTransfer {
            id: TransferId(1),
            debit: AccountId(1),
            credit: AccountId(2),
            amount: 5,
            kind: TransferKind::Single,
        })
        .unwrap();
    }
    // Alter a payload: the chain no longer verifies.
    store.events_mut("p").unwrap()[2].payload[23] = 99;
    match EventLedger::open(RefStore(&mut store), "p", ManualClock::new(1), "w") {
        Err(sov_ledger_es::RecoverError::Chain(e)) => {
            assert_eq!((e.seq, e.problem), (3, ChainProblem::HashMismatch));
        }
        other => panic!("expected a chain error, got {other:?}"),
    }
    // A forger who also repairs the hashes still cannot make the rules accept an impossible history:
    // re-hash the altered event so the chain is intact, but make it spend an account that never existed.
    let e = &mut store.events_mut("p").unwrap()[2];
    e.payload[8..12].copy_from_slice(&77u32.to_be_bytes());
    e.hash = event_hash("p", e);
    match EventLedger::open(RefStore(&mut store), "p", ManualClock::new(1), "w") {
        Err(
            sov_ledger_es::RecoverError::Chain(_)
            | sov_ledger_es::RecoverError::Rejected {
                seq: 3,
                error: LedgerError::UnknownAccount(_),
            },
        ) => {} // either the head no longer matches the repaired chain, or the rules refuse the event
        other => panic!("expected the forged history to be refused, got {other:?}"),
    }
}

/// Lets a test borrow a store for the lifetime of a ledger, then use it again.
struct RefStore<'a, S: EventStore>(&'a mut S);

impl<S: EventStore> EventStore for RefStore<'_, S> {
    fn append(&mut self, p: &str, c: &Command) -> Result<Receipt, StoreError> {
        self.0.append(p, c)
    }
    fn append_at(&mut self, p: &str, c: &Command, h: u64) -> Result<Receipt, StoreError> {
        self.0.append_at(p, c, h)
    }
    fn read_stream(&mut self, p: &str, s: &str, v: u64) -> Result<Vec<StoredEvent>, StoreError> {
        self.0.read_stream(p, s, v)
    }
    fn read_partition(
        &mut self,
        p: &str,
        a: u64,
        l: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        self.0.read_partition(p, a, l)
    }
    fn head(&mut self, p: &str) -> Result<Head, StoreError> {
        self.0.head(p)
    }
    fn as_of(&mut self, p: &str, s: &str, v: i64, k: i64) -> Result<Vec<StoredEvent>, StoreError> {
        self.0.as_of(p, s, v, k)
    }
}

#[allow(dead_code)]
fn _clock_is_used<C: Clock>(_: C) {}
