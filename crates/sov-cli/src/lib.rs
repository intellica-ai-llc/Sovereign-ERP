//! The `sov` command-line tool (evaluation build).
//!
//! Commands: `profile` (learn relationships from table exports and reconcile them with a Maximo
//! dictionary), `inventory` (customisation and MAS-readiness inventory plus licence-usage evidence
//! from a Maximo database export), `audit` (re-derive stored balances from transactions), `demo` (a self-contained tour on
//! a synthetic database), `digest` (SHA-256 of a file, so downloads can be verified without other
//! tools), `version`, `help`.
//!
//! The tool reads local files and writes to standard output. It opens **no network connections**,
//! sends **no telemetry**, and never modifies the files it reads. Output is deterministic: the same
//! input gives byte-identical output and the same report digest.

mod demo;
mod inventory;
mod load;
mod report;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

/// What a command produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Text for standard output.
    pub stdout: String,
    /// Text for standard error.
    pub stderr: String,
    /// Process exit code: 0 success, 1 failure, 2 usage error.
    pub code: i32,
}

impl Outcome {
    fn ok(stdout: String) -> Self {
        Self {
            stdout,
            stderr: String::new(),
            code: 0,
        }
    }

    fn fail(message: &str) -> Self {
        Self {
            stdout: String::new(),
            stderr: format!("error: {message}\n"),
            code: 1,
        }
    }

    fn usage(message: &str) -> Self {
        Self {
            stdout: String::new(),
            stderr: format!("error: {message}\n\n{HELP}"),
            code: 2,
        }
    }
}

/// The tool's version line.
pub const VERSION: &str = concat!("sov ", env!("CARGO_PKG_VERSION"), " (evaluation build)");

const HELP: &str = "sov: Sovereign ERP source profiler (evaluation build)

USAGE
  sov profile <DIR> [--dictionary FILE] [--max-rows N] [--json]
      Read every <DIR>/*.tsv (header line, then rows; \\N means NULL) as a table, find relationships,
      and reconcile them with a Maximo MAXRELATIONSHIP dictionary (FILE, or a table named
      MAXRELATIONSHIP in <DIR>). Reports provenance, key direction, cardinality and orphan rows.
  sov inventory <DIR> [--as-of YYYY-MM-DD] [--max-rows N] [--json]
      Read a Maximo database export (MAXOBJECT, MAXATTRIBUTE, ACTION, AUTOSCRIPT, MAXENDPOINT, MAXUSER,
      LOGINTRACKING and friends) and report the customisations a move to MAS 9.1 must deal with, plus,
      given a reference date, how many enabled users were actually active. Identifiers and counts only;
      anything it cannot assess is listed, never counted as zero.
  sov audit <DIR> --tx TABLE --tx-keys A,B --tx-amount COL --bal TABLE --bal-keys A,B --bal-amount COL
      Re-derive each stored balance from its transactions and list the differences.
  sov demo [--export DIR] [--export-inventory DIR]
      Run a self-contained tour on synthetic Maximo-shaped data. --export writes the database as TSV
      files you can feed to `sov profile`; --export-inventory writes the governance tables for
      `sov inventory DIR --as-of 2026-11-23`.
  sov digest <FILE>
      Print the SHA-256 of a file.
  sov version | sov help

This is an evaluation build, not licensed for production use. It reads local files only, opens no
network connections, sends no telemetry and never modifies its input.
";

/// Parsed command line: positional words and `--flag [value]` options.
struct Args {
    positional: Vec<String>,
    flags: HashMap<String, Option<String>>,
}

const VALUE_FLAGS: [&str; 12] = [
    "as-of",
    "export-inventory",
    "dictionary",
    "max-rows",
    "export",
    "tx",
    "tx-keys",
    "tx-amount",
    "bal",
    "bal-keys",
    "bal-amount",
    "format",
];

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut positional, mut flags) = (Vec::new(), HashMap::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            if VALUE_FLAGS.contains(&name) {
                let value = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
                flags.insert(name.to_owned(), Some(value.clone()));
            } else if name == "json" {
                flags.insert(name.to_owned(), None);
            } else {
                return Err(format!("unknown option --{name}"));
            }
        } else {
            positional.push(a.clone());
        }
    }
    Ok(Args { positional, flags })
}

impl Args {
    fn value(&self, name: &str) -> Option<&str> {
        self.flags.get(name).and_then(|v| v.as_deref())
    }

    fn need(&self, name: &str) -> Result<&str, String> {
        self.value(name).ok_or_else(|| format!("missing --{name}"))
    }

    fn list(&self, name: &str) -> Result<Vec<String>, String> {
        Ok(self
            .need(name)?
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect())
    }
}

/// Runs the tool with the given arguments (everything after the program name).
#[must_use]
pub fn run(args: &[String]) -> Outcome {
    let Some(command) = args.first() else {
        return Outcome::usage("no command given");
    };
    let rest = &args[1..];
    match command.as_str() {
        "version" | "--version" | "-V" => Outcome::ok(format!("{VERSION}\n")),
        "help" | "--help" | "-h" => Outcome::ok(HELP.to_owned()),
        "profile" | "inventory" | "audit" | "demo" | "digest" => match parse(rest) {
            Ok(parsed) => dispatch(command, &parsed),
            Err(message) => Outcome::usage(&message),
        },
        other => Outcome::usage(&format!("unknown command {other:?}")),
    }
}

fn dispatch(command: &str, args: &Args) -> Outcome {
    let result = match command {
        "profile" => profile(args),
        "inventory" => inventory_command(args),
        "audit" => audit(args),
        "demo" => demo::run(
            args.value("export").map(Path::new),
            args.value("export-inventory").map(Path::new),
        ),
        _ => digest(args),
    };
    match result {
        Ok(text) => Outcome::ok(text),
        Err(CliError::Usage(m)) => Outcome::usage(&m),
        Err(CliError::Failed(m)) => Outcome::fail(&m),
    }
}

/// A command failure: a usage mistake (exit 2) or a runtime failure (exit 1).
enum CliError {
    Usage(String),
    Failed(String),
}

impl From<String> for CliError {
    fn from(m: String) -> Self {
        Self::Failed(m)
    }
}

fn one_dir(args: &Args) -> Result<&str, CliError> {
    match args.positional.as_slice() {
        [dir] => Ok(dir),
        _ => Err(CliError::Usage("expected exactly one directory".to_owned())),
    }
}

fn profile(args: &Args) -> Result<String, CliError> {
    let dir = one_dir(args)?;
    let max_rows = match args.value("max-rows") {
        Some(v) => v.parse::<usize>().map_err(|_| {
            CliError::Usage(format!("--max-rows must be a whole number, got {v:?}"))
        })?,
        None => load::DEFAULT_MAX_ROWS,
    };
    let loaded = load::tables(Path::new(dir), max_rows)?;
    let dictionary = match args.value("dictionary") {
        Some(file) => load::dictionary_file(Path::new(file))?,
        None => loaded.dictionary.clone(),
    };
    let report = report::profile(&loaded, &dictionary);
    Ok(if args.flags.contains_key("json") {
        report::render_json(&report)
    } else {
        report::render_text(&report)
    })
}

fn parse_as_of(v: &str) -> Result<sov_profiler::usage::Day, String> {
    sov_profiler::usage::Day::parse(v)
        .filter(|_| v.len() == 10)
        .ok_or_else(|| format!("--as-of must be a real date written YYYY-MM-DD, got {v:?}"))
}

/// Everything `sov inventory` needs once the tables are in memory.
fn render_inventory(
    tables: &[sov_profiler::table::Table],
    truncated: &[String],
    as_of: Option<sov_profiler::usage::Day>,
    json: bool,
) -> String {
    let found = sov_profiler::readiness::assess(tables);
    let usage = as_of.map(|d| sov_profiler::usage::assess(tables, d));
    let inputs = inventory::Inputs {
        tables: tables.len(),
        rows: tables
            .iter()
            .map(sov_profiler::table::Table::row_count)
            .sum(),
        truncated,
        inventory: &found,
        usage: usage.as_ref(),
    };
    if json {
        inventory::render_json(&inputs)
    } else {
        inventory::render_text(&inputs)
    }
}

fn inventory_command(args: &Args) -> Result<String, CliError> {
    let dir = one_dir(args)?;
    // Login logs are large and silently dropping rows would corrupt the usage windows, so the default
    // is no cap; an explicit --max-rows is honoured and reported.
    let max_rows = match args.value("max-rows") {
        Some(v) => v.parse::<usize>().map_err(|_| {
            CliError::Usage(format!("--max-rows must be a whole number, got {v:?}"))
        })?,
        None => usize::MAX,
    };
    let as_of = args
        .value("as-of")
        .map(|v| parse_as_of(v).map_err(CliError::Usage))
        .transpose()?;
    let loaded = load::tables(Path::new(dir), max_rows)?;
    Ok(render_inventory(
        &loaded.all,
        &loaded.truncated,
        as_of,
        args.flags.contains_key("json"),
    ))
}

/// Runs `sov inventory` on tab-separated files that are already in memory, as `(file name, text)`
/// pairs. This is the entry point of the browser build, which has no file system; it produces
/// byte-identical output to the command line for the same files. Names ending in `.tsv` (any case,
/// any folder prefix) are used, sorted by name; other files are ignored.
///
/// # Errors
/// If no `.tsv` file is given, a file is malformed, or `as_of` is not a real `YYYY-MM-DD` date.
pub fn inventory_from_files(
    files: &[(String, String)],
    as_of: Option<&str>,
    json: bool,
) -> Result<String, String> {
    let mut named: Vec<(&str, &str)> = files
        .iter()
        .filter_map(|(name, text)| {
            let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
            let stem_len = base.len().checked_sub(4)?;
            let (stem, ext) = (base.get(..stem_len)?, base.get(stem_len..)?);
            (ext.eq_ignore_ascii_case(".tsv") && !stem.is_empty()).then_some((stem, text.as_str()))
        })
        .collect();
    named.sort_by(|a, b| a.0.cmp(b.0));
    if named.is_empty() {
        return Err("no .tsv files were provided".to_owned());
    }
    let mut tables = Vec::with_capacity(named.len());
    for (name, text) in named {
        tables.push(
            sov_profiler::table::Table::from_tsv(name, text)
                .map_err(|e| format!("{name}.tsv: {e}"))?,
        );
    }
    let as_of = as_of.map(parse_as_of).transpose()?;
    Ok(render_inventory(&tables, &[], as_of, json))
}

fn audit(args: &Args) -> Result<String, CliError> {
    let dir = one_dir(args)?;
    let loaded = load::tables(Path::new(dir), load::DEFAULT_MAX_ROWS)?;
    let find = |name: &str| {
        loaded
            .all
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| CliError::Failed(format!("no table named {name:?} in {dir}")))
    };
    let (tx, bal) = (
        find(args.need("tx").map_err(CliError::Usage)?)?,
        find(args.need("bal").map_err(CliError::Usage)?)?,
    );
    let tx_keys = args.list("tx-keys").map_err(CliError::Usage)?;
    let bal_keys = args.list("bal-keys").map_err(CliError::Usage)?;
    let tx_key_refs: Vec<&str> = tx_keys.iter().map(String::as_str).collect();
    let bal_key_refs: Vec<&str> = bal_keys.iter().map(String::as_str).collect();
    let spec = sov_profiler::audit::BalanceSpec {
        transactions: tx,
        tx_keys: &tx_key_refs,
        tx_amount: args.need("tx-amount").map_err(CliError::Usage)?,
        balances: bal,
        bal_keys: &bal_key_refs,
        bal_amount: args.need("bal-amount").map_err(CliError::Usage)?,
    };
    let result =
        sov_profiler::audit::balance_audit(&spec).map_err(|e| CliError::Failed(e.to_string()))?;
    Ok(report::render_audit(&result))
}

fn digest(args: &Args) -> Result<String, CliError> {
    let [file] = args.positional.as_slice() else {
        return Err(CliError::Usage("expected exactly one file".to_owned()));
    };
    let mut hasher = sov_evidence::Sha256::new();
    let data = std::fs::read(file).map_err(|e| CliError::Failed(format!("{file}: {e}")))?;
    hasher.update(&data);
    let mut out = String::new();
    let _ = writeln!(out, "{}  {file}", hasher.finalize());
    Ok(out)
}
