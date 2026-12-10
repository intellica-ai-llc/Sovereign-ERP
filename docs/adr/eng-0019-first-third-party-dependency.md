# eng-0019: The first third-party dependency, and the supply-chain gates that come with it

- Status: accepted
- Date: 2026-11-28

## Context
eng-0003 keeps the verified kernel free of third-party code and says that when the first dependency arrives, `cargo deny` and `cargo audit` become CI gates in the same change. The PostgreSQL event store (eng-0018) needs a database driver.

## Decision
- Add **`postgres` 0.19** (synchronous client, TLS off for now) to **one crate only, `sov-eventstore-pg`**. About 65 third-party crates come with it (async plumbing, and RustCrypto for password authentication).
- **The driver is outside the trusted base.** Everything it returns is re-checked by the dependency-free chain verifier, and the database enforces the rules itself, so a faulty or malicious driver can fail a request but cannot silently corrupt or hide history.
- **Gates.** `cargo xtask supply-chain` (run by `cargo xtask ci`): (1) *kernel purity*: every crate except those on an explicit allow-list (`THIRD_PARTY_ALLOWED`, currently only `sov-eventstore-pg`) must depend only on workspace crates, checked on the real dependency graph; (2) `cargo deny` with `deny.toml`: advisories (yanked and vulnerable crates fail), a licence allow-list (MIT, Apache-2.0 with and without the LLVM exception, Unicode-3.0, Zlib), no wildcard requirements, crates.io only, no git sources; (3) `cargo audit --deny warnings`. A missing tool is an error with the install command, not a skipped gate; `scripts/bootstrap.sh` installs both.
- Adding to the allow-list, a licence or a source needs a new ADR.

## Alternatives considered
Writing the PostgreSQL wire protocol ourselves (rejected: security-critical code with no benefit); an async driver (`tokio-postgres`, `sqlx`: larger trees for no current need); shelling out to `psql` (not production-grade); an embedded database (rejected by arc42 ADR 003).

## Consequences
The gate has already earned its place: between checkpoints cp1 and cp2 two upstream crates in the driver's tree (`sha2` 0.11.2 and `pin-project-lite` 0.2.18) were yanked and `cargo audit --deny warnings` refused to pass until the lockfile moved to 0.11.3 and 0.2.19 (2026-12-04). Gate results age: a green run today does not promise a green run next week.

All gates pass today: advisories, bans, licences and sources are clean, and `cargo audit` scanned 94 crates against 1,571 advisories with no findings (2026-11-28). The SBOM now lists third-party components. Still open: the TLS stack (a second dependency decision), routine dependency updates (a process, not yet written), and the advisory database is fetched from GitHub at check time, so the gate needs network access.
