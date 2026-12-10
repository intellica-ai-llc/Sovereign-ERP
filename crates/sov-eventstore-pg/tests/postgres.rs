//! Integration tests against a real PostgreSQL server (ADR eng-0018, eng-0019).
//!
//! They run when `SOV_TEST_DATABASE_URL` names an administrator connection, for example
//! `host=127.0.0.1 port=5433 user=postgres`, and say plainly that they were skipped when it is unset
//! (`scripts/pg-test.sh` starts a throwaway server and sets it). Each test makes its own database and
//! drops it afterwards. The store under test connects as `sov_conformance_app`, a member of `sov_app`,
//! so everything below also proves the application role is privileged enough and no more.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::print_stderr
)]

use postgres::{Client, Config, NoTls};
use sov_eventstore::{
    conformance, verify_partition, ChainProblem, Command, EventStore, Expected, Head, ManualClock,
    NewEvent, Outcome, Receipt, StoreError, StoredEvent,
};
use sov_eventstore_pg::{PgStore, SystemClock};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn admin_config() -> Option<Config> {
    let url = std::env::var("SOV_TEST_DATABASE_URL").ok()?;
    let mut cfg: Config = url.parse().unwrap();
    cfg.dbname("postgres");
    Some(cfg)
}

macro_rules! require_pg {
    () => {
        match admin_config() {
            Some(cfg) => cfg,
            None => {
                eprintln!("SKIPPED: set SOV_TEST_DATABASE_URL to run the PostgreSQL tests");
                return;
            }
        }
    };
}

/// A throwaway database, dropped when the guard goes out of scope.
struct Db {
    admin: Config,
    name: String,
}

impl Db {
    fn new(admin: &Config) -> Self {
        let name = format!(
            "sov_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let mut a = admin.connect(NoTls).unwrap();
        // Role and schema creation is cluster-wide on first use, so serialise setup across tests.
        a.batch_execute("SELECT pg_advisory_lock(424242)").unwrap();
        a.batch_execute(&format!("CREATE DATABASE {name}")).unwrap();
        let mut c = db_config(admin, &name, None).connect(NoTls).unwrap();
        PgStore::<ManualClock>::migrate(&mut c).unwrap();
        c.batch_execute(
            "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'sov_conformance_app') THEN \
             CREATE ROLE sov_conformance_app LOGIN IN ROLE sov_app; END IF; END $$",
        )
        .unwrap();
        a.batch_execute("SELECT pg_advisory_unlock(424242)")
            .unwrap();
        Self {
            admin: admin.clone(),
            name,
        }
    }

    fn admin_client(&self) -> Client {
        db_config(&self.admin, &self.name, None)
            .connect(NoTls)
            .unwrap()
    }

    fn app_config(&self) -> Config {
        db_config(&self.admin, &self.name, Some("sov_conformance_app"))
    }

    fn store<C: sov_eventstore::Clock>(&self, clock: C) -> PgStore<C> {
        PgStore::connect_config(&self.app_config(), clock).unwrap()
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        if let Ok(mut a) = self.admin.connect(NoTls) {
            let _ = a.batch_execute(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.name
            ));
        }
    }
}

fn db_config(admin: &Config, name: &str, user: Option<&str>) -> Config {
    let mut c = admin.clone();
    c.dbname(name);
    if let Some(u) = user {
        c.user(u);
    }
    c
}

/// A store plus the database it lives in; the connection closes before the database is dropped.
struct Owned {
    store: PgStore<ManualClock>,
    _db: Db,
}

impl EventStore for Owned {
    fn append(&mut self, p: &str, c: &Command) -> Result<Receipt, StoreError> {
        self.store.append(p, c)
    }
    fn append_at(&mut self, p: &str, c: &Command, h: u64) -> Result<Receipt, StoreError> {
        self.store.append_at(p, c, h)
    }
    fn read_stream(&mut self, p: &str, s: &str, v: u64) -> Result<Vec<StoredEvent>, StoreError> {
        self.store.read_stream(p, s, v)
    }
    fn read_partition(
        &mut self,
        p: &str,
        a: u64,
        l: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        self.store.read_partition(p, a, l)
    }
    fn head(&mut self, p: &str) -> Result<Head, StoreError> {
        self.store.head(p)
    }
    fn as_of(&mut self, p: &str, s: &str, v: i64, k: i64) -> Result<Vec<StoredEvent>, StoreError> {
        self.store.as_of(p, s, v, k)
    }
}

fn cmd(id: &str, stream: &str, expected: Expected, payload: &[u8]) -> Command {
    Command {
        command_id: id.to_owned(),
        actor: "u:test".to_owned(),
        correlation_id: String::new(),
        stream: stream.to_owned(),
        expected,
        events: vec![NewEvent {
            event_type: "E".to_owned(),
            schema_version: 1,
            payload: payload.to_vec(),
            valid_time_us: 7,
        }],
    }
}

#[test]
fn postgres_passes_the_same_conformance_suite_as_the_memory_store() {
    let admin = require_pg!();
    conformance::run_all(|clock| {
        let db = Db::new(&admin);
        Owned {
            store: db.store(clock),
            _db: db,
        }
    });
}

#[test]
fn migration_is_idempotent_and_recorded() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let mut c = db.admin_client();
    PgStore::<ManualClock>::migrate(&mut c).unwrap();
    PgStore::<ManualClock>::migrate(&mut c).unwrap();
    let n: i64 = c
        .query_one(
            "SELECT count(*) FROM sov.schema_migrations WHERE version = 1",
            &[],
        )
        .unwrap()
        .get(0);
    assert_eq!(n, 1);
}

#[test]
fn the_database_refuses_bad_writes_from_any_client_even_without_our_code() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let mut s = db.store(ManualClock::new(1_000));
    s.append("p", &cmd("c1", "s", Expected::Any, b"x")).unwrap();

    let mut app = db_config(&db.admin, &db.name, Some("sov_conformance_app"))
        .connect(NoTls)
        .unwrap();
    let mut root = db.admin_client();
    let refused = |c: &mut Client, sql: &str, needle: &str| {
        let e = c.batch_execute(sql).unwrap_err().to_string();
        let msg = c
            .batch_execute(sql)
            .err()
            .and_then(|e| e.as_db_error().map(|d| d.message().to_owned()))
            .unwrap_or(e);
        assert!(
            msg.contains(needle),
            "{sql}\n  expected {needle:?} in {msg:?}"
        );
    };
    // Least privilege: the application role cannot even try to change history or the head.
    refused(
        &mut app,
        "UPDATE sov.events SET actor = 'x'",
        "permission denied",
    );
    refused(&mut app, "DELETE FROM sov.events", "permission denied");
    refused(&mut app, "TRUNCATE sov.events", "permission denied");
    refused(
        &mut app,
        "UPDATE sov.partition_head SET last_seq = 0",
        "permission denied",
    );
    refused(
        &mut app,
        "INSERT INTO sov.partition_head VALUES ('forged', 0, decode(repeat('00',32),'hex'), 0)",
        "permission denied",
    );
    // Forged inserts fail the chain checks.
    let head: Vec<u8> = root
        .query_one(
            "SELECT last_hash FROM sov.partition_head WHERE partition_id='p'",
            &[],
        )
        .unwrap()
        .get(0);
    let hex = sov_evidence::Digest(<[u8; 32]>::try_from(head).unwrap()).to_hex();
    let ins = |seq: i64, ver: i64, prev: &str, hash: &str, rec: i64| {
        format!(
            "INSERT INTO sov.events VALUES ('p',{seq},'s',{ver},'E',1,''::bytea,0,{rec},'a','','forged-{seq}',0,decode('{prev}','hex'),decode('{hash}','hex'))"
        )
    };
    let z = "00".repeat(32);
    refused(&mut app, &ins(2, 2, &hex, &z, 2_000), "hash mismatch");
    refused(&mut app, &ins(9, 2, &hex, &z, 2_000), "sequence gap");
    refused(&mut app, &ins(2, 2, &z, &z, 2_000), "chain broken");
    refused(
        &mut app,
        &ins(2, 2, &hex, &z, 5),
        "recorded time went backwards",
    );
    refused(&mut app, &ins(2, 5, &hex, &z, 2_000), "stream version gap");
    // Even the owner cannot alter history through ordinary SQL.
    refused(
        &mut root,
        "UPDATE sov.events SET payload = '\\x00'",
        "append-only",
    );
    refused(&mut root, "DELETE FROM sov.events", "append-only");
    refused(&mut root, "TRUNCATE sov.events", "append-only");
    refused(
        &mut root,
        "UPDATE sov.partition_head SET last_seq = 0",
        "appending events",
    );
    assert_eq!(s.head("p").unwrap().seq, 1, "nothing changed");
    verify_partition(&mut s, "p").unwrap();
}

#[test]
fn rewriting_history_with_the_guards_switched_off_is_still_detected() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let clock = ManualClock::new(1_000);
    let mut s = db.store(clock.clone());
    for i in 0..6u32 {
        clock.set(1_000 + i64::from(i));
        s.append(
            "p",
            &cmd(&format!("c{i}"), "s", Expected::Any, &i.to_be_bytes()),
        )
        .unwrap();
    }
    verify_partition(&mut s, "p").unwrap();
    let mut root = db.admin_client();

    // 1. Alter a payload (an insider with ownership disables the triggers first).
    root.batch_execute("ALTER TABLE sov.events DISABLE TRIGGER USER")
        .unwrap();
    root.batch_execute("UPDATE sov.events SET payload = '\\x63' WHERE seq = 3")
        .unwrap();
    match verify_partition(&mut s, "p") {
        Err(StoreError::Corrupt(e)) => {
            assert_eq!((e.seq, e.problem), (3, ChainProblem::HashMismatch));
        }
        other => panic!("expected corruption, got {other:?}"),
    }
    let sql: Option<(i64, String)> = root
        .query_opt("SELECT seq, problem FROM sov.verify_partition('p')", &[])
        .unwrap()
        .map(|r| (r.get(0), r.get(1)));
    assert_eq!(
        sql,
        Some((3, "hash mismatch".to_owned())),
        "the database's own check agrees"
    );
    root.batch_execute(
        "UPDATE sov.events SET payload = convert_to('', 'UTF8') || int4send(2) WHERE seq = 3",
    )
    .unwrap();
    // restore the original payload bytes (2 as big-endian u32) to continue with other tampering
    root.batch_execute("UPDATE sov.events SET payload = '\\x00000002' WHERE seq = 3")
        .unwrap();
    verify_partition(&mut s, "p").unwrap();

    // 2. Delete an event from the middle.
    root.batch_execute("DELETE FROM sov.events WHERE seq = 4")
        .unwrap();
    match verify_partition(&mut s, "p") {
        Err(StoreError::Corrupt(e)) => assert_eq!(e.problem, ChainProblem::SequenceGap),
        other => panic!("expected a gap, got {other:?}"),
    }
    let sql: Option<String> = root
        .query_opt("SELECT problem FROM sov.verify_partition('p')", &[])
        .unwrap()
        .map(|r| r.get(0));
    assert_eq!(sql.as_deref(), Some("sequence gap"));
    root.batch_execute("ALTER TABLE sov.events ENABLE TRIGGER USER")
        .unwrap();
}

#[test]
fn cutting_off_the_tail_is_caught_by_comparing_with_the_head() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let mut s = db.store(ManualClock::new(1_000));
    for i in 0..4u32 {
        s.append("p", &cmd(&format!("c{i}"), "s", Expected::Any, b"x"))
            .unwrap();
    }
    let mut root = db.admin_client();
    root.batch_execute("ALTER TABLE sov.events DISABLE TRIGGER USER")
        .unwrap();
    root.batch_execute("DELETE FROM sov.events WHERE seq = 4")
        .unwrap();
    assert!(
        matches!(verify_partition(&mut s, "p"), Err(StoreError::Corrupt(_))),
        "the head still records 4 events"
    );
}

#[test]
fn many_writers_on_one_partition_produce_one_intact_chain() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let handles: Vec<_> = (0..8u32)
        .map(|t| {
            let cfg = db.app_config();
            std::thread::spawn(move || {
                let mut s = PgStore::connect_config(&cfg, SystemClock).unwrap();
                for i in 0..25u32 {
                    let stream = format!("s{}", (t + i) % 4);
                    s.append(
                        "p",
                        &cmd(&format!("t{t}-c{i}"), &stream, Expected::Any, &[1]),
                    )
                    .unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let mut s = db.store(SystemClock);
    let head = verify_partition(&mut s, "p").unwrap();
    assert_eq!(head.seq, 200);
    let all = s.read_partition("p", 0, 1000).unwrap();
    let mut ids: Vec<&str> = all.iter().map(|e| e.command_id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 200, "every command applied exactly once");
    for k in 0..4 {
        let n = s.read_stream("p", &format!("s{k}"), 1).unwrap().len();
        assert_eq!(n, 50, "stream s{k}");
    }
}

#[test]
fn racing_on_one_stream_with_optimistic_concurrency_loses_nothing_and_gaps_nothing() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let handles: Vec<_> = (0..8u32)
        .map(|t| {
            let cfg = db.app_config();
            std::thread::spawn(move || {
                let mut s = PgStore::connect_config(&cfg, SystemClock).unwrap();
                let mut conflicts = 0u32;
                for i in 0..10u32 {
                    loop {
                        let v = s.read_stream("p", "hot", 1).unwrap().len() as u64;
                        let expected = if v == 0 {
                            Expected::NoStream
                        } else {
                            Expected::Version(v)
                        };
                        match s.append(
                            "p",
                            &cmd(
                                &format!("t{t}-{i}"),
                                "hot",
                                expected,
                                &[u8::try_from(t).unwrap()],
                            ),
                        ) {
                            Ok(r) => {
                                assert_eq!(r.outcome, Outcome::Written);
                                break;
                            }
                            Err(StoreError::WrongExpectedVersion { .. }) => conflicts += 1,
                            Err(e) => panic!("unexpected {e}"),
                        }
                    }
                }
                conflicts
            })
        })
        .collect();
    let conflicts: u32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    let mut s = db.store(SystemClock);
    let events = s.read_stream("p", "hot", 1).unwrap();
    assert_eq!(events.len(), 80);
    assert_eq!(
        events.iter().map(|e| e.stream_version).collect::<Vec<_>>(),
        (1..=80).collect::<Vec<u64>>()
    );
    verify_partition(&mut s, "p").unwrap();
    eprintln!("optimistic-concurrency conflicts resolved by retry: {conflicts}");
}

#[test]
fn the_same_command_sent_by_many_clients_at_once_is_applied_exactly_once() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let cfg = db.app_config();
            std::thread::spawn(move || {
                let mut s = PgStore::connect_config(&cfg, SystemClock).unwrap();
                s.append("p", &cmd("one-command", "s", Expected::NoStream, b"only"))
                    .unwrap()
                    .outcome
            })
        })
        .collect();
    let outcomes: Vec<Outcome> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        outcomes.iter().filter(|o| **o == Outcome::Written).count(),
        1
    );
    assert_eq!(
        outcomes.iter().filter(|o| **o == Outcome::Replayed).count(),
        7
    );
    let mut s = db.store(SystemClock);
    assert_eq!(s.read_partition("p", 0, 100).unwrap().len(), 1);
}

#[test]
fn a_batch_that_fails_halfway_is_rolled_back_completely() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let mut root = db.admin_client();
    root.batch_execute(
        "CREATE FUNCTION sov.boom() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         IF NEW.event_type = 'BOOM' THEN RAISE EXCEPTION 'injected failure'; END IF; RETURN NEW; END $$; \
         CREATE TRIGGER events_aaa_boom BEFORE INSERT ON sov.events FOR EACH ROW EXECUTE FUNCTION sov.boom();",
    )
    .unwrap();
    let mut s = db.store(ManualClock::new(1_000));
    s.append("p", &cmd("c0", "s", Expected::NoStream, b"a"))
        .unwrap();
    let before = s.head("p").unwrap();
    let mut bad = cmd("c1", "s", Expected::Version(1), b"b");
    bad.events.push(NewEvent {
        event_type: "BOOM".to_owned(),
        schema_version: 1,
        payload: vec![],
        valid_time_us: 0,
    });
    match s.append("p", &bad) {
        Err(StoreError::Backend(m)) => assert!(m.contains("injected failure"), "{m}"),
        other => panic!("expected the injected failure, got {other:?}"),
    }
    assert_eq!(
        s.head("p").unwrap(),
        before,
        "the first event of the failed batch was not kept"
    );
    assert_eq!(s.read_stream("p", "s", 1).unwrap().len(), 1);
    // The store is still healthy and the command id was not consumed.
    let fixed = cmd("c1", "s", Expected::Version(1), b"b");
    assert_eq!(s.append("p", &fixed).unwrap().outcome, Outcome::Written);
    verify_partition(&mut s, "p").unwrap();
}

// ---- the ledger on PostgreSQL (foundation F2, ADR eng-0020) ----

use sov_ledger_es::{EventLedger, Op};
use sov_ledger_port::{
    AccountId, AccountView, LedgerError, LedgerPort, NewTransfer, TransferId, TransferKind,
    TransferRecord,
};

type PgLedger = EventLedger<PgStore<SystemClock>, SystemClock>;

/// A ledger plus its throwaway database, so the port suite can build a fresh one per test.
struct OwnedLedger {
    ledger: PgLedger,
    _db: Db,
}

impl LedgerPort for OwnedLedger {
    fn open_account(&mut self, id: AccountId, guarded: bool) -> Result<(), LedgerError> {
        self.ledger.open_account(id, guarded)
    }
    fn create_transfer(&mut self, t: NewTransfer) -> Result<(), LedgerError> {
        self.ledger.create_transfer(t)
    }
    fn post_pending(&mut self, id: TransferId) -> Result<(), LedgerError> {
        self.ledger.post_pending(id)
    }
    fn void_pending(&mut self, id: TransferId) -> Result<(), LedgerError> {
        self.ledger.void_pending(id)
    }
    fn accounts(&self) -> Vec<AccountView> {
        self.ledger.accounts()
    }
    fn transfers(&self) -> Vec<TransferRecord> {
        self.ledger.transfers()
    }
}

/// The ledger contract: `Unavailable` means "outcome unknown, retrying is safe", so callers retry.
fn retrying(mut call: impl FnMut() -> Result<(), LedgerError>) -> Result<(), LedgerError> {
    for _ in 0..200 {
        match call() {
            Err(LedgerError::Unavailable(_)) => {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            other => return other,
        }
    }
    Err(LedgerError::Unavailable(
        "gave up after 200 retries".to_owned(),
    ))
}

fn pg_ledger(db: &Db, writer: &str) -> PgLedger {
    EventLedger::open(db.store(SystemClock), "ledger", SystemClock, writer).unwrap()
}

#[test]
fn the_ledger_on_postgres_passes_the_ledger_port_suite() {
    let admin = require_pg!();
    sov_ledger_port::suite::run(|| {
        let db = Db::new(&admin);
        OwnedLedger {
            ledger: pg_ledger(&db, "suite"),
            _db: db,
        }
    });
}

#[test]
fn concurrent_connections_fighting_over_a_guarded_balance_never_overspend_and_lose_nothing() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let (funds, guarded, sink) = (AccountId(1), AccountId(2), AccountId(3));
    let mut setup = pg_ledger(&db, "setup");
    setup.open_account(funds, false).unwrap();
    setup.open_account(guarded, true).unwrap();
    setup.open_account(sink, false).unwrap();
    setup
        .create_transfer(NewTransfer {
            id: TransferId(1),
            debit: funds,
            credit: guarded,
            amount: 1_000,
            kind: TransferKind::Single,
        })
        .unwrap();
    let setup_events = setup.position();

    let handles: Vec<_> = (0..8u64)
        .map(|t| {
            let cfg = db.app_config();
            std::thread::spawn(move || {
                let store = PgStore::connect_config(&cfg, SystemClock).unwrap();
                let mut l = EventLedger::open(store, "ledger", SystemClock, &format!("thread-{t}"))
                    .unwrap();
                let mut rng = sov_sim::Rng::new(t + 1);
                let (mut accepted, mut rejected_guard) = (0u64, 0u64);
                for i in 0..40u64 {
                    // Ids are disjoint per thread so every accepted operation is distinct and countable.
                    let id = TransferId(1_000 * (t + 1) + i);
                    let kind = if rng.chance(1, 2) {
                        TransferKind::Pending
                    } else {
                        TransferKind::Single
                    };
                    let amount = 1 + rng.below(60);
                    let create = NewTransfer {
                        id,
                        debit: guarded,
                        credit: sink,
                        amount,
                        kind,
                    };
                    match retrying(|| l.create_transfer(create)) {
                        Ok(()) => {
                            accepted += 1;
                            if kind == TransferKind::Pending {
                                // Settle or release the reservation so balances move.
                                let post = rng.chance(1, 2);
                                let settle = retrying(|| {
                                    if post {
                                        l.post_pending(id)
                                    } else {
                                        l.void_pending(id)
                                    }
                                });
                                assert_eq!(settle, Ok(()));
                                accepted += 1;
                            }
                        }
                        Err(LedgerError::GuardViolation(a)) => {
                            assert_eq!(a, guarded);
                            rejected_guard += 1;
                        }
                        Err(e) => panic!("unexpected {e:?}"),
                    }
                }
                (accepted, rejected_guard)
            })
        })
        .collect();
    let (mut accepted, mut rejected) = (0u64, 0u64);
    for h in handles {
        let (a, r) = h.join().unwrap();
        accepted += a;
        rejected += r;
    }
    assert!(
        accepted > 50 && rejected > 20,
        "the contention was real: {accepted} accepted, {rejected} refused by the guard"
    );

    // Recovery proves the whole history: the chain verifies, every event is accepted by the rules in order.
    let check = pg_ledger(&db, "checker");
    let g = check.account(guarded).unwrap();
    assert!(
        g.debits_posted + g.debits_pending <= g.credits_posted,
        "the guarded account was overspent: {g:?}"
    );
    assert_eq!(
        check.position(),
        setup_events + accepted,
        "exactly the accepted operations are in the history"
    );
    let mut store = db.store(SystemClock);
    verify_partition(&mut store, "ledger").unwrap();
    eprintln!("postgres ledger stress: {accepted} accepted, {rejected} refused by the guard, guarded account ends at {g:?}");
}

#[test]
fn restarting_a_postgres_ledger_rebuilds_exactly_the_same_state() {
    let admin = require_pg!();
    let db = Db::new(&admin);
    let mut a = pg_ledger(&db, "w");
    let mut rng = sov_sim::Rng::new(11);
    for id in 1..=5u32 {
        a.open_account(AccountId(id), id % 2 == 0).unwrap();
    }
    for i in 0..200u64 {
        let op = Op::CreateTransfer(NewTransfer {
            id: TransferId(i + 1),
            debit: AccountId(u32::try_from(1 + rng.below(5)).unwrap()),
            credit: AccountId(u32::try_from(1 + rng.below(5)).unwrap()),
            amount: rng.below(30),
            kind: if rng.chance(1, 2) {
                TransferKind::Pending
            } else {
                TransferKind::Single
            },
        });
        let _ = a.execute(op);
    }
    let (accounts, transfers) = (a.accounts(), a.transfers());
    drop(a);
    let b = pg_ledger(&db, "w");
    assert_eq!(b.accounts(), accounts);
    assert_eq!(b.transfers(), transfers);
}
