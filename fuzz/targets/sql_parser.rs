#![no_main]

use libfuzzer_sys::fuzz_target;
use newerdb_sql::parse_sql;

const MAX_SQL_BYTES: usize = 32 * 1024;

fuzz_target!(|data: &[u8]| {
    // Keep fuzz executions bounded while retaining arbitrary bytes, including
    // truncated and otherwise invalid UTF-8 sequences, in the parser input.
    let bounded = &data[..data.len().min(MAX_SQL_BYTES)];
    let sql = String::from_utf8_lossy(bounded);
    let _ = parse_sql(&sql);
});
