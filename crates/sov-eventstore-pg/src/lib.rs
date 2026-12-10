//! PostgreSQL backend for [`sov_eventstore::EventStore`] (ADR eng-0018, eng-0019).
//!
//! The database does the enforcing: its schema refuses updates and deletes, requires every event to
//! carry the next sequence number, the previous hash and a correct hash, and keeps recorded time
//! monotonic (see `migrations/0001_event_store.sql`). This crate computes the hashes with
//! [`sov_eventstore::event_hash`], serialises appends per partition with an advisory lock, and maps
//! results back into the shared types. It must pass the same conformance suite as the in-memory
//! reference, and anything it returns can be re-checked with [`sov_eventstore::verify_partition`].
//!
//! Connections use no TLS yet; run against a local socket or a protected network until the transport
//! decision (ADR eng-0019) is made.

use postgres::{Client, Config, NoTls, Row};
use sov_eventstore::{
    event_hash, same_command, validate, Clock, Command, EventStore, Expected, Head, Outcome,
    Receipt, StoreError, StoredEvent,
};
use sov_evidence::Digest;

/// The schema migration, embedded so a binary needs no files beside it.
pub const MIGRATION_0001: &str = include_str!("../migrations/0001_event_store.sql");

/// Recorded time from the operating system's clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_us(&mut self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_micros()).ok())
            .unwrap_or(0)
    }
}

fn backend(e: &postgres::Error) -> StoreError {
    let detail = e.as_db_error().map_or_else(
        || e.to_string(),
        |d| format!("{}: {}", d.code().code(), d.message()),
    );
    StoreError::Backend(detail)
}

const COLUMNS: &str = "seq, stream, stream_version, event_type, schema_version, payload, \
    valid_time_us, recorded_time_us, actor, correlation_id, command_id, batch_index, prev_hash, hash";

fn digest(bytes: Vec<u8>) -> Result<Digest, StoreError> {
    <[u8; 32]>::try_from(bytes)
        .map(Digest)
        .map_err(|_| StoreError::Backend("a stored hash is not 32 bytes".to_owned()))
}

fn to_u64(v: i64, what: &str) -> Result<u64, StoreError> {
    u64::try_from(v).map_err(|_| StoreError::Backend(format!("{what} is negative in storage")))
}

fn row_to_event(row: &Row) -> Result<StoredEvent, StoreError> {
    let get_err = |e: postgres::Error| backend(&e);
    Ok(StoredEvent {
        seq: to_u64(row.try_get(0).map_err(get_err)?, "seq")?,
        stream: row.try_get(1).map_err(get_err)?,
        stream_version: to_u64(row.try_get(2).map_err(get_err)?, "stream_version")?,
        event_type: row.try_get(3).map_err(get_err)?,
        schema_version: u32::try_from(row.try_get::<_, i32>(4).map_err(get_err)?)
            .map_err(|_| StoreError::Backend("schema_version is negative".to_owned()))?,
        payload: row.try_get(5).map_err(get_err)?,
        valid_time_us: row.try_get(6).map_err(get_err)?,
        recorded_time_us: row.try_get(7).map_err(get_err)?,
        actor: row.try_get(8).map_err(get_err)?,
        correlation_id: row.try_get(9).map_err(get_err)?,
        command_id: row.try_get(10).map_err(get_err)?,
        batch_index: u32::try_from(row.try_get::<_, i32>(11).map_err(get_err)?)
            .map_err(|_| StoreError::Backend("batch_index is negative".to_owned()))?,
        prev_hash: digest(row.try_get(12).map_err(get_err)?)?,
        hash: digest(row.try_get(13).map_err(get_err)?)?,
    })
}

/// An event store in PostgreSQL.
pub struct PgStore<C: Clock> {
    client: Client,
    clock: C,
}

impl<C: Clock> std::fmt::Debug for PgStore<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PgStore { .. }")
    }
}

impl<C: Clock> PgStore<C> {
    /// Connects with a libpq-style configuration string (no TLS; see the crate docs).
    ///
    /// # Errors
    /// [`StoreError::Backend`] if the string is invalid or the server cannot be reached.
    pub fn connect(config: &str, clock: C) -> Result<Self, StoreError> {
        let config: Config = config
            .parse()
            .map_err(|e: postgres::Error| StoreError::Backend(e.to_string()))?;
        Self::connect_config(&config, clock)
    }

    /// Connects with a parsed configuration.
    ///
    /// # Errors
    /// [`StoreError::Backend`] if the server cannot be reached.
    pub fn connect_config(config: &Config, clock: C) -> Result<Self, StoreError> {
        let client = config.connect(NoTls).map_err(|e| backend(&e))?;
        Ok(Self { client, clock })
    }

    /// Wraps an existing client.
    #[must_use]
    pub fn from_client(client: Client, clock: C) -> Self {
        Self { client, clock }
    }

    /// Applies the schema if it is not present. Safe to call repeatedly and concurrently; it needs a
    /// role that may create schemas and roles, so run it as an administrator, not as the application.
    ///
    /// # Errors
    /// [`StoreError::Backend`] if the migration fails.
    pub fn migrate(client: &mut Client) -> Result<(), StoreError> {
        let mut tx = client.transaction().map_err(|e| backend(&e))?;
        tx.execute(
            "SELECT pg_advisory_xact_lock(hashtextextended('sov.migrate', 0))",
            &[],
        )
        .map_err(|e| backend(&e))?;
        let present: bool = tx
            .query_one(
                "SELECT to_regclass('sov.schema_migrations') IS NOT NULL",
                &[],
            )
            .and_then(|r| r.try_get(0))
            .map_err(|e| backend(&e))?;
        if !present {
            tx.batch_execute(MIGRATION_0001).map_err(|e| backend(&e))?;
        }
        tx.commit().map_err(|e| backend(&e))
    }

    /// The underlying client, for administrative queries.
    pub fn client(&mut self) -> &mut Client {
        &mut self.client
    }
}

fn expected_ok(expected: Expected, current: u64) -> bool {
    match expected {
        Expected::Any => true,
        Expected::NoStream => current == 0,
        Expected::Version(v) => current == v,
    }
}

fn to_i64(v: u64, what: &str) -> Result<i64, StoreError> {
    i64::try_from(v).map_err(|_| StoreError::Backend(format!("{what} does not fit in 64 bits")))
}

/// A retry of a command already applied: its original receipt, or a conflict if the content differs.
fn replay(
    tx: &mut postgres::Transaction<'_>,
    partition: &str,
    command: &Command,
) -> Result<Option<Receipt>, StoreError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM sov.events WHERE partition_id = $1 AND command_id = $2 ORDER BY batch_index"
    );
    let seen = tx
        .query(&sql, &[&partition, &command.command_id])
        .map_err(|e| backend(&e))?;
    if seen.is_empty() {
        return Ok(None);
    }
    let stored: Vec<StoredEvent> = seen.iter().map(row_to_event).collect::<Result<_, _>>()?;
    if !same_command(&stored, command) {
        return Err(StoreError::IdempotencyConflict(command.command_id.clone()));
    }
    let (a, b) = (&stored[0], &stored[stored.len() - 1]);
    Ok(Some(Receipt {
        outcome: Outcome::Replayed,
        first_seq: a.seq,
        last_seq: b.seq,
        stream_version: b.stream_version,
        head: b.hash,
    }))
}

/// The partition's head and the command's stream version, read under the partition lock.
fn position(
    tx: &mut postgres::Transaction<'_>,
    partition: &str,
    stream: &str,
) -> Result<(u64, Digest, i64, u64), StoreError> {
    let head = tx
        .query_one(
            "SELECT last_seq, last_hash, last_recorded_us FROM sov.partition_head WHERE partition_id = $1",
            &[&partition],
        )
        .map_err(|e| backend(&e))?;
    let (last_seq, last_hash, last_recorded): (i64, Vec<u8>, i64) = (
        head.try_get(0).map_err(|e| backend(&e))?,
        head.try_get(1).map_err(|e| backend(&e))?,
        head.try_get(2).map_err(|e| backend(&e))?,
    );
    let version = tx
        .query_one(
            "SELECT COALESCE(max(stream_version), 0) FROM sov.events WHERE partition_id = $1 AND stream = $2",
            &[&partition, &stream],
        )
        .and_then(|r| r.try_get::<_, i64>(0))
        .map_err(|e| backend(&e))?;
    Ok((
        to_u64(last_seq, "last_seq")?,
        digest(last_hash)?,
        last_recorded,
        to_u64(version, "stream version")?,
    ))
}

/// Hashes and inserts a command's events, chained after `prev`, starting at partition position
/// `seq + 1` and stream version `version + 1`.
fn insert_events(
    tx: &mut postgres::Transaction<'_>,
    partition: &str,
    command: &Command,
    start: (u64, Digest, u64),
    recorded: i64,
) -> Result<Receipt, StoreError> {
    let (mut seq, mut prev, mut version) = start;
    let first = seq + 1;
    let insert = tx
        .prepare(
            "INSERT INTO sov.events (partition_id, seq, stream, stream_version, event_type, schema_version, \
             payload, valid_time_us, recorded_time_us, actor, correlation_id, command_id, batch_index, \
             prev_hash, hash) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
        )
        .map_err(|e| backend(&e))?;
    for (i, e) in command.events.iter().enumerate() {
        seq += 1;
        version += 1;
        let batch_index =
            u32::try_from(i).map_err(|_| StoreError::Invalid("too many events".to_owned()))?;
        let mut stored = StoredEvent {
            seq,
            stream: command.stream.clone(),
            stream_version: version,
            event_type: e.event_type.clone(),
            schema_version: e.schema_version,
            payload: e.payload.clone(),
            valid_time_us: e.valid_time_us,
            recorded_time_us: recorded,
            actor: command.actor.clone(),
            correlation_id: command.correlation_id.clone(),
            command_id: command.command_id.clone(),
            batch_index,
            prev_hash: prev,
            hash: prev,
        };
        stored.hash = event_hash(partition, &stored);
        let schema = i32::try_from(stored.schema_version)
            .map_err(|_| StoreError::Invalid("schema_version is too large".to_owned()))?;
        let batch = i32::try_from(batch_index)
            .map_err(|_| StoreError::Invalid("too many events".to_owned()))?;
        tx.execute(
            &insert,
            &[
                &partition,
                &to_i64(stored.seq, "seq")?,
                &stored.stream,
                &to_i64(stored.stream_version, "stream_version")?,
                &stored.event_type,
                &schema,
                &stored.payload,
                &stored.valid_time_us,
                &stored.recorded_time_us,
                &stored.actor,
                &stored.correlation_id,
                &stored.command_id,
                &batch,
                &stored.prev_hash.0.as_slice(),
                &stored.hash.0.as_slice(),
            ],
        )
        .map_err(|e| backend(&e))?;
        prev = stored.hash;
    }
    Ok(Receipt {
        outcome: Outcome::Written,
        first_seq: first,
        last_seq: seq,
        stream_version: version,
        head: prev,
    })
}

impl<C: Clock> PgStore<C> {
    fn append_inner(
        &mut self,
        partition: &str,
        command: &Command,
        head_seq: Option<u64>,
    ) -> Result<Receipt, StoreError> {
        validate(partition, command)?;
        let now = self.clock.now_us();
        let mut tx = self.client.transaction().map_err(|e| backend(&e))?;
        // One writer per partition at a time; the database's own trigger enforces the chain regardless.
        tx.execute(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            &[&partition],
        )
        .map_err(|e| backend(&e))?;
        tx.execute("SELECT sov.ensure_partition($1)", &[&partition])
            .map_err(|e| backend(&e))?;
        if let Some(receipt) = replay(&mut tx, partition, command)? {
            return Ok(receipt);
        }
        let (seq, hash, last_recorded, version) = position(&mut tx, partition, &command.stream)?;
        if let Some(expected) = head_seq {
            if expected != seq {
                return Err(StoreError::StaleHead {
                    expected,
                    actual: seq,
                });
            }
        }
        if !expected_ok(command.expected, version) {
            return Err(StoreError::WrongExpectedVersion {
                expected: command.expected,
                actual: version,
            });
        }
        let receipt = insert_events(
            &mut tx,
            partition,
            command,
            (seq, hash, version),
            now.max(last_recorded),
        )?;
        tx.commit().map_err(|e| backend(&e))?;
        Ok(receipt)
    }
}

impl<C: Clock> EventStore for PgStore<C> {
    fn append(&mut self, partition: &str, command: &Command) -> Result<Receipt, StoreError> {
        self.append_inner(partition, command, None)
    }

    fn append_at(
        &mut self,
        partition: &str,
        command: &Command,
        head_seq: u64,
    ) -> Result<Receipt, StoreError> {
        self.append_inner(partition, command, Some(head_seq))
    }

    fn read_stream(
        &mut self,
        partition: &str,
        stream: &str,
        from_version: u64,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM sov.events WHERE partition_id = $1 AND stream = $2 AND stream_version >= $3 ORDER BY stream_version"
        );
        let rows = self
            .client
            .query(
                &sql,
                &[&partition, &stream, &to_i64(from_version, "from_version")?],
            )
            .map_err(|e| backend(&e))?;
        rows.iter().map(row_to_event).collect()
    }

    fn read_partition(
        &mut self,
        partition: &str,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM sov.events WHERE partition_id = $1 AND seq > $2 ORDER BY seq LIMIT $3"
        );
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = self
            .client
            .query(
                &sql,
                &[&partition, &to_i64(after_seq, "after_seq")?, &limit],
            )
            .map_err(|e| backend(&e))?;
        rows.iter().map(row_to_event).collect()
    }

    fn head(&mut self, partition: &str) -> Result<Head, StoreError> {
        let rows = self
            .client
            .query(
                "SELECT last_seq, last_hash, last_recorded_us FROM sov.partition_head WHERE partition_id = $1",
                &[&partition],
            )
            .map_err(|e| backend(&e))?;
        match rows.first() {
            None => Ok(Head {
                seq: 0,
                hash: sov_eventstore::genesis_hash(partition),
                recorded_time_us: 0,
            }),
            Some(r) => Ok(Head {
                seq: to_u64(r.try_get(0).map_err(|e| backend(&e))?, "last_seq")?,
                hash: digest(r.try_get(1).map_err(|e| backend(&e))?)?,
                recorded_time_us: r.try_get(2).map_err(|e| backend(&e))?,
            }),
        }
    }

    fn as_of(
        &mut self,
        partition: &str,
        stream: &str,
        valid_at_us: i64,
        known_at_us: i64,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM sov.events WHERE partition_id = $1 AND stream = $2 \
             AND valid_time_us <= $3 AND recorded_time_us <= $4 ORDER BY stream_version"
        );
        let rows = self
            .client
            .query(&sql, &[&partition, &stream, &valid_at_us, &known_at_us])
            .map_err(|e| backend(&e))?;
        rows.iter().map(row_to_event).collect()
    }
}
