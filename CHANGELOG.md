# Changelog

Format: [Keep a Changelog](https://keepachangelog.com). Nothing is released yet.

## 0.1.0 (evaluation checkpoint)

### Added
- `sov inventory`: customisation and MAS-readiness inventory (17 data-driven rules over a Maximo database export, with not-assessable reporting) and licence-usage evidence (enabled users active within 90, 180 and 365 days of an explicit reference date, with conclusiveness stated); `sov demo --export-inventory`; `sov-profiler::readiness`, `::usage` and `synth::maximo_governance`; ADR eng-0016.
- `sov-ledger-es` (foundation F2): the Ledger Port on the event store with conditional appends (`EventStore::append_at`, `StoreError::StaleHead`), writer identity, verified recovery, retry safety (`LedgerError::Unavailable`), deterministic fault-injection simulation and PostgreSQL concurrency tests; ADR eng-0020. Round 9 research in arc42 Appendix O; `docs/CHECKPOINTS.md`, `docs/HANDOFF.md`.
- `sov-eventstore` and `sov-eventstore-pg` (foundation F1): append-only, bitemporal, hash-chained event store with the PostgreSQL schema that enforces it, a conformance suite, tamper, concurrency, atomicity and `kill -9` crash tests (`scripts/pg-test.sh`), ADR eng-0018. First third-party dependency (the PostgreSQL driver) with `cargo deny` and `cargo audit` gates and a kernel-purity rule (`cargo xtask supply-chain`), `deny.toml`, ADR eng-0019.
- `sov-wasm` and `site/demo`: the inventory compiled to WebAssembly (about 185 KB) behind a single-file page with a no-network security policy; `scripts/build-demo.sh` with a byte-parity self-check; `sov_cli::inventory_from_files`; `Table::to_tsv`; ADR eng-0017.
- arc42 Appendix O additions: Oracle agentic apps and AI-native ERP challengers (G15, G16), positioning (U11), built-versus-left table (O.0b).
- arc42 Appendix O: founder decision D10 (complete production-grade replacement, ten-year horizon; Caribbean, Canada, United States), U11 corrected to sequence-by-dependency, gaps G17 to G19 (Caribbean statutory and residency facts, US and Canadian certification and FedRAMP 20x, missing foundations), U12 compliance as evidence, U13 residency cells, U14 foundations to lock before modules, ADRs 058 to 062.
- arc42 v1.0-rc1: Appendix O (Round 8 research, gap register, design upgrades, ADRs 048 to 057, revised moat ranking and wedge ladder).
- `sov` command-line tool (`profile`, `inventory`, `audit`, `demo`, `digest`), `sov-evidence` (SHA-256), `cargo xtask doctor|dist|sbom`, `scripts/bootstrap.sh`, release workflow (not yet exercised), status page, evaluation guide, security and privacy statement, investor brief, evaluation notice (draft), agents research note, ADRs eng-0013 to eng-0015.
- Toolchain pinned to Rust 1.99.1 (verified).

## Earlier work (same release)

### Added
- `sov-sync`: offline work-order replication core with exhaustive and simulated verification; TLA+ `SyncMerge`; mobile and connectivity research; ADRs eng-0011 and eng-0012.
- `sov-profiler::reconcile`, `::audit`, `::synth`; competitive landscape research note; ADR eng-0010.
- Cross-corpus evaluation (Chinook, Northwind, Sakila via `bench/sqlite`), opaque-name rewrite of `OFBiz` (`bench/ofbiz/obfuscate.py`), `cargo xtask bench-transfer`, and ADR eng-0009.
- `Weights::opaque`, `Weights::auto`, `name_informativeness`; features `child_unique` and `parent_density`.
- `docs/architecture/arc42-amendments.md`: ten evidence-backed changes to apply to the arc42.
- Workspace, pinned toolchain, strict lint policy and `cargo xtask` automation.
- `sov-sim`, `sov-period-controller` (Appendix M), `sov-ledger-port` (Appendix D).
- Exhaustive model checking of both against the recorded TLC state counts, seeded-defect mutation tests, seeded random walks.
- `sov-profiler`: Maximo `MAXRELATIONSHIP` where-clause parser (dictionary-first discovery).
- Statistical relationship discovery (`sov-profiler::discovery`, `eval`), an FK-stripping benchmark on Apache `OFBiz` with a CI quality gate (`cargo xtask bench-fk`), and `docs/research/fk-discovery.md`.
- ADR eng-0008 (inference method and evaluation protocol).
- ADRs eng-0005 (licence format), eng-0006 (pilot SKU and first source), eng-0007 (dictionary-first discovery).
- TLA+ and Lean artefacts under `formal/`, checked in CI.
