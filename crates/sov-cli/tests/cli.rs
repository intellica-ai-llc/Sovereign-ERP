//! Tests of the `sov` tool: behaviour through the library entry point, plus one test of the real binary.
//! Test code: panics are how failures surface.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use sov_cli::run;
use std::path::{Path, PathBuf};

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sov-cli-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample(name: &str) -> PathBuf {
    let dir = scratch(name);
    let out = run(&args(&["demo", "--export", dir.to_str().unwrap()]));
    assert_eq!(out.code, 0, "{}", out.stderr);
    dir
}

fn digest_all(dir: &Path) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            let hex = sov_evidence::sha256(&std::fs::read(&p).unwrap()).to_hex();
            (p.file_name().unwrap().to_string_lossy().into_owned(), hex)
        })
        .collect();
    v.sort();
    v
}

#[test]
fn version_and_help_state_what_the_tool_is() {
    let v = run(&args(&["version"]));
    assert_eq!(
        (v.code, v.stdout.as_str()),
        (0, "sov 0.1.0 (evaluation build)\n")
    );
    let h = run(&args(&["help"]));
    assert_eq!(h.code, 0);
    for needle in [
        "evaluation build",
        "no telemetry",
        "never modifies its input",
        "sov profile",
        "sov inventory",
        "sov audit",
        "sov demo",
        "sov digest",
    ] {
        assert!(h.stdout.contains(needle), "help is missing {needle:?}");
    }
}

#[test]
fn usage_mistakes_exit_2_and_show_help() {
    for bad in [
        &[][..],
        &["frobnicate"],
        &["profile"],
        &["profile", "a", "b"],
        &["inventory"],
        &["inventory", "a", "b"],
        &["inventory", "x", "--as-of"],
        &["demo", "--bogus"],
        &["profile", "x", "--max-rows"],
        &["profile", "x", "--max-rows", "many"],
        &["digest"],
    ] {
        let out = run(&args(bad));
        assert_eq!(out.code, 2, "{bad:?} -> {}", out.stderr);
        assert!(
            out.stderr.contains("error:") && out.stderr.contains("USAGE"),
            "{bad:?}"
        );
        assert_eq!(out.stdout, "");
    }
}

#[test]
fn runtime_failures_exit_1_with_a_clear_message() {
    let missing = run(&args(&["profile", "/definitely/not/here"]));
    assert_eq!(missing.code, 1);
    assert!(missing.stderr.contains("/definitely/not/here"));

    let empty = scratch("empty");
    let out = run(&args(&["profile", empty.to_str().unwrap()]));
    assert_eq!((out.code, out.stderr.contains("no .tsv files")), (1, true));

    let ragged = scratch("ragged");
    std::fs::write(ragged.join("T.tsv"), "a\tb\n1\n").unwrap();
    let out = run(&args(&["profile", ragged.to_str().unwrap()]));
    assert_eq!(out.code, 1);
    assert!(
        out.stderr.contains("T.tsv") && out.stderr.contains("line 2"),
        "{}",
        out.stderr
    );

    let out = run(&args(&["digest", "/definitely/not/here"]));
    assert_eq!(out.code, 1);
}

#[test]
fn demo_is_deterministic_and_complete() {
    let (a, b) = (run(&args(&["demo"])), run(&args(&["demo"])));
    assert_eq!(a.code, 0);
    assert_eq!(a, b, "same command, same bytes");
    for needle in [
        "SYNTHETIC",
        "Relationships: 40",
        "orphans 3/952",
        "Drift: 3 stored balances",
        "LateEntry",
        "EarlierPeriodNotClosed",
        "CUST-OBJECT-CLASS",
        "Enabled users with activity in the last 365 days: 90 of 100",
        "Demo digest (SHA-256",
    ] {
        assert!(
            a.stdout.contains(needle),
            "demo output is missing {needle:?}"
        );
    }
}

#[test]
fn profile_on_an_export_matches_the_demo_and_never_touches_its_input() {
    let dir = sample("profile");
    let before = digest_all(&dir);
    let text = run(&args(&["profile", dir.to_str().unwrap()]));
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert!(text
        .stdout
        .contains("WORKORDER(ASSETNUM,SITEID) -> ASSET(ASSETNUM,SITEID)"));
    assert!(text.stdout.contains("orphans 3/952"));
    assert_eq!(
        text,
        run(&args(&["profile", dir.to_str().unwrap()])),
        "profiling is deterministic"
    );
    assert_eq!(
        before,
        digest_all(&dir),
        "the input files are byte-for-byte unchanged"
    );

    let json = run(&args(&["profile", dir.to_str().unwrap(), "--json"]));
    assert_eq!(json.code, 0);
    let s = json.stdout.trim();
    assert!(s.starts_with('{') && s.ends_with('}') && s.contains("\"digest_sha256\""));
    let count = |c: char| s.chars().filter(|x| *x == c).count();
    assert_eq!(
        (count('{'), count('[')),
        (count('}'), count(']')),
        "braces and brackets balance"
    );

    // The digest in the text report is the SHA-256 of the text above it.
    let (body, last) = text.stdout.trim_end().rsplit_once('\n').unwrap();
    let claimed = last.rsplit(' ').next().unwrap();
    assert_eq!(
        sov_evidence::sha256(format!("{body}\n").as_bytes()).to_hex(),
        claimed
    );
}

#[test]
fn row_limit_is_applied_and_disclosed() {
    let dir = sample("rowlimit");
    let out = run(&args(&[
        "profile",
        dir.to_str().unwrap(),
        "--max-rows",
        "50",
    ]));
    assert_eq!(out.code, 0);
    assert!(
        out.stdout.contains("was cut to the row limit"),
        "truncation must be disclosed"
    );
}

#[test]
fn audit_finds_the_drift_in_the_export() {
    let dir = sample("audit");
    let out = run(&args(&[
        "audit",
        dir.to_str().unwrap(),
        "--tx",
        "INVTRANS",
        "--tx-keys",
        "ITEMNUM,STORELOC,SITEID",
        "--tx-amount",
        "QUANTITY",
        "--bal",
        "INVBALANCES",
        "--bal-keys",
        "ITEMNUM,LOCATION,SITEID",
        "--bal-amount",
        "CURBAL",
    ]));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        out.stdout.contains("Balances checked: 400")
            && out.stdout.contains("Drift: 3 stored balances"),
        "{}",
        out.stdout
    );
    let missing = run(&args(&[
        "audit",
        dir.to_str().unwrap(),
        "--tx",
        "NOPE",
        "--tx-keys",
        "A",
        "--tx-amount",
        "B",
        "--bal",
        "INVBALANCES",
        "--bal-keys",
        "A",
        "--bal-amount",
        "B",
    ]));
    assert_eq!(missing.code, 1);
}

#[test]
fn digest_matches_the_fips_example_and_the_real_binary_wires_up_io() {
    let dir = scratch("digest");
    let f = dir.join("abc.txt");
    std::fs::write(&f, "abc").unwrap();
    let out = run(&args(&["digest", f.to_str().unwrap()]));
    assert!(
        out.stdout
            .starts_with("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  "),
        "{}",
        out.stdout
    );

    // The actual executable: stdout, stderr and exit codes.
    let exe = env!("CARGO_BIN_EXE_sov");
    let ok = std::process::Command::new(exe)
        .arg("version")
        .output()
        .unwrap();
    assert!(ok.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ok.stdout),
        "sov 0.1.0 (evaluation build)\n"
    );
    let bad = std::process::Command::new(exe)
        .arg("nonsense")
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown command"));
    assert!(bad.stdout.is_empty());
}

fn governance(name: &str) -> PathBuf {
    let dir = scratch(name);
    let out = run(&args(&[
        "demo",
        "--export-inventory",
        dir.to_str().unwrap(),
    ]));
    assert_eq!(out.code, 0, "{}", out.stderr);
    dir
}

#[test]
fn inventory_reports_the_known_customisations_and_usage_and_never_touches_its_input() {
    let dir = governance("inventory");
    let before = digest_all(&dir);
    let d = dir.to_str().unwrap();
    let a = run(&args(&["inventory", d, "--as-of", "2026-11-23"]));
    let b = run(&args(&["inventory", d, "--as-of", "2026-11-23"]));
    assert_eq!(a.code, 0, "{}", a.stderr);
    assert_eq!(a, b, "same input, same bytes");
    for needle in [
        "Checks: 17 evaluated; 17 assessed, 0 not assessable",
        "CUST-OBJECT-CLASS: Business objects with a non-IBM Java class: 3 [heuristic]",
        "CUST-FIELD-CLASS: Fields with a non-IBM Java field class: 4",
        "TEXT-SEARCH: Fields using the TEXT search type: 5 [documented]",
        "SCRIPT-JDK-INTERNALS: Automation scripts referencing JDK-internal packages: 1",
        "IFACE-JMS-SOAP: Endpoints using JMS or SOAP handlers: 3",
        "Automation scripts: 12",
        "Users in MAXUSER: 120; enabled: 100",
        "last 90 days: 60 of 100; without: 40",
        "last 180 days: 75 of 100; without: 25",
        "last 365 days: 90 of 100; without: 10",
        "Enabled users never seen in the log: 10",
        "WHAT THIS REPORT CANNOT SEE",
        "Report digest (SHA-256 of the text above):",
    ] {
        assert!(
            a.stdout.contains(needle),
            "inventory is missing {needle:?}\n{}",
            a.stdout
        );
    }
    assert!(
        !a.stdout.contains("USER0"),
        "no user identifiers in the report"
    );
    assert_eq!(digest_all(&dir), before, "input files were modified");
}

#[test]
fn inventory_digest_matches_the_text_body_and_json_carries_the_same_facts() {
    let dir = governance("inventory-json");
    let d = dir.to_str().unwrap();
    let text = run(&args(&["inventory", d, "--as-of", "2026-11-23"])).stdout;
    let (body, last) = text
        .rsplit_once("\nReport digest (SHA-256 of the text above): ")
        .unwrap();
    let expected = sov_evidence::sha256(body.as_bytes()).to_hex();
    assert_eq!(last.trim(), expected, "digest is of the text above it");
    let json = run(&args(&["inventory", d, "--as-of", "2026-11-23", "--json"])).stdout;
    assert!(json.contains(&format!("\"digest\":\"{expected}\"")));
    assert!(json.contains("\"id\":\"TEXT-SEARCH\""));
    assert!(json.contains("\"count\":5"));
    assert!(json.contains("\"windows\":[{\"days\":90,\"active\":60,\"conclusive\":true}"));
}

#[test]
fn inventory_without_a_date_says_usage_was_not_run_and_a_bad_date_is_a_usage_error() {
    let dir = governance("inventory-date");
    let d = dir.to_str().unwrap();
    let out = run(&args(&["inventory", d]));
    assert_eq!(out.code, 0);
    assert!(out.stdout.contains("LICENCE USAGE EVIDENCE: not run"));
    for bad in ["2026-02-30", "23-11-2026", "2026-11-23T00:00:00", "today"] {
        let r = run(&args(&["inventory", d, "--as-of", bad]));
        assert_eq!(r.code, 2, "{bad}: {}", r.stderr);
        assert!(r.stderr.contains("--as-of"), "{}", r.stderr);
    }
}

#[test]
fn inventory_on_a_non_governance_export_lists_what_it_could_not_assess_instead_of_reporting_zero() {
    let dir = sample("inventory-other");
    let out = run(&args(&[
        "inventory",
        dir.to_str().unwrap(),
        "--as-of",
        "2026-11-23",
    ]));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out
        .stdout
        .contains("NOT ASSESSED (nothing can be concluded about these)"));
    assert!(out
        .stdout
        .contains("TEXT-SEARCH: table MAXATTRIBUTE is not in the export"));
    assert!(out
        .stdout
        .contains("LICENCE USAGE EVIDENCE: not assessed (table MAXUSER is not in the export)"));
    assert!(
        !out.stdout.contains("none found"),
        "absence must not read as zero"
    );
}

#[test]
fn a_row_cap_is_reported_and_makes_the_usage_window_inconclusive() {
    let dir = governance("inventory-cap");
    let out = run(&args(&[
        "inventory",
        dir.to_str().unwrap(),
        "--as-of",
        "2026-11-23",
        "--max-rows",
        "20",
    ]));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out
        .stdout
        .contains("WARNING: rows were capped by --max-rows in:"));
    assert!(out.stdout.contains("LOGINTRACKING"));
    assert!(
        out.stdout.contains("NOT CONCLUSIVE"),
        "a capped log cannot support dormancy conclusions"
    );
}

#[test]
fn the_in_memory_entry_point_matches_the_command_line_byte_for_byte() {
    let dir = governance("inventory-memory");
    let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            (
                format!("export/{}", p.file_name().unwrap().to_string_lossy()),
                std::fs::read_to_string(&p).unwrap(),
            )
        })
        .collect();
    files.push(("notes.txt".to_owned(), "ignored".to_owned()));
    for json in [false, true] {
        let mut a = vec!["inventory", dir.to_str().unwrap(), "--as-of", "2026-11-23"];
        if json {
            a.push("--json");
        }
        let cli = run(&args(&a));
        let memory = sov_cli::inventory_from_files(&files, Some("2026-11-23"), json).unwrap();
        assert_eq!(cli.stdout, memory, "json={json}");
    }
    assert_eq!(
        sov_cli::inventory_from_files(&[], None, false),
        Err("no .tsv files were provided".to_owned())
    );
    assert!(
        sov_cli::inventory_from_files(&files, Some("2026-02-30"), false)
            .unwrap_err()
            .contains("--as-of")
    );
}
