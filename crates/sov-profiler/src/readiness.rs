//! Customisation and Maximo Application Suite (MAS) readiness inventory (ADR eng-0016).
//!
//! Answers, from a read-only export of a Maximo database, the questions every 7.6.x to MAS 9.1
//! migration starts with: which Java customisations exist, which fields use search types MAS does not
//! support, which automation scripts need retesting for Java 17, and which interfaces use older
//! protocols. IBM's own customisation detector (2013) does not see user-interface or bean-class
//! customisations, and IBM sells a multi-week assessment for this; a deterministic, offline,
//! evidence-bearing version is the point of this module.
//!
//! **Rules are data.** Each [`Rule`] names the table and column it reads, what it concludes, how
//! severe it is, and why (with the kind of source behind it). A rule whose table or column is absent
//! from the export is reported as *not assessable*, never as zero: absence of evidence is stated, not
//! hidden. Table and column names come from IBM's documented data dictionary and have **not** been
//! verified against a real export (arc42 RK37); correcting a name is a one-line data change.
//!
//! Output carries identifiers (object, attribute and script names) so a reader can act on it, and
//! never row contents, script source or user data.

use crate::table::{Column, Table};

/// Class-name prefixes treated as IBM-supplied. Anything else in a class column is counted as a
/// customisation. This is a heuristic: a customer package that happens to start with one of these is
/// missed, and an IBM add-on outside them is over-counted.
pub const BASE_CLASS_PREFIXES: [&str; 2] = ["psdi.", "com.ibm."];

/// Example names kept per finding.
const MAX_EXAMPLES: usize = 8;

/// How much a finding matters for a MAS migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Inventory only; no action implied.
    Info,
    /// Retest or review.
    Low,
    /// Likely rework.
    Medium,
    /// Known to need rework before cutover.
    High,
}

impl Severity {
    /// Upper-case label used in reports.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
        }
    }
}

/// How firmly the rule's detection rests on a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The condition is stated in IBM documentation or published migration guidance, and detection is
    /// an exact match.
    Documented,
    /// The impact is documented but our detection is approximate (naming conventions, substrings).
    Heuristic,
}

impl Basis {
    /// Lower-case label used in reports.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Documented => "documented",
            Self::Heuristic => "heuristic",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Check {
    /// Rows whose class column is non-empty and outside [`BASE_CLASS_PREFIXES`], optionally only where
    /// another column equals a value.
    CustomClass {
        table: &'static str,
        class_col: &'static str,
        only: Option<(&'static str, &'static str)>,
        labels: &'static [&'static str],
    },
    /// Rows whose column equals one of the values, ignoring case.
    ValueIn {
        table: &'static str,
        column: &'static str,
        values: &'static [&'static str],
        labels: &'static [&'static str],
    },
    /// Rows whose column contains one of the needles.
    Contains {
        table: &'static str,
        column: &'static str,
        needles: &'static [&'static str],
        ignore_case: bool,
        labels: &'static [&'static str],
    },
    /// Number of rows in the table.
    Count { table: &'static str },
}

/// One inventory rule: what to look for and why it matters.
#[derive(Clone, Copy, Debug)]
pub struct Rule {
    /// Stable identifier, safe to quote in a report or a ticket.
    pub id: &'static str,
    /// What was counted, as a noun phrase.
    pub title: &'static str,
    /// Importance for a MAS migration.
    pub severity: Severity,
    /// How firm the detection is.
    pub basis: Basis,
    /// The reason it matters and the kind of source behind it.
    pub why: &'static str,
    check: Check,
}

const OBJ: &[&str] = &["OBJECTNAME"];
const OBJ_ATTR: &[&str] = &["OBJECTNAME", "ATTRIBUTENAME"];

/// Every rule, in report order. Table and column names follow IBM's documented data dictionary.
pub static RULES: &[Rule] = &[
    Rule {
        id: "CUST-OBJECT-CLASS",
        title: "Business objects with a non-IBM Java class",
        severity: Severity::High,
        basis: Basis::Heuristic,
        why: "MAS 9.1 runs on Java 17; migration guidance says to inventory Java customisations by type and recompile them, and to watch for module-isolation surprises",
        check: Check::CustomClass { table: "MAXOBJECT", class_col: "CLASSNAME", only: None, labels: OBJ },
    },
    Rule {
        id: "CUST-FIELD-CLASS",
        title: "Fields with a non-IBM Java field class",
        severity: Severity::High,
        basis: Basis::Heuristic,
        why: "Field classes are Java customisations that must be recompiled and retested for Java 17",
        check: Check::CustomClass { table: "MAXATTRIBUTE", class_col: "CLASSNAME", only: None, labels: OBJ_ATTR },
    },
    Rule {
        id: "CUST-ACTION-CLASS",
        title: "Custom-class actions with a non-IBM Java class",
        severity: Severity::High,
        basis: Basis::Heuristic,
        why: "Actions that call a custom Java class are Java customisations; migration guidance lists them with escalations and workflows",
        check: Check::CustomClass { table: "ACTION", class_col: "VALUE", only: Some(("TYPE", "CUSTOM")), labels: &["ACTION"] },
    },
    Rule {
        id: "TEXT-SEARCH",
        title: "Fields using the TEXT search type",
        severity: Severity::High,
        basis: Basis::Documented,
        why: "IBM migration guidance for MAS SaaS states that TEXT search is not supported and fields must move to WILDCARD, EXACT or NONE",
        check: Check::ValueIn { table: "MAXATTRIBUTE", column: "SEARCHTYPE", values: &["TEXT"], labels: OBJ_ATTR },
    },
    Rule {
        id: "SCRIPT-JDK-INTERNALS",
        title: "Automation scripts referencing JDK-internal packages",
        severity: Severity::Medium,
        basis: Basis::Heuristic,
        why: "Java 17 strongly encapsulates JDK internals (JEP 403); code using sun.* or internal XML packages can fail at run time",
        check: Check::Contains { table: "AUTOSCRIPT", column: "SOURCE", needles: &["sun.misc", "sun.reflect", "sun.security", "sun.nio", "com.sun.org.apache"], ignore_case: false, labels: &["AUTOSCRIPT"] },
    },
    Rule {
        id: "SCRIPT-RHINO-IMPORTS",
        title: "Automation scripts using Rhino-style imports",
        severity: Severity::Medium,
        basis: Basis::Heuristic,
        why: "IBM documents that scripts written for the older Rhino engine may not behave the same on Nashorn; importPackage and importClass depend on a compatibility layer",
        check: Check::Contains { table: "AUTOSCRIPT", column: "SOURCE", needles: &["importPackage(", "importClass(", "mozilla_compat"], ignore_case: false, labels: &["AUTOSCRIPT"] },
    },
    Rule {
        id: "SCRIPT-JAVASCRIPT",
        title: "JavaScript automation scripts",
        severity: Severity::Medium,
        basis: Basis::Heuristic,
        why: "IBM lists automation scripts among the components to test when moving from Java 8 to Java 17; community reports disagree on the exact JavaScript engine in MAS 9.1, so retest rather than assume",
        check: Check::ValueIn { table: "AUTOSCRIPT", column: "SCRIPTLANGUAGE", values: &["js", "javascript", "nashorn"], labels: &["AUTOSCRIPT"] },
    },
    Rule {
        id: "SCRIPT-JYTHON",
        title: "Jython automation scripts",
        severity: Severity::Low,
        basis: Basis::Heuristic,
        why: "IBM documents Jython 2.7.2 as a supported engine; retest after the Java 17 move",
        check: Check::ValueIn { table: "AUTOSCRIPT", column: "SCRIPTLANGUAGE", values: &["python", "jython"], labels: &["AUTOSCRIPT"] },
    },
    Rule {
        id: "IFACE-JMS-SOAP",
        title: "Endpoints using JMS or SOAP handlers",
        severity: Severity::Medium,
        basis: Basis::Heuristic,
        why: "Published migration guidance advises planning a move from JMS and SOAP interfaces to Kafka events and REST, and from maxauth tokens to API keys or OAuth; verify against IBM documentation for the target release",
        check: Check::Contains { table: "MAXENDPOINT", column: "HANDLERNAME", needles: &["jms", "soap", "webservice"], ignore_case: true, labels: &["ENDPOINTNAME"] },
    },
    Rule { id: "COUNT-SCRIPTS", title: "Automation scripts", severity: Severity::Info, basis: Basis::Documented, why: "Migration guidance: extract every automation script with its launch points", check: Check::Count { table: "AUTOSCRIPT" } },
    Rule { id: "COUNT-LAUNCHPOINTS", title: "Script launch points", severity: Severity::Info, basis: Basis::Documented, why: "Launch points define when each script runs", check: Check::Count { table: "SCRIPTLAUNCHPOINT" } },
    Rule { id: "COUNT-ACTIONS", title: "Actions", severity: Severity::Info, basis: Basis::Documented, why: "Actions are customisation points listed in migration guidance", check: Check::Count { table: "ACTION" } },
    Rule { id: "COUNT-ESCALATIONS", title: "Escalations", severity: Severity::Info, basis: Basis::Documented, why: "Escalations are customisation points listed in migration guidance", check: Check::Count { table: "ESCALATION" } },
    Rule { id: "COUNT-WORKFLOWS", title: "Workflow processes", severity: Severity::Info, basis: Basis::Documented, why: "Workflows are customisation points listed in migration guidance", check: Check::Count { table: "WFPROCESS" } },
    Rule { id: "COUNT-IFACES-IN", title: "Inbound interfaces", severity: Severity::Info, basis: Basis::Documented, why: "Integrations must be documented with protocol and endpoint", check: Check::Count { table: "MAXIFACEIN" } },
    Rule { id: "COUNT-IFACES-OUT", title: "Outbound interfaces", severity: Severity::Info, basis: Basis::Documented, why: "Integrations must be documented with protocol and endpoint", check: Check::Count { table: "MAXIFACEOUT" } },
    Rule { id: "COUNT-ENDPOINTS", title: "Integration endpoints", severity: Severity::Info, basis: Basis::Documented, why: "Integrations must be documented with protocol and endpoint", check: Check::Count { table: "MAXENDPOINT" } },
];

/// What a rule found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The rule could be evaluated.
    Found {
        /// Matching rows (not de-duplicated).
        count: usize,
        /// Up to eight distinct names, sorted, so a reader can start work.
        examples: Vec<String>,
    },
    /// The export lacks a table or column the rule needs; nothing can be concluded.
    NotAssessable(String),
}

/// A rule and what it found on this export.
#[derive(Clone, Debug)]
pub struct Finding {
    /// The rule.
    pub rule: &'static Rule,
    /// The result.
    pub outcome: Outcome,
}

/// The result of running every rule.
#[derive(Clone, Debug)]
pub struct Inventory {
    /// One finding per rule, in rule order.
    pub findings: Vec<Finding>,
}

impl Inventory {
    /// Findings that could be evaluated.
    #[must_use]
    pub fn assessed(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| matches!(f.outcome, Outcome::Found { .. }))
            .count()
    }
}

fn table<'a>(tables: &'a [Table], name: &str) -> Option<&'a Table> {
    tables.iter().find(|t| t.name.eq_ignore_ascii_case(name))
}

fn column<'a>(t: &'a Table, name: &str) -> Option<&'a Column> {
    t.columns.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

fn cell(c: &Column, row: usize) -> &str {
    c.values
        .get(row)
        .and_then(|v| v.as_deref())
        .map_or("", str::trim)
}

fn locate<'a>(tables: &'a [Table], name: &str, needed: &[&str]) -> Result<&'a Table, String> {
    let t = table(tables, name).ok_or_else(|| format!("table {name} is not in the export"))?;
    for c in needed {
        if column(t, c).is_none() {
            return Err(format!("column {c} is not in table {name}"));
        }
    }
    Ok(t)
}

fn label(t: &Table, labels: &[&str], row: usize) -> String {
    let parts: Vec<&str> = labels
        .iter()
        .filter_map(|l| column(t, l))
        .map(|c| cell(c, row))
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        format!("row {}", row + 1)
    } else {
        parts.join(".")
    }
}

fn collect(t: &Table, labels: &[&str], mut hit: impl FnMut(usize) -> bool) -> Outcome {
    let mut names: Vec<String> = (0..t.row_count())
        .filter(|&i| hit(i))
        .map(|i| label(t, labels, i))
        .collect();
    let count = names.len();
    names.sort();
    names.dedup();
    names.truncate(MAX_EXAMPLES);
    Outcome::Found {
        count,
        examples: names,
    }
}

/// Whether a class name is non-empty and outside the IBM-supplied prefixes.
#[must_use]
pub fn is_custom_class(class: &str) -> bool {
    let c = class.trim();
    !c.is_empty()
        && !BASE_CLASS_PREFIXES
            .iter()
            .any(|p| c.len() >= p.len() && c[..p.len()].eq_ignore_ascii_case(p))
}

fn evaluate(check: &Check, tables: &[Table]) -> Outcome {
    let result = match *check {
        Check::Count { table: name } => locate(tables, name, &[]).map(|t| Outcome::Found {
            count: t.row_count(),
            examples: Vec::new(),
        }),
        Check::CustomClass {
            table: name,
            class_col,
            only,
            labels,
        } => {
            let mut needed = vec![class_col];
            needed.extend(only.map(|(c, _)| c));
            locate(tables, name, &needed).map(|t| {
                let classes = column(t, class_col);
                let gate = only.and_then(|(c, v)| column(t, c).map(|col| (col, v)));
                collect(t, labels, |i| {
                    let in_scope = gate.is_none_or(|(col, v)| cell(col, i).eq_ignore_ascii_case(v));
                    in_scope && classes.is_some_and(|c| is_custom_class(cell(c, i)))
                })
            })
        }
        Check::ValueIn {
            table: name,
            column: col,
            values,
            labels,
        } => locate(tables, name, &[col]).map(|t| {
            let c = column(t, col);
            collect(t, labels, |i| {
                c.is_some_and(|c| values.iter().any(|v| cell(c, i).eq_ignore_ascii_case(v)))
            })
        }),
        Check::Contains {
            table: name,
            column: col,
            needles,
            ignore_case,
            labels,
        } => locate(tables, name, &[col]).map(|t| {
            let c = column(t, col);
            collect(t, labels, |i| {
                c.is_some_and(|c| {
                    let text = cell(c, i);
                    if ignore_case {
                        let lower = text.to_ascii_lowercase();
                        needles
                            .iter()
                            .any(|n| lower.contains(&n.to_ascii_lowercase()))
                    } else {
                        needles.iter().any(|n| text.contains(n))
                    }
                })
            })
        }),
    };
    result.unwrap_or_else(Outcome::NotAssessable)
}

/// Runs every rule against the tables of an export.
#[must_use]
pub fn assess(tables: &[Table]) -> Inventory {
    Inventory {
        findings: RULES
            .iter()
            .map(|rule| Finding {
                rule,
                outcome: evaluate(&rule.check, tables),
            })
            .collect(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::{assess, is_custom_class, Inventory, Outcome};
    use crate::table::Table;

    fn t(name: &str, cols: &[&str], rows: &[&[&str]]) -> Table {
        let mut text = cols.join("\t");
        text.push('\n');
        for r in rows {
            text.push_str(&r.join("\t"));
            text.push('\n');
        }
        Table::from_tsv(name, &text).unwrap()
    }

    fn found(inv: &Inventory, id: &str) -> (usize, Vec<String>) {
        let f = inv.findings.iter().find(|f| f.rule.id == id).unwrap();
        match &f.outcome {
            Outcome::Found { count, examples } => (*count, examples.clone()),
            Outcome::NotAssessable(why) => panic!("{id} not assessable: {why}"),
        }
    }

    #[test]
    fn classes_are_custom_unless_ibm_prefixed() {
        assert!(!is_custom_class(""));
        assert!(!is_custom_class("  "));
        assert!(!is_custom_class("psdi.app.asset.FldAssetNum"));
        assert!(!is_custom_class("PSDI.app.asset.X"));
        assert!(!is_custom_class("com.ibm.tivoli.maximo.Foo"));
        assert!(is_custom_class("com.acme.maximo.FldCustom"));
        assert!(is_custom_class("psd.app.Lookalike"));
        assert!(is_custom_class("a"));
    }

    #[test]
    fn custom_classes_are_counted_with_names_and_missing_columns_are_stated() {
        let tables = [
            t(
                "MAXOBJECT",
                &["OBJECTNAME", "CLASSNAME"],
                &[
                    &["WORKORDER", "psdi.app.workorder.WOSet"],
                    &["ASSET", "com.acme.AssetSet"],
                    &["LOCATIONS", "\\N"],
                    &["PO", "com.acme.POSet"],
                ],
            ),
            t(
                "ACTION",
                &["ACTION", "TYPE", "VALUE"],
                &[
                    &["A1", "CUSTOM", "com.acme.Act"],
                    &["A2", "APPACTION", "com.acme.NotCustomType"],
                    &["A3", "CUSTOM", "psdi.action.Base"],
                ],
            ),
        ];
        let inv = assess(&tables);
        assert_eq!(
            found(&inv, "CUST-OBJECT-CLASS"),
            (2, vec!["ASSET".to_owned(), "PO".to_owned()])
        );
        assert_eq!(found(&inv, "CUST-ACTION-CLASS"), (1, vec!["A1".to_owned()]));
        let field = inv
            .findings
            .iter()
            .find(|f| f.rule.id == "CUST-FIELD-CLASS")
            .unwrap();
        assert_eq!(
            field.outcome,
            Outcome::NotAssessable("table MAXATTRIBUTE is not in the export".to_owned())
        );
        let bad = assess(&[t("MAXATTRIBUTE", &["OBJECTNAME"], &[&["X"]])]);
        let f = bad
            .findings
            .iter()
            .find(|f| f.rule.id == "TEXT-SEARCH")
            .unwrap();
        assert_eq!(
            f.outcome,
            Outcome::NotAssessable("column SEARCHTYPE is not in table MAXATTRIBUTE".to_owned())
        );
    }

    #[test]
    fn text_search_and_script_rules() {
        let tables = [
            t(
                "MAXATTRIBUTE",
                &["OBJECTNAME", "ATTRIBUTENAME", "SEARCHTYPE", "CLASSNAME"],
                &[
                    &["ASSET", "DESCRIPTION", "text", "\\N"],
                    &["WORKORDER", "DESCRIPTION", "WILDCARD", "\\N"],
                    &["ASSET", "SERIALNUM", "TEXT", "com.acme.F"],
                ],
            ),
            t(
                "AUTOSCRIPT",
                &["AUTOSCRIPT", "SCRIPTLANGUAGE", "SOURCE"],
                &[
                    &["S1", "js", "importPackage(Packages.psdi.mbo);"],
                    &["S2", "jython", "from sun.misc import BASE64Encoder"],
                    &["S3", "nashorn", "print('hi')"],
                    &["S4", "python", "pass"],
                    &["S5", "js", "var u = Java.type('sun.misc.Unsafe');"],
                ],
            ),
            t(
                "MAXENDPOINT",
                &["ENDPOINTNAME", "HANDLERNAME"],
                &[&["E1", "JMS"], &["E2", "HTTP"], &["E3", "WEBSERVICE"]],
            ),
        ];
        let inv = assess(&tables);
        assert_eq!(
            found(&inv, "TEXT-SEARCH"),
            (
                2,
                vec!["ASSET.DESCRIPTION".to_owned(), "ASSET.SERIALNUM".to_owned()]
            )
        );
        assert_eq!(
            found(&inv, "CUST-FIELD-CLASS"),
            (1, vec!["ASSET.SERIALNUM".to_owned()])
        );
        assert_eq!(
            found(&inv, "SCRIPT-JAVASCRIPT"),
            (3, vec!["S1".to_owned(), "S3".to_owned(), "S5".to_owned()])
        );
        assert_eq!(
            found(&inv, "SCRIPT-JYTHON"),
            (2, vec!["S2".to_owned(), "S4".to_owned()])
        );
        assert_eq!(
            found(&inv, "SCRIPT-RHINO-IMPORTS"),
            (1, vec!["S1".to_owned()])
        );
        assert_eq!(
            found(&inv, "SCRIPT-JDK-INTERNALS"),
            (2, vec!["S2".to_owned(), "S5".to_owned()]),
            "both the Jython import form and the Java.type form are caught"
        );
        assert_eq!(
            found(&inv, "IFACE-JMS-SOAP"),
            (2, vec!["E1".to_owned(), "E3".to_owned()])
        );
        assert_eq!(found(&inv, "COUNT-SCRIPTS"), (5, vec![]));
        assert_eq!(
            inv.assessed(),
            9,
            "two rules on MAXATTRIBUTE, five on AUTOSCRIPT, two on MAXENDPOINT"
        );
    }

    #[test]
    fn labels_fall_back_to_row_numbers_and_examples_are_capped_sorted_and_distinct() {
        let rows: Vec<Vec<String>> = (0..12)
            .map(|i| vec![format!("OBJ{:02}", 11 - i), "com.acme.X".to_owned()])
            .collect();
        let refs: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
        let inv = assess(&[t("MAXOBJECT", &["OBJECTNAME", "CLASSNAME"], &slices)]);
        let (count, ex) = found(&inv, "CUST-OBJECT-CLASS");
        assert_eq!(count, 12);
        assert_eq!(ex.len(), 8);
        assert_eq!(ex[0], "OBJ00");
        let mut sorted = ex.clone();
        sorted.sort();
        assert_eq!(ex, sorted);
        let anon = assess(&[t("MAXOBJECT", &["CLASSNAME"], &[&["com.acme.X"]])]);
        assert_eq!(
            found(&anon, "CUST-OBJECT-CLASS"),
            (1, vec!["row 1".to_owned()])
        );
    }

    #[test]
    fn an_empty_export_assesses_nothing_and_says_so() {
        let inv = assess(&[]);
        assert_eq!(inv.assessed(), 0);
        assert!(inv
            .findings
            .iter()
            .all(|f| matches!(f.outcome, Outcome::NotAssessable(_))));
    }

    #[test]
    fn rule_ids_are_unique() {
        let mut ids: Vec<&str> = super::RULES.iter().map(|r| r.id).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }
}
