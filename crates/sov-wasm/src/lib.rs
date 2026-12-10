//! Browser build of `sov inventory` (ADR eng-0017).
//!
//! The page hands this module the user's tab-separated files one byte at a time and reads the report
//! back the same way. **The interface is plain integers only**: no pointers, no shared memory, no
//! third-party glue, so the module needs no `unsafe` code and no dependency, and what crosses the
//! boundary is easy to audit. All work is done by `sov_cli::inventory_from_files`, the same function
//! the command-line tool is tested against, so the browser and the command line cannot drift apart.
//!
//! The module opens no network connection (it cannot: WebAssembly has no network access of its own)
//! and holds the user's data only in memory for the life of the page.

use std::cell::RefCell;

/// Inputs gathered from the page and the last result.
#[derive(Debug, Default)]
struct State {
    files: Vec<(String, String)>,
    name: Vec<u8>,
    data: Vec<u8>,
    as_of: Vec<u8>,
    out: Vec<u8>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn push_file(s: &mut State) {
    let name = lossy(&std::mem::take(&mut s.name));
    let text = lossy(&std::mem::take(&mut s.data));
    s.files.push((name, text));
}

/// Forgets everything: files, date and output.
pub fn reset() {
    with(|s| *s = State::default());
}

/// Appends one byte to the name of the file being sent.
pub fn name_byte(b: u32) {
    with(|s| s.name.push(low_byte(b)));
}

/// Appends up to four bytes (little-endian, `n` of them) to the contents of the file being sent.
/// Packing four bytes per call keeps large login logs quick to hand over.
pub fn data_bytes(packed: u32, n: u32) {
    let bytes = packed.to_le_bytes();
    let n = usize::try_from(n.min(4)).unwrap_or(0);
    with(|s| s.data.extend_from_slice(&bytes[..n]));
}

/// Finishes the file being sent (name and contents).
pub fn file_end() {
    with(push_file);
}

/// Appends one byte to the reference date (`YYYY-MM-DD`); send none to skip the usage section.
pub fn as_of_byte(b: u32) {
    with(|s| s.as_of.push(low_byte(b)));
}

/// Loads the built-in synthetic governance export, replacing any files already sent.
pub fn load_sample() {
    with(|s| {
        s.files = sov_profiler::synth::maximo_governance(1)
            .iter()
            .map(|t| (format!("{}.tsv", t.name), t.to_tsv()))
            .collect();
    });
}

/// Runs the inventory over the files sent. Returns 0 and holds the report, or 1 and holds the error
/// message. `json` non-zero asks for the JSON form.
#[must_use]
pub fn run(json: u32) -> u32 {
    with(|s| {
        let as_of = lossy(&s.as_of);
        let as_of = (!as_of.is_empty()).then_some(as_of.as_str());
        match sov_cli::inventory_from_files(&s.files, as_of, json != 0) {
            Ok(text) => {
                s.out = text.into_bytes();
                0
            }
            Err(message) => {
                s.out = message.into_bytes();
                1
            }
        }
    })
}

/// Length in bytes of the held output.
#[must_use]
pub fn out_len() -> u32 {
    with(|s| u32::try_from(s.out.len()).unwrap_or(u32::MAX))
}

/// One byte of the held output (zero beyond its end).
#[must_use]
pub fn out_byte(i: u32) -> u32 {
    with(|s| {
        usize::try_from(i)
            .ok()
            .and_then(|i| s.out.get(i))
            .map_or(0, |b| u32::from(*b))
    })
}

/// Number of files held.
#[must_use]
pub fn file_count() -> u32 {
    with(|s| u32::try_from(s.files.len()).unwrap_or(u32::MAX))
}

fn low_byte(v: u32) -> u8 {
    v.to_le_bytes()[0]
}

/// The exported functions: attributes only, each forwarding to the safe function of the same name.
/// This module is the single place the `unsafe_code` lint is allowed (see `Cargo.toml`).
#[allow(unsafe_code, missing_docs)]
mod abi {
    #[no_mangle]
    pub extern "C" fn sov_reset() {
        super::reset();
    }
    #[no_mangle]
    pub extern "C" fn sov_name_byte(b: u32) {
        super::name_byte(b);
    }
    #[no_mangle]
    pub extern "C" fn sov_data_bytes(packed: u32, n: u32) {
        super::data_bytes(packed, n);
    }
    #[no_mangle]
    pub extern "C" fn sov_file_end() {
        super::file_end();
    }
    #[no_mangle]
    pub extern "C" fn sov_as_of_byte(b: u32) {
        super::as_of_byte(b);
    }
    #[no_mangle]
    pub extern "C" fn sov_load_sample() {
        super::load_sample();
    }
    #[no_mangle]
    pub extern "C" fn sov_run(json: u32) -> u32 {
        super::run(json)
    }
    #[no_mangle]
    pub extern "C" fn sov_out_len() -> u32 {
        super::out_len()
    }
    #[no_mangle]
    pub extern "C" fn sov_out_byte(i: u32) -> u32 {
        super::out_byte(i)
    }
    #[no_mangle]
    pub extern "C" fn sov_file_count() -> u32 {
        super::file_count()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]
mod tests {
    use super::*;

    fn send(name: &str, text: &str) {
        for b in name.bytes() {
            name_byte(u32::from(b));
        }
        for chunk in text.as_bytes().chunks(4) {
            let mut packed = [0u8; 4];
            packed[..chunk.len()].copy_from_slice(chunk);
            data_bytes(
                u32::from_le_bytes(packed),
                u32::try_from(chunk.len()).unwrap(),
            );
        }
        file_end();
    }

    fn output() -> String {
        let bytes: Vec<u8> = (0..out_len())
            .map(|i| u8::try_from(out_byte(i)).unwrap())
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn the_integer_interface_gives_exactly_what_the_library_gives() {
        reset();
        load_sample();
        assert_eq!(file_count(), 12);
        for b in "2026-11-23".bytes() {
            as_of_byte(u32::from(b));
        }
        assert_eq!(run(0), 0);
        let via_abi = output();
        let files: Vec<(String, String)> = sov_profiler::synth::maximo_governance(1)
            .iter()
            .map(|t| (format!("{}.tsv", t.name), t.to_tsv()))
            .collect();
        let direct = sov_cli::inventory_from_files(&files, Some("2026-11-23"), false).unwrap();
        assert_eq!(via_abi, direct);
        assert!(via_abi.contains("Enabled users with activity in the last 365 days: 90 of 100"));
        assert_eq!(run(1), 0);
        assert!(output().starts_with("{\"tool\":"));
    }

    #[test]
    fn files_sent_byte_by_byte_with_odd_lengths_and_multibyte_text_survive() {
        reset();
        send("MAXUSER.tsv", "USERID\tSTATUS\nzoë\tACTIVE\nx\tACTIVE\n");
        send(
            "export/LOGINTRACKING.TSV",
            "USERID\tATTEMPTDATE\tATTEMPTRESULT\nzoë\t2026-11-01\tLOGIN\n",
        );
        send("readme.txt", "ignored");
        for b in "2026-11-23".bytes() {
            as_of_byte(u32::from(b));
        }
        assert_eq!(run(0), 0);
        let text = output();
        assert!(text.contains("Users in MAXUSER: 2; enabled: 2"), "{text}");
        assert!(text.contains("last 90 days: 1 of 2"), "{text}");
        assert!(!text.contains("zoë"), "no user identifiers in the report");
    }

    #[test]
    fn errors_come_back_as_messages_not_traps() {
        reset();
        assert_eq!(run(0), 1);
        assert_eq!(output(), "no .tsv files were provided");
        send("T.tsv", "A\tB\n1\n");
        assert_eq!(run(0), 1);
        assert!(output().starts_with("T.tsv:"), "{}", output());
        reset();
        load_sample();
        for b in "2026-02-30".bytes() {
            as_of_byte(u32::from(b));
        }
        assert_eq!(run(0), 1);
        assert!(output().contains("--as-of"));
        assert_eq!(out_byte(u32::MAX), 0);
        assert_eq!(out_byte(out_len()), 0);
    }

    #[test]
    fn reset_forgets_everything() {
        load_sample();
        reset();
        assert_eq!((file_count(), out_len()), (0, 0));
    }
}
