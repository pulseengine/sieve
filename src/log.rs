//! Everything sieve prints may end up in a CI log, and the GitHub runner reads
//! commands out of log lines: `::name::` at the start of a line, and the older
//! `##[name]` anywhere in one. Paths, config text and error messages come from
//! the change under test, so every line goes through here (REQ-042).

use serde_json::Value;

/// One log line's text: printable ASCII except `#` and `%`, anything else as
/// `?`, and no `::` at its start. The JSON output carries the exact value.
pub fn text(s: &str) -> String {
    let line: String = s
        .chars()
        .map(|c| match c {
            '#' | '%' => '?',
            ' '..='~' => c,
            _ => '?',
        })
        .collect();
    if line.trim_start().starts_with("::") {
        return line.replacen("::", "??", 1);
    }
    line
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

/// The panic hook. A crash message can quote its input. A closed stderr is
/// ignored: a second panic in here would abort the process.
pub fn crash(p: &std::panic::PanicHookInfo) {
    use std::io::Write;
    let line = text(&format!("sieve: crashed: {p}"));
    let _ = writeln!(std::io::stderr(), "{line}");
}

#[cfg(test)]
mod tests {
    // rivet: verifies REQ-042
    #[test]
    fn a_line_cannot_start_a_command() {
        for (s, want) in [
            ("::error::x", "??error::x"),
            ("  ::error::x", "  ??error::x"),
            ("\u{a0}\t::error::x", "??::error::x"),
            ("  a ::b::", "  a ::b::"),
            ("x##[error]%\n\u{e9}", "x??[error]???"),
        ] {
            assert_eq!(super::text(s), want);
        }
    }
}
