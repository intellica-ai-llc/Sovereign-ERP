# Handoff: read this first in a new chat

Written at checkpoint cp2 (2026-12-04) so a fresh conversation can continue without the old one.

## What this is
Sovereign ERP: a complete, production-grade replacement for Oracle-class ERP and IBM Maximo, for customers in the Caribbean, Canada and the United States, over a ten-year horizon (founder decision D10). No MVP, no single-slice scope. Verified, sovereign, offline-first. The design is `docs/architecture/arc42.md`; **Appendix O is normative** and holds the research rounds, gaps, ADRs 048 to 069, decisions and open questions. Honest status is `docs/STATUS.md`; claims are tracked in `docs/verification.md`; decisions in `docs/adr/`.

## How the founder wants to work (stated preferences)
- His memory is unreliable at the moment: check the current state first, recap in a few lines, then guide **one clear step at a time**.
- Do **fresh frontier academic research, then competitive research, every round**; fill gaps; improve the design; discuss findings. Research must produce **built and tested product improvements**, not documentation for its own sake.
- When a tool or sandbox seems to block something, find an engineering workaround.
- Deliver each round as a **checkpoint zip** (`Sovereign-ERP-cpN.zip`, cumulative) with instructions in this form (adjust names): unzip over the repo, remove the zip, install or deploy commands, `git add -A`, `git commit -m "Sovereign ERP cpN"`, `git push`.
- Be specific about what to demo and what is left to build.

## Where things stand (cp2)
Built and tested: Maximo inventory and licence-usage evidence (`sov inventory`) and a browser demo; the event store (foundation F1) on PostgreSQL with crash test; the event-sourced ledger (F2) with simulation and concurrency tests; supply-chain gates. Not built: everything above the ledger: service and API, authentication and authorisation (F4), schema registry and upcasting (ADR 060), erasure by crypto-shredding, the Lean executable ledger specification and differential harness, Evidence Pack signing and anchoring, sync core on mobile, all application modules. Never run on a real Maximo export.

## Suggested next steps (in order)
1. **cp3 round:** research again (academic then competitive), then build. Strong candidates: (a) the Lean executable specification of the Ledger Port with a differential harness against Rust (`lean --run`), the verification-guided-development method found in this round; (b) schema registry and upcasting (ADR 060) plus erasure by crypto-shredding (ADR 066); (c) the Authorisation Port with Cedar (ADR 068); (d) Evidence Pack signing and head anchoring (ADR 048, 049).
2. Obtain one real Maximo export (inventory tables listed in `docs/EVALUATION-GUIDE.md` section 4b): the largest unvalidated risk.
3. Counsel review of the evaluation notice before any public demo (ADR eng-0015).

## Commands
```
bash scripts/bootstrap.sh            # toolchain, cargo-deny, cargo-audit, TLC
cargo xtask ci                       # all gates (prints a NOTE when PostgreSQL tests are skipped)
bash scripts/pg-test.sh crash        # PostgreSQL tests and the kill -9 crash test (needs PostgreSQL 16+)
bash scripts/build-demo.sh           # browser demo to dist/demo/index.html
cargo xtask tlc                      # TLA+ model checks
```

## Rebuilding the build environment in a fresh Claude sandbox
The sandbox has no rustup, but conda-forge, crates.io and GitHub release assets are reachable.
```
curl -sL https://conda.anaconda.org/conda-forge/linux-64/micromamba-2.10.0-0.tar.bz2 | tar -xj -C mm
export MAMBA_ROOT_PREFIX=$PWD/mamba
mm/bin/micromamba create -y -n rs -c conda-forge rust=1.99.1 rust-std-wasm32-unknown-unknown=1.99.1 cargo-deny cargo-audit
mm/bin/micromamba create -y -n pg -c conda-forge postgresql=16      # PostgreSQL refuses to run as root; scripts/pg-test.sh uses user pguser
# Lean: https://github.com/leanprover/lean4/releases/download/v4.35.0/lean-4.35.0-linux.tar.zst (needs zstd)
# Browser tests: micromamba create -n br -c conda-forge firefox geckodriver selenium python=3.12
export PATH=$PWD/mamba/envs/rs/bin:$PATH
```
