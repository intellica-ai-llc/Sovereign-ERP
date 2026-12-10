//! Workload and verifier for the crash-durability test (`scripts/pg-crash-test.sh`).
//!
//! * `setup <conn>`: create a fresh database and apply the schema.
//! * `append <conn> <ackfile> <start>`: append commands forever, writing each command id to the ack file
//!   (and syncing it) only after the store has acknowledged the append. The script kills the database
//!   while this runs.
//! * `verify <conn> <ackfile>`: after the database has been killed and restarted, check that the chain
//!   verifies, that every acknowledged command is present in full, and that no command is half-written.

#![allow(clippy::print_stdout, clippy::print_stderr)] // a command-line tool: its output is the result

use postgres::{Config, NoTls};
use sov_eventstore::{verify_partition, Command, EventStore, Expected, NewEvent};
use sov_eventstore_pg::{PgStore, SystemClock};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::ExitCode;

const PARTITION: &str = "crash";
const DB: &str = "sov_crash";
const ROLE: &str = "sov_crash_app";

fn text(e: &postgres::Error) -> String {
    e.as_db_error().map_or_else(
        || e.to_string(),
        |d| format!("{}: {}", d.code().code(), d.message()),
    )
}

fn config(conn: &str, db: &str, user: Option<&str>) -> Result<Config, String> {
    let mut c: Config = conn.parse().map_err(|e: postgres::Error| e.to_string())?;
    c.dbname(db);
    if let Some(u) = user {
        c.user(u);
    }
    Ok(c)
}

fn events_in(i: u64) -> usize {
    usize::try_from(i % 3 + 1).unwrap_or(1)
}

fn command(i: u64) -> Command {
    Command {
        command_id: format!("crash-{i}"),
        actor: "crash-test".to_owned(),
        correlation_id: String::new(),
        stream: format!("s{}", i % 5),
        expected: Expected::Any,
        events: (0..events_in(i))
            .map(|k| NewEvent {
                event_type: "Tick".to_owned(),
                schema_version: 1,
                payload: i
                    .to_be_bytes()
                    .iter()
                    .copied()
                    .chain([u8::try_from(k).unwrap_or(0)])
                    .collect(),
                valid_time_us: i64::try_from(i).unwrap_or(0),
            })
            .collect(),
    }
}

fn setup(conn: &str) -> Result<(), String> {
    let mut admin = config(conn, "postgres", None)?
        .connect(NoTls)
        .map_err(|e| text(&e))?;
    // Database commands cannot share a multi-statement call, so run them one at a time.
    for sql in [
        format!("DROP DATABASE IF EXISTS {DB} WITH (FORCE)"),
        format!("CREATE DATABASE {DB}"),
    ] {
        admin.batch_execute(&sql).map_err(|e| text(&e))?;
    }
    let mut db = config(conn, DB, None)?
        .connect(NoTls)
        .map_err(|e| e.to_string())?;
    PgStore::<SystemClock>::migrate(&mut db).map_err(|e| e.to_string())?;
    db.batch_execute(&format!(
        "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{ROLE}') THEN \
         CREATE ROLE {ROLE} LOGIN IN ROLE sov_app; END IF; END $$"
    ))
    .map_err(|e| e.to_string())
}

fn append(conn: &str, ackfile: &str, start: u64) -> Result<(), String> {
    let mut store = PgStore::connect_config(&config(conn, DB, Some(ROLE))?, SystemClock)
        .map_err(|e| e.to_string())?;
    let mut ack = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ackfile)
        .map_err(|e| e.to_string())?;
    for i in start.. {
        store
            .append(PARTITION, &command(i))
            .map_err(|e| format!("append {i}: {e}"))?;
        writeln!(ack, "{i}").map_err(|e| e.to_string())?;
        ack.sync_data().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn verify(conn: &str, ackfile: &str) -> Result<(), String> {
    let mut store = PgStore::connect_config(&config(conn, DB, Some(ROLE))?, SystemClock)
        .map_err(|e| e.to_string())?;
    let head = verify_partition(&mut store, PARTITION).map_err(|e| format!("chain: {e}"))?;
    let acknowledged: Vec<u64> = std::fs::read_to_string(ackfile)
        .map_err(|e| e.to_string())?
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect();
    let mut per_command: BTreeMap<String, usize> = BTreeMap::new();
    let mut after = 0;
    loop {
        let page = store
            .read_partition(PARTITION, after, 5000)
            .map_err(|e| e.to_string())?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        for e in &page {
            *per_command.entry(e.command_id.clone()).or_insert(0) += 1;
        }
    }
    let mut lost = 0;
    for i in &acknowledged {
        if per_command.get(&format!("crash-{i}")).copied() != Some(events_in(*i)) {
            lost += 1;
        }
    }
    let partial = per_command
        .iter()
        .filter(|(id, n)| {
            id.strip_prefix("crash-")
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|i| **n != events_in(i))
        })
        .count();
    let unacknowledged = per_command.len().saturating_sub(acknowledged.len());
    println!(
        "chain intact to event {}; acknowledged {}; stored {}; acknowledged-but-missing {lost}; half-written {partial}; stored-but-unacknowledged {unacknowledged}",
        head.seq,
        acknowledged.len(),
        per_command.len()
    );
    if lost > 0 || partial > 0 || unacknowledged > 1 {
        return Err("durability violated".to_owned());
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [_, "setup", conn] => setup(conn),
        [_, "append", conn, ack, start] => start
            .parse()
            .map_err(|_| "start must be a number".to_owned())
            .and_then(|s| append(conn, ack, s)),
        [_, "verify", conn, ack] => verify(conn, ack),
        _ => Err("usage: crash_workload setup <conn> | append <conn> <ackfile> <start> | verify <conn> <ackfile>".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(3)
        }
    }
}
