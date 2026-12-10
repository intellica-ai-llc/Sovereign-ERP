# Status: what is built, what is verified, what is not

Version 0.1.0, pre-production evaluation build. This page is the single honest statement of maturity. If another document sounds more confident, this one wins.

**Legend.** *Model-checked*: a formal model plus exhaustive or bounded checking. *Tested*: automated tests, no formal model. *Measured*: scored against ground truth. *Designed*: written down, no code. *Not built*: neither.

| Component | State | Evidence and limits |
|---|---|---|
| `sov` tool: `profile`, `inventory`, `audit`, `demo`, `digest` | Tested | 13 integration tests; deterministic output; never modifies input. Reads tab-separated exports from disk; everything in memory; default cap 200,000 rows per table. **Never run on a real Maximo export.** |
| Maximo customisation and MAS-readiness inventory; licence-usage evidence (`sov inventory`) | Tested on synthetic data only | Ground-truth tests on a generated governance export (counts fixed by construction), absence-is-not-zero and conclusiveness rules tested, determinism and input-unchanged tests. **Table and column names follow IBM's documented dictionary and are unverified against a real export; class-prefix and substring detection is heuristic; Java source and UI customisations are not visible from a database export** (ADR eng-0016) |
| Browser demo of the inventory (`sov-wasm`, `site/demo`) | Tested in one browser | Same code as the command line, byte-identical output checked in the build; headless Firefox run of sample, file picker and network-block proof. **Not tested on Chrome, Safari or phones; large-file speed unmeasured; not yet public (eng-0015, counsel)** |
| Relationship inference | Measured | OFBiz held-out F1 0.84; four-database leave-one-out mean 0.86 (0.77 to 0.98); opaque names about 0.70. Small corpora; one ERP |
| Maximo dictionary parser | Tested | Generated and adversarial tests; only documented clause forms. **No real dictionary has been seen** |
| Reconciler (direction, cardinality, orphans) | Tested | Synthetic Maximo-shaped database, 4 seeds. Inference misses role-named references and links into tiny tables |
| Balance audit | Tested | Exact fixed-point; synthetic data |
| Period Controller, Ledger Port | Model-checked | TLC counts match recorded runs; Lean proofs compile; small bounds; in-memory reference only |
| Offline sync core (`sov-sync`) | Model-checked | Lattice laws on every reachable state; TLA+ model; simulation. **Never run on a phone**; whole-document exchange; one aggregate |
| SHA-256 (`sov-evidence`) | Tested | FIPS vectors, million-`a`, Python `hashlib` vectors at every block boundary, every streaming split. Not constant-time; for public data only |
| Release packaging (`cargo xtask dist`) | Tested | Reproducible tarball, SHA-256 checksums, SBOM, smoke test of the packaged binary |
| Signing and build provenance (release workflow) | Designed | Written, **not yet run** (needs a GitHub tag on a private fork) |
| Live database connectors (Db2, Oracle, SQL Server) | Not built | Pilot input is exported files |
| Event store (`sov-eventstore`, `sov-eventstore-pg`, arc42 foundation F1) | Tested on PostgreSQL 16.16 | Hash-chained, append-only, bitemporal; the database enforces it; conformance suite on memory and PostgreSQL; tamper, concurrency, atomicity and `kill -9` crash tests (`scripts/pg-test.sh crash`). **Not measured: throughput, scale, power-loss survival; no TLS; no signatures or external head anchoring; no schema registry** (ADR eng-0018, eng-0019) |
| Event-sourced ledger (`sov-ledger-es`, arc42 foundation F2) | Tested in simulation and on PostgreSQL 16.16 | Ledger Port suite; 24-seed deterministic simulation against the reference ledger with a failing store (220 failures before write, 169 lost acknowledgements) and 331 restarts; two-writer and three-writer tests; tampered and forged histories refused at open; 8 real concurrent connections never overspend a guarded account. **Not measured: throughput; writer names must be unique; no period close, multi-currency or engine adapter; the reference ledger is its own oracle until the Lean executable specification exists** (ADR eng-0020) |
| Supply-chain gates (`cargo xtask supply-chain`) | Passing | Kernel purity, `cargo deny`, `cargo audit` over 94 crates; first third-party dependency is the PostgreSQL driver, outside the trusted base (eng-0019) |
| Service and API, web or mobile UI | Not built | Mobile delivery proposed in eng-0012; WebAssembly built only for the inventory demo (above), not for the sync core |
| Licence verification, signed evidence reports | Not built | Designed in eng-0005 and `competitive-landscape.md`; needs an audited crypto dependency |
| Agent (LLM) gateway: capabilities, taint tracking, approval, audit | Not built | Research and design in `docs/research/agents-and-erp.md` |
| Authentication, roles, multi-tenancy, observability | Not built | |

## Do not use this build for

Production decisions or data; regulated or personal data without your own review; as a security boundary; or as proof that a migration was correct. It is an evaluation instrument whose output you should check against your own knowledge of the system.

## What moves it to a pilot release

See [`roadmap/pilot-readiness.md`](roadmap/pilot-readiness.md): a real Maximo schema through the tool (the largest unknown), a signed release, licence verification, a security review, and a pilot agreement reviewed by counsel.
