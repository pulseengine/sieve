//! `sieve review` (REQ-039): does a change merge on green, or does it need the
//! owner's review first? The fleet's rules are compiled in (review-rules.toml);
//! a repository can add rules in .github/sieve-review.toml, read at both
//! merge-base and head, but cannot remove one. Every failure gives
//! owner-review, the opposite of classify's direction: here the safe answer
//! is "a person looks".

use serde_json::json;
use std::path::Path;
use std::process::ExitCode;
use toml::Value;

pub const SCHEMA: &str = "sieve.review.v1";
pub const RULES: &str = include_str!("review-rules.toml");
const REPO_FILE: &str = ".github/sieve-review.toml";

#[derive(Debug, Default)]
struct Text {
    files: Vec<String>,
    except: Vec<String>,
    any: Vec<String>,
    all: Vec<String>,
}

#[derive(Debug)]
struct Rule {
    id: String,
    title: String,
    paths: Vec<String>,
    content: Option<Text>,
    added_lines: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub rule: String,
    pub title: String,
    pub path: String,
    pub evidence: Option<String>,
}

/// "dir/" is a prefix, a pattern with "/" a whole-path wildcard, anything
/// else a file-name wildcard at any depth.
fn path_matches(pat: &str, path: &str) -> bool {
    if pat.ends_with('/') {
        path.starts_with(pat)
    } else if pat.contains('/') {
        crate::repo::wildcard(pat, path)
    } else {
        crate::repo::wildcard(pat, crate::repo::basename(path))
    }
}

fn strings(
    t: &toml::map::Map<String, Value>,
    key: &str,
    what: &str,
) -> Result<Vec<String>, String> {
    match t.get(key) {
        None => Ok(vec![]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| format!("{what}.{key}: non-empty strings only"))
            })
            .collect(),
        Some(_) => Err(format!("{what}.{key}: must be an array of strings")),
    }
}

fn keys(t: &toml::map::Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    match t.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(format!("{what}: unknown key `{k}`")),
        None => Ok(()),
    }
}

fn text_rule(v: Option<&Value>, what: &str) -> Result<Option<Text>, String> {
    let Some(v) = v else { return Ok(None) };
    let t = v.as_table().ok_or(format!("{what}: must be a table"))?;
    keys(t, &["files", "except", "any", "all"], what)?;
    let r = Text {
        files: strings(t, "files", what)?,
        except: strings(t, "except", what)?,
        any: strings(t, "any", what)?,
        all: strings(t, "all", what)?,
    };
    if r.files.is_empty() || (r.any.is_empty() && r.all.is_empty()) {
        return Err(format!("{what}: needs files and any or all"));
    }
    Ok(Some(r))
}

fn parse_rules(text: &str) -> Result<Vec<Rule>, String> {
    let doc: toml::map::Map<String, Value> =
        toml::from_str(text).map_err(|e| format!("review rules: {e}"))?;
    keys(&doc, &["schema", "rule"], "review rules")?;
    if doc.get("schema").and_then(Value::as_str) != Some("sieve.review-rules.v1") {
        return Err("review rules: schema must be \"sieve.review-rules.v1\"".into());
    }
    let arr = doc
        .get("rule")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or("review rules: no [[rule]]")?;
    let mut out = vec![];
    for (i, r) in arr.iter().enumerate() {
        let what = format!("rule[{i}]");
        let t = r.as_table().ok_or(format!("{what}: must be a table"))?;
        keys(
            t,
            &["id", "title", "paths", "content", "added_lines"],
            &what,
        )?;
        let s = |k: &str| {
            t.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or(format!("{what}: `{k}` is required"))
        };
        let rule = Rule {
            id: s("id")?,
            title: s("title")?,
            paths: strings(t, "paths", &what)?,
            content: text_rule(t.get("content"), &format!("{what}.content"))?,
            added_lines: text_rule(t.get("added_lines"), &format!("{what}.added_lines"))?,
        };
        if rule.paths.is_empty() && rule.content.is_none() && rule.added_lines.is_none() {
            return Err(format!("{what}: matches nothing"));
        }
        out.push(rule);
    }
    Ok(out)
}

/// The repository's additions, from one version of .github/sieve-review.toml.
fn repo_rules(text: &str, at: &str) -> Result<Vec<Rule>, String> {
    let what = format!("{REPO_FILE} at {at}");
    let doc: toml::map::Map<String, Value> =
        toml::from_str(text).map_err(|e| format!("{what}: {e}"))?;
    keys(&doc, &["all", "owner_paths"], &what)?;
    let mut out = vec![];
    match doc.get("all") {
        None | Some(Value::Boolean(false)) => {}
        Some(Value::Boolean(true)) => out.push(Rule {
            id: "repo:all".into(),
            title: "the whole repository needs owner review (layer or private configuration repo)"
                .into(),
            paths: vec!["*".into()],
            content: None,
            added_lines: None,
        }),
        Some(_) => return Err(format!("{what}: `all` must be true or false")),
    }
    let p = strings(&doc, "owner_paths", &what)?;
    if !p.is_empty() {
        out.push(Rule {
            id: "repo:owner_paths".into(),
            title: format!("listed in {REPO_FILE}"),
            paths: p,
            content: None,
            added_lines: None,
        });
    }
    Ok(out)
}

fn applies(t: &Text, path: &str) -> bool {
    t.files.iter().any(|p| path_matches(p, path)) && !t.except.iter().any(|p| path_matches(p, path))
}

/// Markers match case-insensitively: `rustsec-` and `Cosign` count too.
fn line_hits(t: &Text, line: &str) -> bool {
    let l = line.to_lowercase();
    let has = |m: &String| l.contains(&m.to_lowercase());
    (t.any.is_empty() || t.any.iter().any(has)) && t.all.iter().all(has)
}

fn excerpt(line: &str) -> String {
    let l = line.trim();
    l.chars().take(120).collect()
}

/// A path's text at merge-base and at head, None where absent.
type Pair<'a> = dyn FnMut(&str) -> Result<(Option<String>, Option<String>), String> + 'a;

/// Evaluate `rules` on the changed paths. `pair` yields a path's text at
/// merge-base and at head (None where absent); it is called only for paths a
/// content or added-lines rule applies to.
fn evaluate(rules: &[Rule], changed: &[String], pair: &mut Pair<'_>) -> Result<Vec<Match>, String> {
    let mut out = vec![];
    for path in changed {
        for r in rules {
            let mk = |evidence| Match {
                rule: r.id.clone(),
                title: r.title.clone(),
                path: path.clone(),
                evidence,
            };
            if r.paths.iter().any(|p| path_matches(p, path)) {
                out.push(mk(None));
                continue;
            }
            if let Some(t) = r.content.as_ref().filter(|t| applies(t, path)) {
                let (b, h) = pair(path)?;
                let hit = [h.as_deref(), b.as_deref()]
                    .into_iter()
                    .flatten()
                    .flat_map(str::lines)
                    .find(|l| line_hits(t, l));
                if let Some(l) = hit {
                    out.push(mk(Some(excerpt(l))));
                    continue;
                }
            }
            if let Some(t) = r.added_lines.as_ref().filter(|t| applies(t, path)) {
                let (b, h) = pair(path)?;
                // A line is added when head has more copies of it than the
                // base, so an existing identical line cannot hide a new one.
                let mut left: std::collections::HashMap<&str, usize> = Default::default();
                for l in b.as_deref().unwrap_or("").lines() {
                    *left.entry(l).or_default() += 1;
                }
                let hit = h.as_deref().unwrap_or("").lines().find(|l| {
                    let n = left.entry(l).or_default();
                    if *n > 0 {
                        *n -= 1;
                        false
                    } else {
                        line_hits(t, l)
                    }
                });
                if let Some(l) = hit {
                    out.push(mk(Some(excerpt(l))));
                }
            }
        }
    }
    Ok(out)
}

fn rules_digest() -> String {
    use sha2::{Digest, Sha256};
    crate::repo::hex(&Sha256::digest(RULES.as_bytes()))
}

struct Outcome {
    matches: Vec<Match>,
    error: Option<String>,
}

fn run(root: &Path, base: &str, head: &str) -> Outcome {
    let attempt = || -> Result<Vec<Match>, String> {
        let mut rules = parse_rules(RULES)?;
        // The repository's rules at merge-base and head, and at the base tip:
        // a rule the target branch gained after the pull request branched
        // off still applies to it.
        let (rb, rh) = crate::gitrepo::blob_pair(root, base, head, REPO_FILE)?;
        let (_, rt) = crate::gitrepo::blob_pair(root, base, base, REPO_FILE)?;
        for (t, at) in [(rb, "merge-base"), (rh, "head"), (rt, "base tip")] {
            if let Some(t) = t {
                rules.extend(repo_rules(&t, at)?);
            }
        }
        let changed = crate::gitrepo::diff_names(root, base, head)?;
        // diff_names renders a non-UTF-8 path lossily, and the lossy name
        // finds no blob, so a content rule would silently miss it.
        if let Some(p) = changed.iter().find(|p| p.contains('\u{FFFD}')) {
            return Err(format!(
                "changed path is not UTF-8 (or contains U+FFFD): {p}"
            ));
        }
        let mut pair = |p: &str| crate::gitrepo::blob_pair(root, base, head, p);
        let mut m = evaluate(&rules, &changed, &mut pair)?;
        // the repository file is read at three revisions; report each match once
        let mut seen = std::collections::HashSet::new();
        m.retain(|x| seen.insert((x.rule.clone(), x.path.clone(), x.evidence.clone())));
        Ok(m)
    };
    match attempt() {
        Ok(matches) => Outcome {
            matches,
            error: None,
        },
        Err(e) => Outcome {
            matches: vec![],
            error: Some(e),
        },
    }
}

pub fn cmd(
    root: &Path,
    base: Option<&str>,
    head: Option<&str>,
    format: Option<&str>,
    print_rules: bool,
) -> ExitCode {
    let format = format.unwrap_or("json");
    if !["json", "text"].contains(&format) {
        return crate::usage_error(&format!("unknown --format `{format}`"));
    }
    if print_rules {
        if format == "json" {
            let out = json!({"schema": "sieve.review-rules.v1", "rules_digest": rules_digest(), "rules": RULES});
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        } else {
            print!("{RULES}");
        }
        return ExitCode::SUCCESS;
    }
    let Some(base) = base else {
        return crate::usage_error("review needs --base <sha> (or --print-rules)");
    };
    let head = head.unwrap_or("HEAD");
    let o = run(root, base, head);
    let owner = o.error.is_some() || !o.matches.is_empty();
    let verdict = if owner {
        "owner-review"
    } else {
        "merge-on-green"
    };
    if format == "json" {
        let matches: Vec<_> = o
            .matches
            .iter()
            .map(|m| json!({"rule": m.rule, "title": m.title, "path": m.path, "evidence": m.evidence}))
            .collect();
        let out = json!({
            "schema": SCHEMA,
            "verdict": verdict,
            "base": base,
            "head": head,
            "rules_digest": rules_digest(),
            "matches": matches,
            "error": o.error,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        println!("{verdict}");
        if let Some(e) = &o.error {
            println!("  error (fails closed): {e}");
        }
        for m in &o.matches {
            match &m.evidence {
                Some(ev) => println!("  {} {}: {} ({ev})", m.rule, m.title, m.path),
                None => println!("  {} {}: {}", m.rule, m.title, m.path),
            }
        }
    }
    eprintln!("sieve: review {verdict}");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compiled_rules_parse_and_cover_every_class() {
        let r = parse_rules(RULES).unwrap();
        let ids: Vec<_> = r.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["R0", "R1", "R2", "R3", "R6", "R7"]);
    }

    #[test]
    fn pattern_kinds() {
        assert!(path_matches(
            ".github/workflows/",
            ".github/workflows/ci.yml"
        ));
        assert!(!path_matches(".github/workflows/", ".github/workflows"));
        assert!(path_matches("CODEOWNERS", "docs/CODEOWNERS"));
        assert!(path_matches(
            "scripts/release-*",
            "scripts/release-check.sh"
        ));
        assert!(!path_matches(
            "scripts/release-*",
            "x/scripts/release-check.sh"
        ));
        assert!(path_matches("*.md", "docs/plan.md"));
    }

    #[test]
    fn a_malformed_rule_file_is_an_error() {
        assert!(parse_rules("schema = \"sieve.review-rules.v1\"\n").is_err());
        assert!(
            parse_rules("schema = \"x\"\n[[rule]]\nid=\"a\"\ntitle=\"t\"\npaths=[\"a\"]\n")
                .is_err()
        );
        assert!(parse_rules(
            "schema = \"sieve.review-rules.v1\"\n[[rule]]\nid=\"a\"\ntitle=\"t\"\npaths=[\"a\"]\nextra=1\n"
        )
        .is_err());
        assert!(repo_rules("all = \"yes\"\n", "head").is_err());
        assert!(repo_rules("remove = [\"R1\"]\n", "head").is_err());
    }
}
