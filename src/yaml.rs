//! The one way sieve reads YAML. rivet-yaml's parser calls itself once per
//! nesting level, and its own limit runs after that and misses flow lists and
//! aliases, so a file nested deep enough overflows the stack. That aborts
//! sieve with no verdict, so the depth is checked first (REQ-043).

use rivet_yaml::cst::{self, SyntaxKind as K, SyntaxNode};

/// Far above any real file and below what overflows: about 10 000 levels
/// natively and 2 000 in the WASI component (v0.5.0, 2026-12-23).
const MAX: usize = 500;

pub fn value(text: &str) -> Result<rivet_yaml::Value, String> {
    check(text)?;
    rivet_yaml::from_str(text).map_err(|e| e.to_string())
}

/// The configuration, read into the type `sieve.toml` is read into.
pub fn config(text: &str) -> Result<toml::Value, String> {
    check(text)?;
    rivet_yaml::from_str(text).map_err(|e| e.to_string())
}

fn check(text: &str) -> Result<(), String> {
    if too_deep(text) {
        return Err(format!("nested too deep, more than {MAX} levels"));
    }
    Ok(())
}

/// Whether the parser could recurse past `MAX`. It may count too much, for
/// example brackets in a script, never too little.
fn too_deep(text: &str) -> bool {
    // The parser drops a byte order mark before it splits the text up.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let tokens = cst::lex(text);
    let mut open = vec![];
    // The parser's column: bytes since the last `\n`, not since a lone `\r`.
    let mut column = 0;
    let mut line_start = true;
    let mut aliases = false;
    for t in &tokens {
        match t.kind {
            K::LBracket | K::LBrace => open.push(t.kind),
            // A bracket of the other kind closes nothing.
            K::RBracket => drop(open.pop_if(|k| *k == K::LBracket)),
            K::RBrace => drop(open.pop_if(|k| *k == K::LBrace)),
            K::Alias => aliases = true,
            _ => {}
        }
        // A nested block starts a line or follows a `- `, further right than
        // the block around it, so its column bounds the block depth.
        let block = t.kind == K::Dash || (line_start && t.kind != K::Whitespace);
        if open.len() > MAX || (block && column > MAX) {
            return true;
        }
        match t.kind {
            K::Newline => line_start = true,
            K::Whitespace => {}
            _ => line_start = false,
        }
        column = match t.text.rfind('\n') {
            Some(i) => t.text.len() - i - 1,
            None => column + t.text.len(),
        };
    }
    aliases && expanded_depth(text) > MAX
}

/// An upper bound on the depth once aliases are copied in: a chain of aliases
/// passes each anchor at most once, so it adds at most every anchor's height.
/// Only for text whose own depth is already known to be safe to parse.
fn expanded_depth(text: &str) -> usize {
    let root = SyntaxNode::new_root(cst::parse(text).0);
    let level = |n: &SyntaxNode| {
        n.ancestors()
            .filter(|a| matches!(a.kind(), K::Mapping | K::Sequence | K::FlowSequence))
            .count()
    };
    let height = |n: &SyntaxNode| n.descendants().map(|d| level(&d)).max().unwrap_or(0);
    let anchors = root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| t.kind() == K::Anchor)
        .filter_map(|t| t.parent());
    let mut total = height(&root);
    for a in anchors {
        // A list's anchor names an item of the list, so the list's own level
        // is counted as well.
        total += height(&a) + 1 - level(&a);
        if total > MAX {
            break;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(n: usize) -> String {
        format!("x: {}{}\n", "[".repeat(n), "]".repeat(n))
    }

    // rivet: verifies REQ-043
    #[test]
    fn the_limit_is_exact_for_brackets_and_columns() {
        assert!(!too_deep(&nested(MAX)));
        assert!(too_deep(&nested(MAX + 1)));
        // With a byte order mark the first bracket would read as plain text.
        assert!(too_deep(&format!("\u{feff}{}", "[".repeat(MAX + 1))));
        let at = |c: usize| format!("x:\n{}a: 1\n", " ".repeat(c));
        assert!(!too_deep(&at(MAX)));
        assert!(too_deep(&at(MAX + 1)));
    }

    // rivet: verifies REQ-043
    #[test]
    fn text_that_does_not_nest_is_not_counted() {
        // Siblings, quoted brackets, a long line, and anchors used often.
        let many = "a: [1, {b: 2}]\n".repeat(2000);
        let quoted = format!("a: \"{}\"\n", "[".repeat(2000));
        let long = format!("a: {} x\n", "word ".repeat(2000));
        let mut anchors = String::from("a: &a {b: [1]}\n");
        anchors += &"c: *a\n".repeat(2000);
        for t in [&many, &quoted, &long, &anchors] {
            assert!(!too_deep(t), "{t:.40}");
        }
    }
}
