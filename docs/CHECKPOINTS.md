# Checkpoints

A checkpoint is a cumulative, verified snapshot of the whole repository. Each is delivered as one zip that contains everything before it, so only the latest is ever uploaded. Commit message: `Sovereign ERP cpN`.

| Checkpoint | Date | What it adds | Verified by |
|---|---|---|---|
| cp1 | 2026-11-29 | Maximo inventory and licence-usage evidence (`sov inventory`); browser demo (`sov-wasm`, `site/demo`); append-only, bitemporal, hash-chained event store on PostgreSQL (`sov-eventstore`, `sov-eventstore-pg`) with crash test; first third-party dependency with `cargo deny`, `cargo audit` and kernel-purity gates; arc42 v1.0-rc1 (Appendix O: gaps, competitive map, decisions D10, ADRs 048 to 064) | `cargo xtask ci` green (146 tests, supply chain), `scripts/pg-test.sh crash` from a fresh extraction |
| cp2 | 2026-12-04 | Event-sourced ledger (`sov-ledger-es`, foundation F2) with conditional appends (`EventStore::append_at`), verified recovery, retry safety, deterministic fault-injection simulation and PostgreSQL stress test; round 9 research (ledger verification, event schema evolution and privacy, local-first sync, authorisation, competitors) recorded in arc42 Appendix O; handoff note | `cargo xtask ci` green (158 tests), `scripts/pg-test.sh crash` (12 PostgreSQL tests), simulation numbers in ADR eng-0020 |

Upload instructions for each checkpoint are in the message that delivered it; the standard form is in `docs/HANDOFF.md`.
