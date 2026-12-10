# eng-0016: Maximo customisation and MAS-readiness inventory, and licence-usage evidence

- Status: accepted
- Date: 2026-11-23

## Context
Competitive research (arc42 Appendix O) found that the first thing every Maximo 7.6.x to MAS 9.1 migration needs is an inventory of customisations, and that IBM's own detector (2013) does not see user-interface or bean-class customisations while IBM sells a multi-week assessment for the rest. Separately, advisers describe the conversion of Maximo licences to MAS AppPoints as opaque and negotiated, so hard evidence of who actually uses the system has direct financial value to the buyer. Both questions can be answered from the same read-only database export the tool already accepts. Incumbents (SAP with Palantir, IBM) sell migration speed; neither offers a free, offline, evidence-bearing first look that works without handing data to a vendor.

## Decision
- Add `sov inventory <DIR> [--as-of DATE] [--max-rows N] [--json]`, built from two library modules in `sov-profiler`: `readiness` (customisation and MAS-readiness rules) and `usage` (login activity of enabled users).
- **Rules are data.** Each rule names its table and column, severity, whether detection is documented or heuristic, and why it matters. Correcting a table or column name after the first real export is a one-line change, and partners can later contribute rules (arc42 M7).
- **Absence is stated, never counted as zero.** A rule whose table or column is missing is listed as not assessable. Usage windows are marked *not conclusive* unless the login log reaches back that far, and a capped read (`--max-rows`) is reported. Default is no cap, because silently dropping login rows would corrupt the conclusions.
- **Determinism.** Usage is computed against an explicit reference date, never the clock, so the same export gives byte-identical output and the same digest.
- **Privacy.** Output holds identifiers of configuration objects (object, attribute and script names) and counts. It never contains script source, row contents or user identifiers.
- **Failed logins are not activity.** The distinct result values seen are printed so a reader can judge the classification.
- Every report states what it cannot see (Java source and class files, designer XML, reports, application-server files) and that table and column names are unverified against a real export.
- A synthetic generator (`synth::maximo_governance`) with counts fixed by construction provides ground truth for tests. It validates code paths only, not Maximo's real data.

## Consequences
We can put a useful, honest first look in a prospect's hands in minutes, and it gives the champion two things to act on: a migration scope and a licence argument. It has never run on a real Maximo export (arc42 RK37); the first real run decides which rule names survive. Class-prefix detection will over- or under-count in some estates and is labelled heuristic. Source-level analysis of Java and UI customisations needs file access and is not covered.
