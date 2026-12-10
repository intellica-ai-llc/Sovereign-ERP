# eng-0018: The event store: append-only, bitemporal, hash-chained, enforced by the database

- Status: accepted
- Date: 2026-11-28

## Context
Every module of a complete ERP sits on one thing: the record of what happened. arc42 ADR 003 chose an event store on PostgreSQL; arc42 Appendix O (foundation F1) made it the first platform item to build. It must hold for ten years, survive crashes, resist tampering by anyone including insiders, support late entries and corrections without ever editing history, and be checkable by someone who does not trust us. Incumbents record history inside their own application layer; a log there proves nothing to an outsider.

## Decision
- **Partitions.** Events are appended to a *partition* (a tenant or a deployment cell). Each partition is one hash chain, so partitions never contend and a cell can be moved or archived whole.
- **Two times.** Callers supply *valid time* (when it happened). The store assigns *recorded time* from an injected clock and never lets it go backwards within a partition. History is never edited: a correction is a new event recorded later and valid earlier. `as_of(valid, known)` answers "what did we believe at K about the world at V".
- **The chain.** Event n is hashed with the hash of event n-1; the first event chains to a per-partition genesis hash. `event_hash` fixes the bytes (domain-separated, length-prefixed, big-endian) and is pinned by known-answer vectors from an independent Python implementation; the SQL trigger is a third implementation and must agree.
- **Commands.** A command appends one or more events to one stream atomically, with optimistic concurrency (`Expected::Any | NoStream | Version(n)`) and an idempotency key (`command_id`): a retry returns the original receipt, a retry with different content is refused.
- **The database enforces, whatever the client does.** `UPDATE`, `DELETE` and `TRUNCATE` are refused for every role; each insert must carry the next sequence number, the previous hash and a correct hash; recorded time and stream versions are checked; head rows can be created only by `ensure_partition` and move only as a consequence of an insert. The application role is least-privilege: it can read, insert events and create partitions, nothing else.
- **Defence in depth.** An owner can still drop triggers. That is what the chain is for: `sov_eventstore::verify_partition` (SHA-256 only, no trust in the driver or the database) and `sov.verify_partition` (SQL) re-check history, and the stored head is compared with the verified head so cutting off the tail is detected. Anchoring the head outside the database (the Evidence Pack, ADR 048 and 049) is what makes a *complete* rewrite detectable.
- **Crates.** `sov-eventstore` (no third-party dependency): types, format, verifier, reference in-memory store, conformance suite. `sov-eventstore-pg`: the PostgreSQL backend and migration. Both must pass the same conformance suite.
- **Writers.** One writer per partition at a time (advisory lock; the trigger's row lock is the safety net).

## Evidence
Tests: conformance suite on the memory store and on PostgreSQL 16.16 (hash vectors, expected-version rules, idempotent retries, atomic failure, bitemporal reads, clock going backwards, partition independence, awkward strings, long history); database refusals from a least-privilege role and from the owner; tamper detection with guards switched off (altered payload, deleted event, cut tail), by both verifiers; 8 concurrent writers on one partition; 8 racing optimistic-concurrency writers; 8 clients sending the same command; a batch failing halfway rolls back fully. Mutation checks: removing the chain trigger, removing the append-only trigger, or changing the hash format each fails the suite. Crash test: three `kill -9` rounds of the whole database mid-write, restart, verify: every acknowledged command present in full, none half-written, chain intact (2,282 commands, 4,563 events).

## Consequences and limits
- Not measured: throughput (one writer per partition is the design limit), latency, table growth, partitioning of the events table, backup and restore at scale, replication.
- The crash test kills the database process. It does not prove survival of power or disk loss; that needs a drill on the real storage. Only PostgreSQL 16 has been run.
- No TLS yet (ADR eng-0019). No signatures, Merkle checkpoints or external head anchoring yet (ADR 048, 049): until then an owner who rewrites a whole partition consistently is detectable only if someone recorded the head.
- Payloads are opaque bytes; the schema registry and upcasting policy (ADR 060) are not built. Recorded time trusts the host clock apart from monotonicity.
- No cross-partition ordering. Projections, read models and the ledger adapter (F2) are separate work.
