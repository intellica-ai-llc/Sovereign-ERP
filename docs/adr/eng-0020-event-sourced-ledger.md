# eng-0020: The ledger as events: decisions by the reference ledger, safety from conditional appends

- Status: accepted
- Date: 2026-12-04

## Context
Foundation F1 (eng-0018) gave us a tamper-evident record. Foundation F2 puts the money rules on it: a `LedgerPort` implementation whose truth is the event store, correct with several writers, safe to retry after a failure whose outcome is unknown, and able to prove its own history on startup. Research (arc42 Appendix O, round 9) shows the field converging on the same method: an executable specification, differential testing of the production code against it, proofs only for the load-bearing invariants.

## Decision
- **`sov-ledger-es::EventLedger<S, C>`** implements `LedgerPort` over any `EventStore`. Events: `AccountOpened`, `TransferCreated`, `TransferPosted`, `TransferVoided` (payload schema version 1, fixed big-endian layouts, decoded strictly). Streams: `account/{id}`, `transfer/{id}`.
- **The reference ledger decides.** Each call is applied to a copy of the model-checked `MemLedger`; only accepted operations become events, so the history contains accepted operations and nothing else and the rules live in one place.
- **Conditional appends.** `EventStore::append_at(partition, command, head_seq)` (new in this change, implemented by the memory store and PostgreSQL, covered by the conformance suite) succeeds only if the partition is still at the position the decision was made on. Order of checks: replay of an applied command, then the head, then the stream's expected version. A losing writer refreshes (folds and verifies the new events) and decides again, with a short growing backoff and 64 attempts.
- **A rejection is only returned once the view is confirmed current** (found by the simulation: a stale writer rejected an operation using out-of-date state).
- **Writer identity.** Every ledger instance has a stable, unique writer name recorded as the actor. Only the same writer's retry is a replay; another writer's identical command is a conflict that triggers a refresh and re-decision (found by the simulation).
- **Retry safety.** Command ids are deterministic per operation (`create-transfer/7`, `post/7`, ...). `LedgerError::Unavailable` (new) means "outcome unknown; retrying is safe": a retry after a lost acknowledgement is recognised and folds the original event instead of writing twice.
- **Recovery proves integrity.** `EventLedger::open` verifies every link of the hash chain while folding, requires every event to be well-formed and accepted by the rules in order, runs the ledger invariants on the result and compares the head with the store's. Anything else is an error.

## Evidence
`cargo test -p sov-ledger-es`: the Ledger Port suite; a deterministic simulation of 24 seeds (7,680 random operations; 1,288 accepted, 6,392 rejected by the rules) with a failing store (220 failures before writing, 169 commits with the acknowledgement lost) and 331 restarts, comparing results and every balance with the reference ledger after every operation, then verifying the chain and that the history holds exactly the accepted operations; two writers cannot spend the same guarded balance; three writers taking turns agree with one model; tampered or forged histories are refused at open. Against PostgreSQL (`scripts/pg-test.sh`): the Ledger Port suite, restart rebuilds identical state, and 8 real concurrent connections fighting over a guarded account (never overspent, about 260 attempts refused by the guard per run, every accepted operation in the history exactly once, whole chain re-proved), stable over four consecutive runs.

## Consequences and limits
- Not measured: throughput and latency. Each call clones the in-memory state and reads new events back, the simple form; persistent data structures or an undo log are the optimisation, to be done under the same tests.
- Writer names must be unique among concurrent writers; nothing enforces it yet beyond documentation.
- The reference ledger is also the oracle: the claim "the same as the reference" is only as strong as the reference. The Lean executable specification and differential harness (arc42 ADR 067) would make that independent; not built.
- Balances are folded in memory per writer. A TigerBeetle or other engine adapter would be a derived, performance view validated against this fold; not built. No period close, multi-currency or accounts structure yet (the Period Controller is separate).
- No TLS, no signatures or anchored head (eng-0018 limits apply).
