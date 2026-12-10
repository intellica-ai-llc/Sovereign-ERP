//! The reference implementation of [`EventStore`]: everything in memory, no I/O. It defines the
//! behaviour every other backend must match (see [`crate::conformance`]) and is what simulations use.

use crate::{
    event_hash, genesis_hash, same_command, validate, Clock, Command, EventStore, Expected, Head,
    Outcome, Receipt, StoreError, StoredEvent,
};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Default)]
struct Partition {
    events: Vec<StoredEvent>,
    versions: HashMap<String, u64>,
    /// command id -> (index of its first event in `events`, number of events)
    commands: HashMap<String, (usize, usize)>,
}

/// An in-memory event store driven by an injected [`Clock`].
#[derive(Debug)]
pub struct MemoryStore<C: Clock> {
    clock: C,
    partitions: BTreeMap<String, Partition>,
}

impl<C: Clock> MemoryStore<C> {
    /// An empty store.
    #[must_use]
    pub fn new(clock: C) -> Self {
        Self {
            clock,
            partitions: BTreeMap::new(),
        }
    }

    /// Test support: the stored events of a partition, mutable, so tests can simulate tampering.
    pub fn events_mut(&mut self, partition: &str) -> Option<&mut Vec<StoredEvent>> {
        self.partitions.get_mut(partition).map(|p| &mut p.events)
    }
}

fn receipt(outcome: Outcome, events: &[StoredEvent], first: usize, len: usize) -> Option<Receipt> {
    let batch = events.get(first..first + len)?;
    let (a, b) = (batch.first()?, batch.last()?);
    Some(Receipt {
        outcome,
        first_seq: a.seq,
        last_seq: b.seq,
        stream_version: b.stream_version,
        head: b.hash,
    })
}

impl<C: Clock> MemoryStore<C> {
    fn append_inner(
        &mut self,
        partition: &str,
        command: &Command,
        head_seq: Option<u64>,
    ) -> Result<Receipt, StoreError> {
        validate(partition, command)?;
        let now = self.clock.now_us();
        let p = self.partitions.entry(partition.to_owned()).or_default();

        if let Some(&(first, len)) = p.commands.get(&command.command_id) {
            let stored = p.events.get(first..first + len).unwrap_or(&[]);
            return if same_command(stored, command) {
                receipt(Outcome::Replayed, &p.events, first, len)
                    .ok_or_else(|| StoreError::Backend("command index out of range".to_owned()))
            } else {
                Err(StoreError::IdempotencyConflict(command.command_id.clone()))
            };
        }

        if let Some(expected) = head_seq {
            let actual = p.events.last().map_or(0, |e| e.seq);
            if actual != expected {
                return Err(StoreError::StaleHead { expected, actual });
            }
        }
        let current = p.versions.get(&command.stream).copied().unwrap_or(0);
        let ok = match command.expected {
            Expected::Any => true,
            Expected::NoStream => current == 0,
            Expected::Version(v) => current == v,
        };
        if !ok {
            return Err(StoreError::WrongExpectedVersion {
                expected: command.expected,
                actual: current,
            });
        }

        let mut prev = p
            .events
            .last()
            .map_or_else(|| genesis_hash(partition), |e| e.hash);
        let last_recorded = p.events.last().map_or(i64::MIN, |e| e.recorded_time_us);
        let recorded = now.max(last_recorded);
        let first_index = p.events.len();
        let mut staged = Vec::with_capacity(command.events.len());
        for (i, e) in command.events.iter().enumerate() {
            let mut stored = StoredEvent {
                seq: u64::try_from(first_index + i + 1)
                    .map_err(|_| StoreError::Backend("sequence overflow".to_owned()))?,
                stream: command.stream.clone(),
                stream_version: current + u64::try_from(i + 1).unwrap_or(u64::MAX),
                event_type: e.event_type.clone(),
                schema_version: e.schema_version,
                payload: e.payload.clone(),
                valid_time_us: e.valid_time_us,
                recorded_time_us: recorded,
                actor: command.actor.clone(),
                correlation_id: command.correlation_id.clone(),
                command_id: command.command_id.clone(),
                batch_index: u32::try_from(i).unwrap_or(u32::MAX),
                prev_hash: prev,
                hash: prev,
            };
            stored.hash = event_hash(partition, &stored);
            prev = stored.hash;
            staged.push(stored);
        }
        let len = staged.len();
        p.versions.insert(
            command.stream.clone(),
            current + u64::try_from(len).unwrap_or(u64::MAX),
        );
        p.commands
            .insert(command.command_id.clone(), (first_index, len));
        p.events.extend(staged);
        receipt(Outcome::Written, &p.events, first_index, len)
            .ok_or_else(|| StoreError::Backend("command index out of range".to_owned()))
    }
}

impl<C: Clock> EventStore for MemoryStore<C> {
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
        Ok(self.partitions.get(partition).map_or_else(Vec::new, |p| {
            p.events
                .iter()
                .filter(|e| e.stream == stream && e.stream_version >= from_version)
                .cloned()
                .collect()
        }))
    }

    fn read_partition(
        &mut self,
        partition: &str,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        Ok(self.partitions.get(partition).map_or_else(Vec::new, |p| {
            p.events
                .iter()
                .filter(|e| e.seq > after_seq)
                .take(limit)
                .cloned()
                .collect()
        }))
    }

    fn head(&mut self, partition: &str) -> Result<Head, StoreError> {
        Ok(self
            .partitions
            .get(partition)
            .and_then(|p| p.events.last())
            .map_or_else(
                || Head {
                    seq: 0,
                    hash: genesis_hash(partition),
                    recorded_time_us: 0,
                },
                |e| Head {
                    seq: e.seq,
                    hash: e.hash,
                    recorded_time_us: e.recorded_time_us,
                },
            ))
    }

    fn as_of(
        &mut self,
        partition: &str,
        stream: &str,
        valid_at_us: i64,
        known_at_us: i64,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        Ok(self.partitions.get(partition).map_or_else(Vec::new, |p| {
            p.events
                .iter()
                .filter(|e| {
                    e.stream == stream
                        && e.valid_time_us <= valid_at_us
                        && e.recorded_time_us <= known_at_us
                })
                .cloned()
                .collect()
        }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::{verify_partition, ChainProblem, ManualClock};

    #[test]
    fn the_memory_store_passes_the_conformance_suite() {
        crate::conformance::run_all(MemoryStore::new);
    }

    #[test]
    fn tampering_with_the_store_is_caught_by_verify_partition() {
        let clock = ManualClock::new(1_000);
        let mut store = MemoryStore::new(clock.clone());
        for i in 0..6u64 {
            let c = Command {
                command_id: format!("c{i}"),
                actor: "a".to_owned(),
                correlation_id: String::new(),
                stream: "s".to_owned(),
                expected: Expected::Any,
                events: vec![crate::NewEvent {
                    event_type: "T".to_owned(),
                    schema_version: 1,
                    payload: vec![u8::try_from(i).unwrap()],
                    valid_time_us: 0,
                }],
            };
            clock.set(1_000 + i64::try_from(i).unwrap());
            store.append("p", &c).unwrap();
        }
        assert_eq!(verify_partition(&mut store, "p").unwrap().seq, 6);
        store.events_mut("p").unwrap()[2].payload = vec![99];
        match verify_partition(&mut store, "p") {
            Err(StoreError::Corrupt(e)) => {
                assert_eq!((e.seq, e.problem), (3, ChainProblem::HashMismatch));
            }
            other => panic!("expected corruption, got {other:?}"),
        }
    }
}
