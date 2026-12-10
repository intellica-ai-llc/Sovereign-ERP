//! Rendering of the Maximo inventory: customisation and MAS readiness, and licence-usage evidence
//! (ADR eng-0016). Text and JSON carry the same facts; the digest is of the text form.

use crate::report::{json_list, json_str};
use sov_profiler::readiness::{Inventory, Outcome, Severity};
use sov_profiler::usage::{Usage, UsageOutcome};
use std::fmt::Write as _;

/// Everything the renderer needs.
pub struct Inputs<'a> {
    /// Tables read.
    pub tables: usize,
    /// Rows read.
    pub rows: usize,
    /// Tables whose rows were capped by `--max-rows`.
    pub truncated: &'a [String],
    /// Readiness findings.
    pub inventory: &'a Inventory,
    /// Usage evidence, or `None` if no reference date was given.
    pub usage: Option<&'a UsageOutcome>,
}

/// What a database export cannot show, stated in every report.
const LIMITS: [&str; 4] = [
    "Only database-resident customisations are visible. Java source and class files, application-designer XML, BIRT reports and files on application servers are not in a database export; like IBM's own 2013 detector, this cannot see user-interface or bean-class customisations from the database alone.",
    "Class-name and substring detection is heuristic, and table and column names follow IBM's documented data dictionary but have not been checked against a real export. Treat counts as a starting inventory to confirm, not a final one.",
    "Counts describe the export supplied. They do not say whether a customisation is still used, correct or needed.",
    "Usage counts reflect the login log supplied; log retention, single sign-on and integrations that log in as service accounts all affect them. They are evidence for a licence conversation, not an entitlement calculation.",
];

const ORDER: [Severity; 3] = [Severity::High, Severity::Medium, Severity::Low];

fn sha256(text: &str) -> String {
    let mut h = sov_evidence::Sha256::new();
    h.update(text.as_bytes());
    h.finalize().to_string()
}

fn examples_line(examples: &[String], count: usize) -> String {
    let mut line = examples.join(", ");
    if count > examples.len() {
        let _ = write!(line, ", ... ({count} matching rows)");
    }
    line
}

fn body(i: &Inputs<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Sovereign ERP Maximo inventory: {}", crate::VERSION);
    let _ = writeln!(
        out,
        "Input: {} tables, {} rows (read-only database export)",
        i.tables, i.rows
    );
    let total = i.inventory.findings.len();
    let assessed = i.inventory.assessed();
    let _ = writeln!(
        out,
        "Checks: {total} evaluated; {assessed} assessed, {} not assessable on this export.",
        total - assessed
    );
    if !i.truncated.is_empty() {
        let _ = writeln!(
            out,
            "WARNING: rows were capped by --max-rows in: {}. Counts for these tables are incomplete.",
            i.truncated.join(", ")
        );
    }

    let _ = writeln!(
        out,
        "\nCUSTOMISATION AND MAS READINESS (identifiers only; no row contents or script source)"
    );
    for severity in ORDER {
        let mut section = String::new();
        for f in i
            .inventory
            .findings
            .iter()
            .filter(|f| f.rule.severity == severity)
        {
            let Outcome::Found { count, examples } = &f.outcome else {
                continue;
            };
            if *count == 0 {
                let _ = writeln!(section, "  {}: none found ({})", f.rule.id, f.rule.title);
                continue;
            }
            let _ = writeln!(
                section,
                "  {}: {}: {count} [{}]",
                f.rule.id,
                f.rule.title,
                f.rule.basis.label()
            );
            let _ = writeln!(section, "      why: {}", f.rule.why);
            let _ = writeln!(section, "      e.g.: {}", examples_line(examples, *count));
        }
        if !section.is_empty() {
            let _ = writeln!(out, "{}\n{section}", severity.label());
        }
    }

    let counts: Vec<String> = i
        .inventory
        .findings
        .iter()
        .filter(|f| f.rule.severity == Severity::Info)
        .filter_map(|f| match &f.outcome {
            Outcome::Found { count, .. } => Some(format!("  {}: {count}", f.rule.title)),
            Outcome::NotAssessable(_) => None,
        })
        .collect();
    if !counts.is_empty() {
        let _ = writeln!(out, "INVENTORY\n{}\n", counts.join("\n"));
    }

    let missing: Vec<String> = i
        .inventory
        .findings
        .iter()
        .filter_map(|f| match &f.outcome {
            Outcome::NotAssessable(why) => Some(format!("  {}: {why}", f.rule.id)),
            Outcome::Found { .. } => None,
        })
        .collect();
    if !missing.is_empty() {
        let _ = writeln!(
            out,
            "NOT ASSESSED (nothing can be concluded about these)\n{}\n",
            missing.join("\n")
        );
    }

    usage_text(&mut out, i.usage);

    let _ = writeln!(out, "WHAT THIS REPORT CANNOT SEE");
    for l in LIMITS {
        let _ = writeln!(out, "  - {l}");
    }
    out
}

fn usage_text(out: &mut String, usage: Option<&UsageOutcome>) {
    match usage {
        None => {
            let _ = writeln!(
                out,
                "LICENCE USAGE EVIDENCE: not run. Give --as-of YYYY-MM-DD to evaluate login activity; the date is explicit so the report is reproducible.\n"
            );
        }
        Some(UsageOutcome::NotAssessable(why)) => {
            let _ = writeln!(out, "LICENCE USAGE EVIDENCE: not assessed ({why}).\n");
        }
        Some(UsageOutcome::Assessed(u)) => {
            let _ = write!(out, "{}", usage_block(u));
        }
    }
}

fn usage_block(u: &Usage) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "LICENCE USAGE EVIDENCE (as of {}; counts only, no user identifiers)",
        u.as_of.iso()
    );
    let enabled_note = if u.status_known {
        ""
    } else {
        " (no STATUS column: every user counted as enabled)"
    };
    let _ = writeln!(
        out,
        "  Users in MAXUSER: {}; enabled: {}{enabled_note}",
        u.users, u.enabled
    );
    match u.coverage {
        Some((first, last)) => {
            let _ = writeln!(
                out,
                "  Login log: {} rows, dated {} to {} ({} after the reference date ignored, {} with unreadable dates)",
                u.log_rows,
                first.iso(),
                last.iso(),
                u.after_as_of,
                u.unparsed_dates
            );
        }
        None => {
            let _ = writeln!(
                out,
                "  Login log: {} rows, none with a readable date on or before the reference date",
                u.log_rows
            );
        }
    }
    let results: Vec<String> = u
        .results
        .iter()
        .map(|(r, n)| format!("{} {n}", if r.is_empty() { "(blank)" } else { r }))
        .collect();
    let _ = writeln!(
        out,
        "  Result values seen: {} (failed attempts, {}, are not activity)",
        results.join(", "),
        u.failed_rows
    );
    for w in &u.windows {
        let without = u.enabled - w.active.min(u.enabled);
        let _ = writeln!(
            out,
            "  Enabled users with activity in the last {} days: {} of {}; without: {}{}",
            w.days,
            w.active,
            u.enabled,
            without,
            if w.conclusive {
                String::new()
            } else {
                match u.coverage {
                    Some((first, _)) => format!(
                        " (NOT CONCLUSIVE: the log starts {}, so this is a lower bound on activity)",
                        first.iso()
                    ),
                    None => " (NOT CONCLUSIVE: no readable log dates)".to_owned(),
                }
            }
        );
    }
    let _ = writeln!(
        out,
        "  Enabled users never seen in the log: {}",
        u.never_seen
    );
    let _ = writeln!(
        out,
        "  Users in the log but not in MAXUSER: {}\n",
        u.unknown_users
    );
    out
}

/// Text report with its digest line.
#[must_use]
pub fn render_text(i: &Inputs<'_>) -> String {
    let mut out = body(i);
    let digest = sha256(&out);
    let _ = writeln!(out, "\nReport digest (SHA-256 of the text above): {digest}");
    out
}

fn usage_json(usage: Option<&UsageOutcome>) -> String {
    match usage {
        None => "{\"status\":\"not_run\"}".to_owned(),
        Some(UsageOutcome::NotAssessable(why)) => {
            format!(
                "{{\"status\":\"not_assessable\",\"reason\":{}}}",
                json_str(why)
            )
        }
        Some(UsageOutcome::Assessed(u)) => {
            let windows: Vec<String> = u
                .windows
                .iter()
                .map(|w| {
                    format!(
                        "{{\"days\":{},\"active\":{},\"conclusive\":{}}}",
                        w.days, w.active, w.conclusive
                    )
                })
                .collect();
            let results: Vec<String> = u
                .results
                .iter()
                .map(|(r, n)| format!("{{\"result\":{},\"rows\":{n}}}", json_str(r)))
                .collect();
            let (first, last) = u
                .coverage
                .map_or((String::new(), String::new()), |(a, b)| (a.iso(), b.iso()));
            format!(
                "{{\"status\":\"assessed\",\"as_of\":{},\"users\":{},\"enabled\":{},\"status_known\":{},\"log_rows\":{},\"first\":{},\"last\":{},\"unparsed_dates\":{},\"after_as_of\":{},\"failed_rows\":{},\"unknown_users\":{},\"never_seen\":{},\"results\":[{}],\"windows\":[{}]}}",
                json_str(&u.as_of.iso()),
                u.users,
                u.enabled,
                u.status_known,
                u.log_rows,
                json_str(&first),
                json_str(&last),
                u.unparsed_dates,
                u.after_as_of,
                u.failed_rows,
                u.unknown_users,
                u.never_seen,
                results.join(","),
                windows.join(",")
            )
        }
    }
}

/// JSON report: the same facts; the digest is of the text form.
#[must_use]
pub fn render_json(i: &Inputs<'_>) -> String {
    let digest = sha256(&body(i));
    let findings: Vec<String> = i
        .inventory
        .findings
        .iter()
        .map(|f| {
            let head = format!(
                "\"id\":{},\"title\":{},\"severity\":{},\"basis\":{},\"why\":{}",
                json_str(f.rule.id),
                json_str(f.rule.title),
                json_str(f.rule.severity.label()),
                json_str(f.rule.basis.label()),
                json_str(f.rule.why)
            );
            match &f.outcome {
                Outcome::Found { count, examples } => {
                    format!(
                        "{{{head},\"count\":{count},\"examples\":{}}}",
                        json_list(examples)
                    )
                }
                Outcome::NotAssessable(why) => {
                    format!("{{{head},\"not_assessable\":{}}}", json_str(why))
                }
            }
        })
        .collect();
    let limits: Vec<String> = LIMITS.iter().map(|s| (*s).to_owned()).collect();
    format!(
        "{{\"tool\":{},\"tables\":{},\"rows\":{},\"truncated\":{},\"findings\":[{}],\"usage\":{},\"cannot_see\":{},\"digest\":{}}}\n",
        json_str(crate::VERSION),
        i.tables,
        i.rows,
        json_list(i.truncated),
        findings.join(","),
        usage_json(i.usage),
        json_list(&limits),
        json_str(&digest)
    )
}
