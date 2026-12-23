//! Everything sieve prints may end up in a CI log, and the GitHub runner reads
//! commands out of log lines: `::name::` at the start of a line, and the older
//! `##[name]` anywhere in one. Paths, config text and error messages come from
//! the change under test, so every line goes through here (REQ-042).

use serde_json::Value;

/// One log line's text: printable ASCII except `#` and `%`, anything else as
/// `?`. The JSON output carries the exact value.
pub fn text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '#' | '%' => '?',
            ' '..='~' => c,
            _ => '?',
        })
        .collect()
}

/// A JSON document for stdout. `##[` can only occur inside a string, where
/// the escape stands for the same character, so parsers read the same value.
pub fn json(v: &Value) -> String {
    serde_json::to_string_pretty(v)
        .unwrap()
        .replace("##[", "#\\u0023[")
}

/// `println!` for one log line.
macro_rules! out {
    ($($a:tt)*) => { println!("{}", crate::log::text(&format!($($a)*))) };
}
/// `eprintln!` for one log line.
macro_rules! err {
    ($($a:tt)*) => { eprintln!("{}", crate::log::text(&format!($($a)*))) };
}
pub(crate) use {err, out};
