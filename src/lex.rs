//! A small Rust lexer: strips comments and collects string literal contents.
//! String and char literals stay intact in the output, so a `//` inside a
//! string is not a comment and a `'"'` char literal opens no string.

pub struct Lexed {
    /// The source without comments. String and char literals are kept; a raw
    /// string is written as an ordinary one with the same value.
    pub code: String,
    /// The raw contents of every string literal (escapes not processed).
    pub literals: Vec<String>,
    /// The byte range of each string literal's contents within `code`.
    pub spans: Vec<(usize, usize)>,
    /// Every literal closed before the end of the text. When one did not, the
    /// lexer may be out of step with the source, and no span is trusted.
    pub clean: bool,
}

impl Lexed {
    /// Whether byte offset `pos` of `code` lies inside a string literal. False
    /// for every offset when the lex was not clean, so a caller that skips
    /// matches inside literals fails closed on a lexer desync.
    pub fn in_literal(&self, pos: usize) -> bool {
        let i = self.spans.partition_point(|&(_, e)| e <= pos);
        self.clean && self.spans.get(i).is_some_and(|&(s, _)| s <= pos)
    }
}

pub fn lex(src: &str) -> Lexed {
    let b = src.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut lits = Vec::new();
    let mut spans = Vec::new();
    let mut clean = true;
    let mut i = 0;
    // rustc drops a first line `#!...`; `#![` begins an attribute
    if src.starts_with("#!") && !src[2..].trim_start().starts_with('[') {
        i = src.find('\n').unwrap_or(n);
    }
    while i < n {
        let c = b[i];
        if b[i..].starts_with(b"//") {
            i = match src[i..].find('\n') {
                Some(j) => i + j,
                None => n,
            };
        } else if b[i..].starts_with(b"/*") {
            out.push(' '); // `mod/**/a` is two words
            let mut depth = 1;
            i += 2;
            while i < n && depth > 0 {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else if c == b'r' && raw_open(b, i).is_some() && raw_start(b, i) {
            let hashes = raw_open(b, i).unwrap();
            let body = i + 2 + hashes;
            let mut close = String::from("\"");
            close.push_str(&"#".repeat(hashes));
            let (lit_end, end) = match src[body..].find(&close) {
                Some(j) => (body + j, body + j + close.len()),
                None => {
                    clean = false;
                    (n, n)
                }
            };
            // written as an ordinary literal, so every scan reads both forms
            let lit = src[body..lit_end]
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            out.push('"');
            spans.push((out.len(), out.len() + lit.len()));
            out.push_str(&lit);
            out.push('"');
            lits.push(lit);
            i = end;
        } else if c == b'"' {
            let mut j = i + 1;
            while j < n && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            if j >= n {
                clean = false;
            }
            let j = j.min(n);
            spans.push((out.len() + 1, out.len() + 1 + (j - (i + 1))));
            lits.push(src[i + 1..j].to_string());
            out.push_str(&src[i..(j + 1).min(n)]);
            i = j + 1;
        } else if c == b'\'' {
            if let Some(len) = char_lit(b, i) {
                // a bracket or quote as a character opens and closes nothing
                let lit = &src[i..i + len];
                if lit.contains(['{', '}', '(', ')', '[', ']', '"']) {
                    out.push_str("'_'");
                } else {
                    out.push_str(lit);
                }
                i += len;
            } else {
                // a lifetime or label (`'a`, `'_`) is not a literal; any other
                // quote this lexer cannot classify puts it out of step
                if !b
                    .get(i + 1)
                    .is_some_and(|&x| x == b'_' || x.is_ascii_alphabetic())
                {
                    clean = false;
                }
                out.push('\'');
                i += 1;
            }
        } else {
            // copy one UTF-8 character
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Lexed {
        code: out,
        literals: lits,
        spans,
        clean,
    }
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// A raw string opens at `r` when the `r` starts a token, or follows a `b`
/// or `c` prefix that does (`br"..."`, `cr#"..."#`).
fn raw_start(b: &[u8], i: usize) -> bool {
    let starts = |k: usize| k == 0 || !is_ident(b[k - 1]);
    starts(i) || (i > 0 && matches!(b[i - 1], b'b' | b'c') && starts(i - 1))
}

/// At `r`, a raw string opener `r#*"`: the number of hashes.
fn raw_open(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() && b[j] == b'#' && j - i <= 255 {
        j += 1;
    }
    (j < b.len() && b[j] == b'"').then(|| j - i - 1)
}

/// A char literal at i: `'x'` (one UTF-8 character of any width), `'\n'`,
/// `'\x7f'` or `'\u{..}'`. Its byte length; None for a lifetime or label.
/// Every form must be recognised: an unrecognised char leaves its closing
/// quote free to pair with the next one (`['é','"']`), and the `"` it then
/// exposes opens a string that is not there.
fn char_lit(b: &[u8], i: usize) -> Option<usize> {
    let close = |j: usize| (j < b.len() && b[j] == b'\'').then_some(j + 1 - i);
    match *b.get(i + 1)? {
        b'\'' | b'\n' => None,
        b'\\' => match *b.get(i + 2)? {
            b'x' => close(i + 5),
            b'u' if b.get(i + 3) == Some(&b'{') => {
                // underscores make the escape any length: scan to `}`, stopping
                // at a quote or a line end
                let end = (i + 4..b.len())
                    .take_while(|&j| b[j] != b'\'' && b[j] != b'\n')
                    .find(|&j| b[j] == b'}')?;
                close(end + 1)
            }
            _ => close(i + 3),
        },
        c => {
            let len = match c {
                0x00..=0x7f => 1,
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                _ => 4,
            };
            close(i + 1 + len)
        }
    }
}

/// A literal's value: its raw contents with the escapes processed.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let code = match it.next() {
            Some('n') => Some(0x0a),
            Some('t') => Some(0x09),
            Some('r') => Some(0x0d),
            Some('0') => Some(0),
            Some('x') => {
                let hex: String = it.by_ref().take(2).collect();
                u32::from_str_radix(&hex, 16).ok()
            }
            Some('u') if it.peek() == Some(&'{') => {
                let hex: String = it.by_ref().skip(1).take_while(|&c| c != '}').collect();
                u32::from_str_radix(&hex.replace('_', ""), 16).ok()
            }
            // a backslash at the end of a line joins it with the next text
            Some('\n') => {
                while it.next_if(|c| c.is_whitespace()).is_some() {}
                None
            }
            Some(o) => {
                out.push(o);
                None
            }
            None => None,
        };
        out.extend(code.and_then(char::from_u32));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_go_strings_stay() {
        let l = lex("a // x \"no\"\n/* b /* c */ */ \"s // t\" '\"' r#\"q\"#");
        assert_eq!(l.literals, vec!["s // t", "q"]);
        assert!(!l.code.contains("no"));
        assert!(l.code.contains("\"s // t\""));
    }

    #[test]
    fn prefixed_raw_strings_and_wide_chars_stay_in_step() {
        let l = lex(r##"br"\" cr#"\"# '\u{22}' 'é' '\x22' ['é','"'] "y" '"'"##);
        assert_eq!(l.literals, vec!["\\\\", "\\\\", "y"]);
        assert_eq!(unescape(&l.literals[0]), "\\");
        assert!(l.clean);
        assert!(!lex("let s = \"no end").clean);
        // a quote that is neither a char nor a lifetime or label
        assert!(!lex("let q = '\\u{22';").clean);
        assert!(lex("fn f<'a>(x: &'a str) -> 'static { '_l: loop {} }").clean);
        // each char form closes at its own quote, never pairing with the next
        for c in [
            r"'\x41'",
            r"'\u{1F600}'",
            r"'\u{0_0_0_0_0_0_2_2}'",
            "'é'",
            "'€'",
            "'😀'",
            r"'\n'",
        ] {
            let l = lex(&format!(r#"[{c},'"'] "y" '"'"#));
            assert_eq!(l.literals, vec!["y"], "{c}");
        }
    }

    #[test]
    fn a_literal_has_the_value_the_compiler_gives_it() {
        let l = lex(r##"r#"a"b\c"# "d\u{2e}\x2e\"\\" "e\
              f""##);
        let v: Vec<String> = l.literals.iter().map(|x| unescape(x)).collect();
        assert_eq!(v, vec!["a\"b\\c", "d..\"\\", "ef"]);
        for (s, e) in &l.spans {
            assert!(l.in_literal(*s) && !l.in_literal(*e));
        }
        assert!(!lex("r\"\u{e9}").clean); // cut inside a raw string
    }

    #[test]
    fn lifetimes_are_not_chars() {
        let l = lex("fn f<'a>(x: &'a str) { \"lit\" }");
        assert_eq!(l.literals, vec!["lit"]);
    }
}
