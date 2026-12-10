//! Licence-usage evidence (ADR eng-0016): who actually uses the system.
//!
//! Advisers describe the conversion of Maximo licences to MAS `AppPoints` as opaque and negotiated, so
//! hard evidence of real use is leverage. From `MAXUSER` and `LOGINTRACKING` this module counts how
//! many enabled users show activity within 90, 180 and 365 days of an **explicit reference date**
//! (never the wall clock, so the same export gives the same report).
//!
//! Honesty rules: a window is *conclusive* only if the login log reaches back that far; failed
//! attempts are not activity; users who appear in the log but not in `MAXUSER` are counted, not
//! guessed at; and the output holds counts only, never user identifiers.

use crate::table::{Column, Table};
use std::collections::{BTreeMap, BTreeSet};

/// A calendar day, counted from 1970-01-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day(i64);

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

impl Day {
    /// Reads the date at the start of `text`: `YYYY-MM-DD`, optionally followed by a space or `T` and
    /// a time. Impossible dates (such as 30 February) are rejected.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let head = text.trim().get(..10)?;
        let rest = text.trim().get(10..)?;
        if !(rest.is_empty() || rest.starts_with(' ') || rest.starts_with('T')) {
            return None;
        }
        let b = head.as_bytes();
        if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
            return None;
        }
        let num = |range: std::ops::Range<usize>| -> Option<i64> {
            let s = head.get(range)?;
            if s.bytes().all(|c| c.is_ascii_digit()) {
                s.parse().ok()
            } else {
                None
            }
        };
        let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
        let day = days_from_civil(y, m, d);
        (civil_from_days(day) == (y, m, d)).then_some(Self(day))
    }

    /// This day minus `days`.
    #[must_use]
    pub fn minus(self, days: u32) -> Self {
        Self(self.0 - i64::from(days))
    }

    /// `YYYY-MM-DD`.
    #[must_use]
    pub fn iso(self) -> String {
        let (y, m, d) = civil_from_days(self.0);
        format!("{y:04}-{m:02}-{d:02}")
    }

    /// Whole days from `earlier` to `self` (negative if `earlier` is later).
    #[must_use]
    pub fn since(self, earlier: Self) -> i64 {
        self.0 - earlier.0
    }
}

/// Window lengths reported, in days.
pub const WINDOWS: [u32; 3] = [90, 180, 365];

/// Substrings (lower case) that mark a login-tracking result as a failure rather than activity.
const FAILURE_MARKERS: [&str; 7] = [
    "fail", "invalid", "lock", "denied", "expire", "reject", "disabled",
];

/// Activity of enabled users within one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// Window length in days.
    pub days: u32,
    /// Enabled users with activity inside the window.
    pub active: usize,
    /// Whether the login log reaches back at least this far, so that inactivity can be concluded.
    pub conclusive: bool,
}

/// What the login records show as of a reference date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    /// Reference date.
    pub as_of: Day,
    /// Rows in `MAXUSER` with a non-empty user id.
    pub users: usize,
    /// Users counted as enabled (status `ACTIVE`, or all users if the export has no status column).
    pub enabled: usize,
    /// Whether a status column was available.
    pub status_known: bool,
    /// Login-tracking rows read.
    pub log_rows: usize,
    /// Earliest and latest parsed log date on or before the reference date.
    pub coverage: Option<(Day, Day)>,
    /// Log rows whose date could not be read.
    pub unparsed_dates: usize,
    /// Log rows dated after the reference date, ignored.
    pub after_as_of: usize,
    /// Log rows counted as failed attempts, not activity.
    pub failed_rows: usize,
    /// Distinct user ids in the log that are not in `MAXUSER`.
    pub unknown_users: usize,
    /// Enabled users with no activity row at all.
    pub never_seen: usize,
    /// Each distinct result value and how often it occurs, sorted.
    pub results: Vec<(String, usize)>,
    /// Activity per window, in [`WINDOWS`] order.
    pub windows: Vec<Window>,
}

/// The result of evaluating usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageOutcome {
    /// Evaluated.
    Assessed(Usage),
    /// The export lacks a table or column needed.
    NotAssessable(String),
}

fn find<'a>(tables: &'a [Table], name: &str) -> Result<&'a Table, String> {
    tables
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("table {name} is not in the export"))
}

fn col<'a>(t: &'a Table, name: &str) -> Result<&'a Column, String> {
    t.columns
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("column {name} is not in table {}", t.name))
}

fn text(c: &Column, row: usize) -> &str {
    c.values
        .get(row)
        .and_then(|v| v.as_deref())
        .map_or("", str::trim)
}

fn is_failure(result: &str) -> bool {
    let lower = result.to_ascii_lowercase();
    FAILURE_MARKERS.iter().any(|m| lower.contains(m))
}

/// Evaluates activity of enabled users as of `as_of`.
#[must_use]
pub fn assess(tables: &[Table], as_of: Day) -> UsageOutcome {
    match run(tables, as_of) {
        Ok(u) => UsageOutcome::Assessed(u),
        Err(why) => UsageOutcome::NotAssessable(why),
    }
}

fn run(tables: &[Table], as_of: Day) -> Result<Usage, String> {
    let (users_t, log_t) = (find(tables, "MAXUSER")?, find(tables, "LOGINTRACKING")?);
    let (uid, status) = (col(users_t, "USERID")?, col(users_t, "STATUS").ok());
    let (log_uid, log_date) = (col(log_t, "USERID")?, col(log_t, "ATTEMPTDATE")?);
    let log_result = col(log_t, "ATTEMPTRESULT").ok();

    let mut users: BTreeMap<String, bool> = BTreeMap::new();
    for i in 0..users_t.row_count() {
        let id = text(uid, i).to_ascii_uppercase();
        if id.is_empty() {
            continue;
        }
        let enabled = status.is_none_or(|s| text(s, i).eq_ignore_ascii_case("ACTIVE"));
        users.entry(id).or_insert(enabled);
    }

    let mut last_activity: BTreeMap<String, Day> = BTreeMap::new();
    let mut seen_in_log: BTreeSet<String> = BTreeSet::new();
    let mut results: BTreeMap<String, usize> = BTreeMap::new();
    let (mut unparsed, mut after, mut failed) = (0usize, 0usize, 0usize);
    let mut coverage: Option<(Day, Day)> = None;
    for i in 0..log_t.row_count() {
        let Some(day) = Day::parse(text(log_date, i)) else {
            unparsed += 1;
            continue;
        };
        if day > as_of {
            after += 1;
            continue;
        }
        coverage = Some(match coverage {
            None => (day, day),
            Some((lo, hi)) => (lo.min(day), hi.max(day)),
        });
        let id = text(log_uid, i).to_ascii_uppercase();
        let result = log_result.map_or("", |c| text(c, i));
        *results.entry(result.to_ascii_uppercase()).or_insert(0) += 1;
        seen_in_log.insert(id.clone());
        if is_failure(result) {
            failed += 1;
        } else {
            let slot = last_activity.entry(id).or_insert(day);
            *slot = (*slot).max(day);
        }
    }

    let enabled_ids: Vec<&String> = users.iter().filter(|(_, e)| **e).map(|(k, _)| k).collect();
    let windows = WINDOWS
        .iter()
        .map(|&days| Window {
            days,
            active: enabled_ids
                .iter()
                .filter(|id| {
                    last_activity
                        .get(**id)
                        .is_some_and(|d| as_of.since(*d) < i64::from(days))
                })
                .count(),
            conclusive: coverage.is_some_and(|(first, _)| first <= as_of.minus(days)),
        })
        .collect();

    Ok(Usage {
        as_of,
        users: users.len(),
        enabled: enabled_ids.len(),
        status_known: status.is_some(),
        log_rows: log_t.row_count(),
        coverage,
        unparsed_dates: unparsed,
        after_as_of: after,
        failed_rows: failed,
        unknown_users: seen_in_log
            .iter()
            .filter(|k| !users.contains_key(*k))
            .count(),
        never_seen: enabled_ids
            .iter()
            .filter(|id| !last_activity.contains_key(**id))
            .count(),
        results: results.into_iter().collect(),
        windows,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::{assess, Day, Usage, UsageOutcome};
    use crate::table::Table;

    fn t(name: &str, cols: &[&str], rows: &[&[&str]]) -> Table {
        let mut s = cols.join("\t");
        s.push('\n');
        for r in rows {
            s.push_str(&r.join("\t"));
            s.push('\n');
        }
        Table::from_tsv(name, &s).unwrap()
    }

    fn usage(tables: &[Table], as_of: &str) -> Usage {
        match assess(tables, Day::parse(as_of).unwrap()) {
            UsageOutcome::Assessed(u) => u,
            UsageOutcome::NotAssessable(why) => panic!("{why}"),
        }
    }

    #[test]
    fn dates_parse_validate_and_round_trip() {
        assert_eq!(Day::parse("1970-01-01").unwrap().iso(), "1970-01-01");
        assert_eq!(
            Day::parse("2026-11-23 08:15:00.000").unwrap().iso(),
            "2026-11-23"
        );
        assert_eq!(
            Day::parse("2024-02-29T10:00:00").unwrap().iso(),
            "2024-02-29"
        );
        for bad in [
            "2026-02-30",
            "2025-02-29",
            "2026-13-01",
            "2026-00-10",
            "26-01-01",
            "2026/01/01",
            "2026-01-011",
            "",
            "abcd-ef-gh",
        ] {
            assert!(Day::parse(bad).is_none(), "{bad} should be rejected");
        }
        let a = Day::parse("2026-11-23").unwrap();
        assert_eq!(a.minus(365).iso(), "2025-11-23");
        assert_eq!(a.minus(23).iso(), "2026-10-31");
        assert_eq!(a.since(a.minus(90)), 90);
        // Every day across leap and century boundaries survives a round trip.
        let mut d = Day::parse("1999-12-25").unwrap();
        for _ in 0..4_000 {
            assert_eq!(Day::parse(&d.iso()).unwrap(), d);
            d = Day(d.0 + 1);
        }
    }

    fn fixture() -> Vec<Table> {
        vec![
            t(
                "MAXUSER",
                &["USERID", "STATUS"],
                &[
                    &["ann", "ACTIVE"],
                    &["bob", "ACTIVE"],
                    &["cy", "ACTIVE"],
                    &["di", "ACTIVE"],
                    &["ed", "INACTIVE"],
                ],
            ),
            t(
                "LOGINTRACKING",
                &["USERID", "ATTEMPTDATE", "ATTEMPTRESULT"],
                &[
                    &["ANN", "2026-11-20 09:00:00", "LOGIN"],
                    &["bob", "2026-08-01 09:00:00", "LOGIN"],
                    &["cy", "2026-02-01 09:00:00", "LOGOUT"],
                    &["di", "2026-11-22 09:00:00", "FAILED"],
                    &["ed", "2026-11-21 09:00:00", "LOGIN"],
                    &["zed", "2025-10-01 09:00:00", "LOGIN"],
                    &["ann", "2026-12-24 09:00:00", "LOGIN"],
                    &["ann", "not a date", "LOGIN"],
                ],
            ),
        ]
    }

    #[test]
    fn counts_enabled_users_by_window_and_states_what_it_cannot_conclude() {
        let u = usage(&fixture(), "2026-11-23");
        assert_eq!((u.users, u.enabled, u.status_known), (5, 4, true));
        assert_eq!(u.log_rows, 8);
        assert_eq!((u.unparsed_dates, u.after_as_of, u.failed_rows), (1, 1, 1));
        assert_eq!(u.unknown_users, 1, "zed is in the log but not in MAXUSER");
        assert_eq!(u.never_seen, 1, "di only ever failed to log in");
        let active: Vec<usize> = u.windows.iter().map(|w| w.active).collect();
        // ann 3 days ago; bob 114 days; cy 295 days; di never; ed is not enabled.
        assert_eq!(active, vec![1, 2, 3]);
        let first = u.coverage.unwrap().0;
        assert_eq!(first.iso(), "2025-10-01");
        assert!(
            u.windows.iter().all(|w| w.conclusive),
            "log reaches back over a year"
        );
        assert_eq!(
            u.results,
            vec![
                ("FAILED".to_owned(), 1),
                ("LOGIN".to_owned(), 4),
                ("LOGOUT".to_owned(), 1)
            ]
        );
    }

    #[test]
    fn a_short_log_cannot_conclude_dormancy() {
        let tables = [
            t(
                "MAXUSER",
                &["USERID", "STATUS"],
                &[&["ann", "ACTIVE"], &["bob", "ACTIVE"]],
            ),
            t(
                "LOGINTRACKING",
                &["USERID", "ATTEMPTDATE", "ATTEMPTRESULT"],
                &[&["ann", "2026-10-01", "LOGIN"]],
            ),
        ];
        let u = usage(&tables, "2026-11-23");
        let conclusive: Vec<bool> = u.windows.iter().map(|w| w.conclusive).collect();
        assert_eq!(conclusive, vec![false, false, false]);
        assert_eq!(u.windows[0].active, 1);
    }

    #[test]
    fn missing_tables_and_columns_are_stated_and_optional_columns_degrade() {
        assert_eq!(
            assess(&[], Day::parse("2026-01-01").unwrap()),
            UsageOutcome::NotAssessable("table MAXUSER is not in the export".to_owned())
        );
        let no_date = [
            t("MAXUSER", &["USERID"], &[&["a"]]),
            t("LOGINTRACKING", &["USERID"], &[&["a"]]),
        ];
        assert_eq!(
            assess(&no_date, Day::parse("2026-01-01").unwrap()),
            UsageOutcome::NotAssessable(
                "column ATTEMPTDATE is not in table LOGINTRACKING".to_owned()
            )
        );
        // Without STATUS every user counts as enabled; without a result column every row is activity.
        let bare = [
            t("MAXUSER", &["USERID"], &[&["a"], &["b"]]),
            t(
                "LOGINTRACKING",
                &["USERID", "ATTEMPTDATE"],
                &[&["a", "2026-01-01"]],
            ),
        ];
        let u = usage(&bare, "2026-01-10");
        assert_eq!((u.enabled, u.status_known, u.never_seen), (2, false, 1));
        assert_eq!(u.windows[0].active, 1);
    }

    #[test]
    fn the_report_holds_no_user_identifiers() {
        let u = format!("{:?}", usage(&fixture(), "2026-11-23"));
        for id in ["ann", "bob", "ANN", "BOB", "zed", "ZED"] {
            assert!(!u.contains(id), "{id} leaked into the usage result");
        }
    }
}
