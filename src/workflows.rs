//! `sieve check-workflows`: assert every required status check will actually
//! be produced on every pull request, and can be skipped only through the
//! classifier. Exit 0 pass, 1 a gate failed, 2 usage, 3 refused.
//!
//! A required context that never reports leaves a PR BLOCKED on a check that
//! will never arrive; a required job skipped by anything but the classifier
//! reports "skipped", which branch protection counts as passing.
//!
//!  (a) trigger state: the workflow hosting each required context triggers on
//!      `pull_request` with no `paths`/`paths-ignore` KEY (an empty one parses
//!      as null: ambiguous, and that is the point), no branch restriction that
//!      excludes main, no `types:` dropping a default activity, and also on
//!      `merge_group` (the queue waits on its own run).
//!  (b) a required job is skipped only by the classifier: its `if:` is absent
//!      or exactly
//!        !cancelled() && (needs.<C>.result != 'success' || needs.<C>.outputs.<o> != 'false')
//!      with <C> the job that runs `sieve classify ... --format github-output`,
//!      wired exactly, and <o> one of the outputs the HAND-MAINTAINED
//!      `[workflows.job_outputs]` map of sieve.toml gives that job; plus the
//!      hardening listed at `job_skip_state`.
//!  (c) the classifier fails OPEN: sieve's own classification, in process, on
//!      push, no base, an undiffable base and an empty diff selects every
//!      class, and on merge_group too unless `[merge_group] classify = true`
//!      (REQ-041; the check-graph `fail-open` control).
//!
//! What this does NOT prove: that `[workflows.job_outputs]` maps each job to
//! the output that really covers its inputs, or that the classes' input sets
//! are complete. That map is HAND-MAINTAINED; the false-skip controls test
//! its content. Nor does it read the real branch protection (needs admin
//! rights): that direction is reported as UNGUARDED.

use crate::config::Config;
use regex::Regex;
use rivet_yaml::Value as Yaml;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const DEFAULT_WORKFLOWS: &str = ".github/workflows";
const DEFAULT_REQUIRED: &str = ".github/required-contexts.txt";
/// A pull_request event fires on these activity types unless `types:` overrides it.
const DEFAULT_PR_TYPES: &[&str] = &["opened", "synchronize", "reopened"];
/// Read by the classifier; a workflow or job that sets one overrides the event.
const CLASSIFIER_ENV_KEYS: &[&str] = &[
    "EVENT_NAME",
    "BASE_SHA",
    "GATE_PROBE_FILES",
    "GITHUB_EVENT_NAME",
];
const CLASSIFIER_ENV: &[(&str, &str)] = &[
    ("EVENT_NAME", "${{ github.event_name }}"),
    ("BASE_SHA", "${{ github.event.pull_request.base.sha }}"),
];
/// REQ-041: the BASE_SHA a classifier step may use when merge_group.classify is on.
const MERGE_GROUP_BASE: &str =
    "${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha }}";

// ---------------------------------------------------------------- YAML access

fn key_is(k: &Yaml, name: &str) -> bool {
    matches!(k, Yaml::String(s) if s == name)
}

fn get<'a>(y: &'a Yaml, name: &str) -> Option<&'a Yaml> {
    match y {
        Yaml::Mapping(h) => h.iter().find(|(k, _)| key_is(k, name)).map(|(_, v)| v),
        _ => None,
    }
}

fn has(y: &Yaml, name: &str) -> bool {
    get(y, name).is_some()
}

/// `x.get(k)` where a null counts as absent (Python's `is not None`).
fn get_nn<'a>(y: &'a Yaml, name: &str) -> Option<&'a Yaml> {
    get(y, name).filter(|v| !matches!(v, Yaml::Null))
}

fn entries(y: Option<&Yaml>) -> Vec<(String, &Yaml)> {
    match y {
        Some(Yaml::Mapping(h)) => h.iter().map(|(k, v)| (py_str(k), v)).collect(),
        _ => vec![],
    }
}

fn list(y: Option<&Yaml>) -> Vec<&Yaml> {
    match y {
        Some(Yaml::Sequence(a)) => a.iter().collect(),
        _ => vec![],
    }
}

/// Python `str()` of a scalar, close enough for messages and regex tests.
fn py_str(y: &Yaml) -> String {
    match y {
        Yaml::String(s) => s.clone(),
        Yaml::Number(n) => n.to_string(),
        Yaml::Bool(true) => "True".into(),
        Yaml::Bool(false) => "False".into(),
        Yaml::Null => "None".into(),
        other => format!("{other:?}"),
    }
}

/// Every string anywhere under `y`, newline-joined (Python `json.dumps` search).
fn flatten(y: &Yaml, out: &mut String) {
    match y {
        Yaml::Sequence(a) => a.iter().for_each(|v| flatten(v, out)),
        Yaml::Mapping(h) => h.iter().for_each(|(k, v)| {
            flatten(k, out);
            flatten(v, out);
        }),
        other => {
            out.push_str(&py_str(other));
            out.push('\n');
        }
    }
}

fn truthy(y: &Yaml) -> bool {
    match y {
        Yaml::Null | Yaml::Bool(false) => false,
        Yaml::Number(n) => n.as_f64() != Some(0.0),
        Yaml::String(s) => !s.is_empty(),
        Yaml::Sequence(a) => !a.is_empty(),
        Yaml::Mapping(h) => !h.is_empty(),
        _ => true,
    }
}

/// The string members of a YAML scalar-or-list (a scalar is a one-element list).
fn members(y: &Yaml) -> Vec<String> {
    match y {
        Yaml::Sequence(a) => a.iter().map(py_str).collect(),
        other => vec![py_str(other)],
    }
}

fn show(y: &Yaml) -> String {
    members(y).join(", ")
}

// ------------------------------------------------------------- (a) triggers

type Problem = (&'static str, String);

/// Why (or whether) this workflow reports on every PR against main and in the
/// merge queue. `None` is fine.
fn trigger_state(wf: &Yaml) -> Option<Problem> {
    // YAML 1.1 parsers read the key `on` as boolean true; 1.2 ones as "on".
    let on = match wf {
        Yaml::Mapping(h) => h
            .iter()
            .find(|(k, _)| matches!(k, Yaml::Bool(true)))
            .map(|(_, v)| v),
        _ => None,
    }
    .or_else(|| get(wf, "on"));
    let no_mg = || {
        Some((
            "no-merge-group",
            "no merge_group trigger -- never reports in the merge queue".to_string(),
        ))
    };
    match on {
        Some(Yaml::String(s)) => {
            if s == "pull_request" {
                no_mg()
            } else {
                Some(("no-pr", format!("only `on: {s}`")))
            }
        }
        Some(Yaml::Sequence(a)) => {
            let names: Vec<String> = a.iter().map(py_str).collect();
            if !names.iter().any(|n| n == "pull_request") {
                Some(("no-pr", "no pull_request trigger".into()))
            } else if !names.iter().any(|n| n == "merge_group") {
                no_mg()
            } else {
                None
            }
        }
        Some(on @ Yaml::Mapping(_)) => {
            // sieve#25: a `paths:` on any trigger (push included) leaves the
            // full runs on main incomplete; the pull_request case is detailed below.
            if let Yaml::Mapping(h) = on {
                for (ev, spec) in h {
                    let ev = py_str(ev);
                    if ev == "pull_request" {
                        continue;
                    }
                    for k in ["paths", "paths-ignore"] {
                        if get(spec, k).is_some() {
                            return Some(("paths-filter", format!("`{ev}: {k}:` present")));
                        }
                    }
                }
            }
            let Some(pr) = get(on, "pull_request") else {
                return Some(("no-pr", "no pull_request trigger".into()));
            };
            // A bare `pull_request:` fires on everything; it still needs the queue trigger.
            if !matches!(pr, Yaml::Null) {
                if !matches!(pr, Yaml::Mapping(_)) {
                    return Some(("no-pr", format!("unparseable pull_request: {pr:?}")));
                }
                // Presence of the KEY is what matters, not its value (gale#340).
                for k in ["paths", "paths-ignore"] {
                    if let Some(v) = get(pr, k) {
                        let mut detail = format!("`{k}:` present");
                        match v {
                            Yaml::Null => detail.push_str(
                                " with no entries (parses as null -- ambiguous, and that is the point)",
                            ),
                            Yaml::Sequence(a) => detail.push_str(&format!(" ({} pattern(s))", a.len())),
                            _ => {}
                        }
                        return Some(("paths-filter", detail));
                    }
                }
                if let Some(b) = get_nn(pr, "branches") {
                    // patterns apply in order: a later `!...` can take main out again
                    let b_ = members(b);
                    let kept = b_.iter().rposition(|m| m == "main").is_some_and(|i| {
                        // `!release/**` names no branch that main could be
                        !b_[i..].iter().any(|m| {
                            m.strip_prefix('!').is_some_and(|x| {
                                let fixed = x.split(['*', '?', '[', '+', '(']).next();
                                x == "main"
                                    || (fixed != Some(x) && "main".starts_with(fixed.unwrap_or("")))
                            })
                        })
                    });
                    if !kept {
                        return Some((
                            "branch-mismatch",
                            format!("branches=[{}] excludes main", show(b)),
                        ));
                    }
                }
                if let Some(b) = get(pr, "branches-ignore").filter(|b| truthy(b)) {
                    return Some(("branch-mismatch", format!("branches-ignore=[{}]", show(b))));
                }
                if let Some(t) = get_nn(pr, "types") {
                    let have = members(t);
                    let missing: Vec<&str> = DEFAULT_PR_TYPES
                        .iter()
                        .copied()
                        .filter(|d| !have.iter().any(|h| h == d))
                        .collect();
                    if !missing.is_empty() {
                        return Some((
                            "types-restricted",
                            format!("types=[{}] drops {missing:?}", show(t)),
                        ));
                    }
                }
            }
            // The queue runs required checks on `merge_group`, whose only filter
            // is `types:` and whose only activity type is checks_requested.
            let Some(mg) = get(on, "merge_group") else {
                return no_mg();
            };
            if let Some(t) = get_nn(mg, "types") {
                if !members(t).iter().any(|m| m == "checks_requested") {
                    return Some((
                        "no-merge-group",
                        format!("merge_group types=[{}] drops checks_requested", show(t)),
                    ));
                }
            }
            None
        }
        _ => Some(("no-pr", "unparseable `on:`".into())),
    }
}

// ---------------------------------------------------------------- the index

struct Wf {
    file: String,
    doc: Yaml,
    state: Option<Problem>,
}

struct Hit {
    wf: usize,
    jid: String,
}

fn job_name(job: &Yaml, jid: &str) -> String {
    match get(job, "name") {
        Some(n) if truthy(n) => py_str(n),
        _ => jid.to_string(),
    }
}

/// sieve#74: an axis written `${{ <cond> && fromJSON('[..]') || fromJSON('[..]') }}`
/// with two literal lists of strings. Only the values in both lists are
/// returned: those rows run whichever way the condition goes, so a required
/// context named from them is produced on every event. Any other expression,
/// a non-string element or an empty intersection gives None (fails closed).
fn conditional_axis(s: &str) -> Option<Vec<Yaml>> {
    let re = Regex::new(
        r"^\$\{\{\s*(.+?)\s*&&\s*fromJSON\('(\[[^']*\])'\)\s*\|\|\s*fromJSON\('(\[[^']*\])'\)\s*\}\}$",
    )
    .unwrap();
    let c = re.captures(s.trim())?;
    if c[1].contains("||") || c[1].contains("fromJSON") {
        return None; // a top-level || changes what the expression yields
    }
    let list = |j: &str| -> Option<Vec<String>> {
        let v: Vec<serde_json::Value> = serde_json::from_str(j).ok()?;
        v.into_iter()
            .map(|x| x.as_str().map(String::from))
            .collect()
    };
    let (a, b) = (list(&c[2])?, list(&c[3])?);
    let both: Vec<Yaml> = a
        .into_iter()
        .filter(|x| b.contains(x))
        .map(Yaml::String)
        .collect();
    (!both.is_empty()).then_some(both)
}

/// sieve#30: the check names a job produces. A `name:` with
/// `${{ matrix.<key> }}` expands once per matrix row, rows built as GitHub
/// does: the cartesian product of the list-valued keys, each `include` entry
/// added to every row whose original values it does not overwrite (or, if
/// none, as a row of its own), rows matching an `exclude` entry dropped. A
/// key a row lacks renders empty. A name with any other expression, or a
/// matrix computed from an expression, is returned as written (and stays
/// unmapped, which fails closed).
fn matrix_names(job: &Yaml, jid: &str) -> Vec<String> {
    let name = job_name(job, jid);
    let key_re = Regex::new(r"\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}").unwrap();
    if key_re.replace_all(&name, "").contains("${{") {
        return vec![name];
    }
    if !key_re.is_match(&name) {
        // GitHub appends the row to a name that does not use it: `Test (linux)`
        return match matrix_rows(job) {
            Some(rows) => {
                let mut v = vec![name.clone()];
                v.extend(rows.iter().map(|r| {
                    let vals: Vec<&str> = r.iter().map(|(_, x)| x.as_str()).collect();
                    format!("{name} ({})", vals.join(", "))
                }));
                v
            }
            None => vec![name],
        };
    }
    let Some(rows) = matrix_rows(job) else {
        return vec![name];
    };
    rows.iter()
        .map(|r| {
            key_re
                .replace_all(&name, |c: &regex::Captures| {
                    r.iter()
                        .find(|(k, _)| *k == c[1])
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                })
                .into_owned()
        })
        .collect()
}

/// The most rows sieve builds; GitHub refuses a matrix of more than 256 jobs,
/// but counts after `exclude:`.
const MAX_ROWS: usize = 4096;

/// A matrix value as GitHub writes it into a job name.
fn cell(v: &Yaml) -> String {
    match v {
        Yaml::Bool(b) => b.to_string(),
        v => py_str(v),
    }
}

/// A matrix's rows in key order, or `None` when there is no matrix, it is
/// computed from an expression, is empty or is larger than [`MAX_ROWS`].
fn matrix_rows(job: &Yaml) -> Option<Vec<Vec<(String, String)>>> {
    let Some(Yaml::Mapping(m)) = get(job, "strategy").and_then(|s| get(s, "matrix")) else {
        return None;
    };
    let set = |r: &mut Vec<(String, String)>, k: &str, v: String| match r
        .iter_mut()
        .find(|(x, _)| x == k)
    {
        Some(e) => e.1 = v,
        None => r.push((k.to_string(), v)),
    };
    let at = |r: &[(String, String)], k: &str| -> Option<String> {
        r.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone())
    };
    // the cartesian product of the list-valued keys
    let mut rows: Vec<Vec<(String, String)>> = vec![vec![]];
    let mut originals: BTreeSet<String> = BTreeSet::new();
    for (k, v) in m {
        let k = py_str(k);
        if k == "include" || k == "exclude" {
            continue;
        }
        let computed;
        let vals = match v {
            Yaml::Sequence(vals) => vals,
            Yaml::String(s) => {
                computed = conditional_axis(s)?; // None: computed from an expression
                &computed
            }
            _ => return None,
        };
        originals.insert(k.clone());
        if rows.len().saturating_mul(vals.len()) > MAX_ROWS {
            return None;
        }
        let mut next = Vec::new();
        for r in &rows {
            for x in vals {
                let mut r = r.clone();
                set(&mut r, &k, cell(x));
                next.push(r);
            }
        }
        rows = next;
    }
    let entry = |e: &Yaml| -> Vec<(String, String)> {
        entries(Some(e))
            .into_iter()
            .map(|(k, v)| (k, cell(v)))
            .collect()
    };
    if let Some(Yaml::Sequence(ex)) = get(&Yaml::Mapping(m.clone()), "exclude") {
        for e in ex.iter().map(entry) {
            rows.retain(|r| !e.iter().all(|(k, v)| at(r, k).as_ref() == Some(v)));
        }
    }
    let includes: Vec<Vec<(String, String)>> = match get(&Yaml::Mapping(m.clone()), "include") {
        Some(Yaml::Sequence(inc)) => inc.iter().map(entry).collect(),
        _ => vec![],
    };
    if originals.is_empty() {
        // only `include:`: each entry is a row
        rows = includes;
    } else {
        let base = rows.len();
        for e in includes {
            let mut added = false;
            for r in rows.iter_mut().take(base) {
                let overwrites = e
                    .iter()
                    .any(|(k, v)| originals.contains(k) && at(r, k).is_some_and(|x| x != *v));
                if !overwrites {
                    for (k, v) in &e {
                        set(r, k, v.clone());
                    }
                    added = true;
                }
            }
            if !added {
                rows.push(e);
            }
        }
    }
    (!rows.is_empty()).then_some(rows)
}

/// An if: that keeps a job (or step) running: exactly always() or !cancelled(),
/// optionally inside one `${{ }}` wrapper.
fn unconditional_if(cond: &Yaml) -> bool {
    let raw = py_str(cond);
    let mut c = raw.trim();
    if let Some(inner) = c.strip_prefix("${{").and_then(|x| x.strip_suffix("}}")) {
        c = inner.trim();
    }
    c == "always()" || c == "!cancelled()"
}

/// `a['b']` written as `a.b`, the other form of the same expression.
fn dotted(e: &str) -> String {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"\s*\[\s*['"]([A-Za-z0-9_-]+)['"]\s*\]"#).unwrap())
        .replace_all(e, ".$1")
        .into_owned()
}

/// Whether a step after `i` reads that step's outcome or conclusion.
fn outcome_read_later(steps: &[&Yaml], i: usize) -> bool {
    get_nn(steps[i], "id").is_some_and(|sid| {
        let mut later = String::new();
        steps[i + 1..].iter().for_each(|s| flatten(s, &mut later));
        Regex::new(&format!(
            r"steps\.{}\.(outcome|conclusion)",
            regex::escape(&py_str(sid))
        ))
        .unwrap()
        .is_match(&later)
    })
}

/// The classes `[workflows.job_outputs]` gives a job; a matrix name
/// (`Test (${{ matrix.label }})`) maps under its base name too.
fn mapped_classes<'a>(cfg: &'a Config, name: &str) -> Option<&'a Vec<String>> {
    let base = Regex::new(r"\s*\(.*\)\s*$").unwrap().replace(name, "");
    let map = &cfg.workflows.job_outputs;
    map.get(name).or_else(|| map.get(base.as_ref()))
}

/// A step `if:` that reads an `env` value sieve cannot vouch for. Only a
/// literal in the step's own `env:` counts: one of the job or the workflow can
/// be replaced by an earlier step through $GITHUB_ENV.
fn env_condition_problem(cond: &str, step: &Yaml) -> bool {
    // `env.NAME`, `env['NAME']`, or any other use (`env.*`, `toJSON(env)`)
    let read = Regex::new(r"(?i)\benv\b\s*(?:\.\s*([A-Za-z0-9_-]+)|\[\s*'([^']*)'\s*\])?").unwrap();
    // text in quotes is not a reference, a quoted index is
    let quoted = Regex::new(r"(\[\s*'[^']*'\s*\])|'(?:[^']|'')*'").unwrap();
    let cond = quoted.replace_all(cond, |c: &regex::Captures| {
        c.get(1)
            .map_or("''".to_string(), |m| m.as_str().to_string())
    });
    let own = entries(get(step, "env"));
    let bad = read.captures_iter(&cond).any(|c| {
        let Some(k) = c.get(1).or(c.get(2)) else {
            return true;
        };
        !own.iter()
            .any(|(n, v)| n.eq_ignore_ascii_case(k.as_str()) && !py_str(v).contains("${{"))
    });
    bad
}

/// Why a never-skip job could be skipped or emptied, if it could (REQ-028).
fn never_skip_problem(
    root: &Path,
    doc: &Yaml,
    state: &Option<Problem>,
    jobs: Option<&Yaml>,
    jid: &str,
    job: &Yaml,
) -> Option<(String, String)> {
    if let Some((code, detail)) = state {
        return Some((format!("never-skip-trigger-{code}"), detail.clone()));
    }
    if get(job, "uses").is_some() {
        return Some((
            "never-skip-reusable".into(),
            "a guard job calls a reusable workflow; its callee is not checked".into(),
        ));
    }
    if let Some(c) = get(job, "if") {
        if !unconditional_if(c) {
            return Some((
                "never-skip-if".into(),
                format!(
                    "a guard job must not be skippable; its if: is `{}`",
                    py_str(c)
                ),
            ));
        }
    }
    if get(job, "continue-on-error").is_some_and(truthy) {
        return Some((
            "never-skip-continue-on-error".into(),
            "a guard job must not swallow its own failure".into(),
        ));
    }
    if let Some(st) = get(job, "strategy") {
        let bad = |why: &str| Some(("never-skip-matrix".to_string(), why.to_string()));
        if !matches!(st, Yaml::Mapping(_)) {
            return bad("strategy is not a literal mapping");
        }
        if let Some(m) = get(st, "matrix") {
            if !matches!(m, Yaml::Mapping(_)) {
                return bad("the matrix is an expression, not a literal");
            }
            let mut combos = false;
            for (k, v) in entries(Some(m)) {
                match k.as_str() {
                    // an exclude can remove every combination: fail closed
                    "exclude" => return bad("a guard job's matrix must not use exclude"),
                    "include" => match v {
                        Yaml::Sequence(a) => combos |= !a.is_empty(),
                        _ => return bad("matrix include is not a literal list"),
                    },
                    _ => match v {
                        Yaml::Sequence(a) if !a.is_empty() => combos = true,
                        _ => {
                            return bad(&format!(
                                "matrix axis `{k}` is not a non-empty literal list"
                            ))
                        }
                    },
                }
            }
            if !combos {
                return bad("the matrix has no combination");
            }
        }
    }
    let steps = yaml_steps(job, root);
    let steps: Vec<&Yaml> = steps.iter().collect();
    if steps.is_empty() {
        return Some((
            "never-skip-no-steps".into(),
            "a guard job without steps checks nothing".into(),
        ));
    }
    let ignored = Regex::new(r"\|\|\s*(true|:|exit\s+0)\s*;?\s*$").unwrap();
    for (i, st) in steps.iter().enumerate() {
        // one command whose failure is thrown away
        let run = run_of(st);
        if run.trim().lines().count() == 1 && ignored.is_match(run.trim()) {
            return Some((
                "never-skip-ignored".into(),
                format!(
                    "a step of a guard job ignores its failure: `{}`",
                    run.trim()
                ),
            ));
        }
        if let Some(s) = blind_shell(st, &[job, doc]) {
            return Some(("never-skip-shell".into(), s));
        }
        if get(st, "continue-on-error").is_some_and(truthy) && !outcome_read_later(&steps, i) {
            return Some((
                "never-skip-continue-on-error".into(),
                "a step of a guard job swallows its failure and no later step reads its outcome"
                    .into(),
            ));
        }
        if let Some(c) = get(st, "if") {
            if !unconditional_if(c) {
                return Some((
                    "never-skip-step-if".into(),
                    format!("a step of a guard job has if: `{}`", py_str(c)),
                ));
            }
        }
    }
    // every job it needs, transitively, must exist and be unconditional
    let mut seen = BTreeSet::new();
    let mut todo: Vec<String> = get(job, "needs").map(members).unwrap_or_default();
    // A failed need skips a job whose if: is the implicit success(), so a
    // guard job with needs must itself be always() or !cancelled().
    if !todo.is_empty() && !get(job, "if").is_some_and(unconditional_if) {
        return Some((
            "never-skip-needs".into(),
            "a guard job with needs: must have if: always() or !cancelled(); otherwise a failed need skips it".into(),
        ));
    }
    while let Some(n) = todo.pop() {
        if n == jid || !seen.insert(n.clone()) {
            continue;
        }
        let Some(nj) = jobs.and_then(|j| get(j, &n)) else {
            return Some((
                "never-skip-needs".into(),
                format!("needs `{n}`, which no job in this workflow defines"),
            ));
        };
        if get(nj, "if").is_some_and(|c| !unconditional_if(c)) {
            return Some(("never-skip-needs".into(), format!("needs `{n}` (directly or through another need), which has its own if: and can be skipped; the skip would propagate")));
        }
        todo.extend(get(nj, "needs").map(members).unwrap_or_default());
    }
    None
}

/// What one command of a gated job builds.
#[derive(Clone, Debug, PartialEq)]
enum Builds {
    /// `-p X`
    Package(String),
    /// a manifest, relative to the directory the command runs in
    Manifest(String),
    /// the package of the directory it runs in, or the workspace around it
    Here,
    /// sieve does not read the command: it may build any package
    Anything,
}

#[derive(Clone)]
struct CargoBuild {
    file: String,
    jid: String,
    job: String,
    classes: Vec<String>,
    builds: Builds,
    /// repository-relative working directory of the command ("" = root), or
    /// `None` when it is not written as a plain path
    wd: Option<String>,
    /// the command as written
    text: String,
}

/// What a command that starts with the word `cargo`, `cross` or `cargo-<x>`
/// builds; empty when it compiles no package of the repository. Every word
/// must be one sieve knows, otherwise the answer is [`Builds::Anything`].
fn command_builds(cmd: &str) -> Vec<Builds> {
    const NOTHING: &[&str] = &[
        "add",
        "audit",
        "binstall",
        "clean",
        "deny",
        "fetch",
        "fmt",
        "generate-lockfile",
        "help",
        "info",
        "init",
        "locate-project",
        "login",
        "logout",
        "metadata",
        "new",
        "owner",
        "pkgid",
        "remove",
        "rm",
        "search",
        "tree",
        "uninstall",
        "update",
        "vendor",
        "version",
        "vet",
        "yank",
    ];
    const FLAG: &[&str] = &[
        "--release",
        "-r",
        "--locked",
        "--offline",
        "--frozen",
        "--all-targets",
        "--all-features",
        "--no-default-features",
        "--lib",
        "--bins",
        "--tests",
        "--examples",
        "--benches",
        "--doc",
        "--no-run",
        "--no-fail-fast",
        "--verbose",
        "-v",
        "-vv",
        "--quiet",
        "-q",
        "--keep-going",
        "--no-deps",
        "--document-private-items",
        "--force",
        "-f",
        "--lcov",
        "--html",
        "--json",
        "--no-report",
        "--no-clean",
        "--summary-only",
        "--branch",
    ];
    const VALUE: &[&str] = &[
        "--features",
        "-F",
        "--target",
        "--profile",
        "--bin",
        "--test",
        "--example",
        "--bench",
        "--jobs",
        "-j",
        "--color",
        "--message-format",
        "--target-dir",
        "--output-path",
        "--root",
        "--version",
        "--partition",
        "--retries",
        "--test-threads",
        "-E",
    ];
    let words = shell_words(cmd);
    let mut it = words.iter().map(String::as_str).peekable();
    let Some(tool) = it.next() else { return vec![] };
    if tool == "rustc"
        && words[1..]
            .iter()
            .all(|w| w.starts_with('+') || w.starts_with('-') && w.to_lowercase().contains('v'))
    {
        return vec![]; // `rustc -vV`, `rustc --version`
    }
    if tool != "cargo" {
        // cross, cargo-nextest, ...: another program, with rules of its own
        return vec![Builds::Anything];
    }
    while let Some(w) = it.next_if(|w| w.starts_with(['+', '-']) && *w != "--version") {
        if ["--config", "-Z", "-C", "--color"].contains(&w) {
            it.next(); // takes a value
        }
        if w.starts_with("--config") || w.starts_with("-C") {
            return vec![Builds::Anything]; // other sources, another directory
        }
    }
    let Some(sub) = it.next() else { return vec![] };
    if NOTHING.contains(&sub) || ["--version", "-V", "--help", "-h", "--list"].contains(&sub) {
        return vec![];
    }
    if !CARGO_BUILD.contains(&sub) || cmd.contains(['$', '`', '\\', '*']) {
        return vec![Builds::Anything];
    }
    if ["nextest", "miri", "kani"].contains(&sub) {
        it.next_if(|w| ["run", "list", "test", "setup"].contains(w));
    }
    let (mut out, mut names) = (vec![], 0);
    while let Some(w) = it.next() {
        let (key, joined) = match w.split_once('=') {
            Some((k, v)) if k.starts_with('-') => (k, Some(v)),
            _ if w.starts_with("-p") && w.len() > 2 => ("-p", Some(&w[2..])),
            _ => (w, None),
        };
        let mut value = || joined.or_else(|| it.next()).map(str::to_string);
        match key {
            "--" => break,
            "-p" | "--package" => out.extend(value().map(Builds::Package)),
            "--manifest-path" => out.extend(value().map(Builds::Manifest)),
            "--path" if sub == "install" => {
                out.extend(value().map(|d| Builds::Manifest(format!("{d}/Cargo.toml"))));
            }
            k if VALUE.contains(&k) => {
                value();
            }
            k if FLAG.contains(&k) => {}
            // the output goes somewhere else: `> f`, `2>&1`, `2> f`
            k if k
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .starts_with('>') =>
            {
                if k.ends_with('>') {
                    it.next();
                }
            }
            // `cargo test NAME`, `cargo install NAME`
            k if !k.starts_with('-') && ["test", "t", "bench", "install"].contains(&sub) => {
                names += 1;
            }
            _ => return vec![Builds::Anything],
        }
    }
    match (out.is_empty(), sub == "install" && names > 0) {
        // a crate of the registry
        (true, true) => vec![],
        (true, false) => vec![Builds::Here],
        _ => out,
    }
}

/// The words of a command; blanks in quotes do not end one.
fn shell_words(cmd: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote) = (vec![], None::<String>, None);
    for c in cmd.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                cur.get_or_insert_default();
            }
            None if c.is_whitespace() => out.extend(cur.take()),
            _ => cur.get_or_insert_default().push(c),
        }
    }
    out.extend(cur);
    out
}

/// The subcommands of cargo that build.
const CARGO_BUILD: &[&str] = &[
    "build", "b", "check", "c", "test", "t", "run", "r", "bench", "clippy", "doc", "d", "rustc",
    "rustdoc", "nextest", "llvm-cov", "install", "miri", "kani",
];

const MAX_SCRIPT: usize = 64 * 1024;
const MAX_COMMANDS: usize = 200;

/// Stands for a character of a comment in [`shell_code`].
const COMMENT: char = '\u{1}';

/// `run` with every character that only stands in quotes or after a backslash
/// replaced by a blank, and every one of a comment by [`COMMENT`], at the same
/// byte positions.
fn shell_code(run: &str) -> String {
    let (mut out, mut quote, mut skip, mut comment) = (String::new(), None, false, false);
    let mut last = '\n';
    for c in run.chars() {
        let mut keep = false;
        if comment && c != '\n' {
        } else if skip {
            skip = false;
        } else if c == '\\' && quote != Some('\'') {
            skip = true;
        } else if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '#' && (last.is_whitespace() || last == ';') {
            comment = true;
        } else {
            comment = false;
            keep = true;
        }
        if keep || c == '\n' {
            out.push(c);
        } else {
            let blank = if comment { COMMENT } else { ' ' };
            out.extend(std::iter::repeat_n(blank, c.len_utf8()));
        }
        last = c;
    }
    out
}

/// The cargo commands of a script, each with the directory it runs in: the
/// step's, changed by each `cd` before it. A `( .. )` has a directory of its
/// own. `None` when it cannot be read as a path of the repository.
fn commands_in(run: &str, wd: &str) -> Vec<(String, Option<String>)> {
    if run.len() > MAX_SCRIPT {
        return vec![("a script of more than 64 KiB".into(), None)];
    }
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    // the command words may stand in quotes, so they are looked up in `run`
    let re = RE.get_or_init(|| {
        Regex::new(
            r#"(?m)(?:^|[;&|({)]|\b(?:then|do|else|if|elif|while|until|command|builtin|time)\b|!)[ \t]*(?P<cd>cd|pushd|popd)\b|(?:^|[\s;&|({"'/`=])(?P<cargo>(?i:cargo|cross|rustc|kani|wasm-pack|maturin)(?:-[a-z0-9-]+)?(?:\.exe)?|\$\{?CARGO\b\}?)["']?(?:[ \t]|$)|(?:^|[;&|({]|\b(?:then|do|else|if|elif|while|until)\b|!)[ \t]*(?:[A-Za-z_][A-Za-z0-9_]*=[^\s;&|]*[ \t]+)*["']?(?P<any>\$\{\{[^}]*\}\}|\$[A-Za-z_][A-Za-z0-9_]*|\$\{[^}]*\})["']?(?:[ \t]|$)|(?P<paren>[()])"#,
        )
        .unwrap()
    });
    let place = |dir: &Option<String>, word: &str| -> Option<String> {
        let top = [
            "$GITHUB_WORKSPACE",
            "${GITHUB_WORKSPACE}",
            "${{ github.workspace }}",
        ];
        let (base, word) = match top.iter().find_map(|v| word.strip_prefix(v)) {
            Some(rest) => ("", rest.trim_start_matches('/')),
            None => (dir.as_deref()?, word),
        };
        let plain = !word.starts_with(['/', '~', '-']) && !word.contains(['$', '`', '*', '\\']);
        plain.then(|| crate::repo::norm(base, word)).flatten()
    };
    static MOVED: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let moved = MOVED.get_or_init(|| {
        Regex::new(r"(?i)\s(-w|-C|--workdir|--directory|--chdir)\b|\b(set-location|chdir)\b")
            .unwrap()
    });
    static QUOTED_CD: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let quoted_cd = QUOTED_CD.get_or_init(|| Regex::new(r"\b(cd|pushd)\b").unwrap());
    let code = shell_code(run);
    // the rest of the command that starts at `from`
    let rest = |from: usize| -> &str {
        let b = code.as_bytes();
        let end = (from..b.len())
            .find(|&i| match b[i] {
                b'\n' | b';' | b'|' | b')' | 1 => true,
                // `2>&1` is one word, `a & b` two commands
                b'&' => i == 0 || b[i - 1] != b'>',
                _ => false,
            })
            .unwrap_or(b.len());
        &run[from..end]
    };
    // in a loop or a function a `cd` also moves the commands above it
    static REPEATED: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let repeated = REPEATED
        .get_or_init(|| Regex::new(r"\bdo\b|(\bdone\b)|(\bfunction\b|\(\s*\)\s*\{)").unwrap());
    let repeated = |before: &str| {
        let (mut open, mut function) = (0i32, false);
        for c in repeated.captures_iter(before) {
            function |= c.get(2).is_some();
            open += if c.get(1).is_some() { -1 } else { 1 };
        }
        function || open > 0
    };
    let mut roams = false;
    let mut dir = place(&Some(String::new()), wd);
    let (mut stack, mut outer, mut out) = (Vec::new(), Vec::new(), Vec::new());
    let mut at = 0;
    while let Some(c) = re.captures_at(run, at) {
        // each command may look at the whole script again
        if out.len() >= MAX_COMMANDS {
            return vec![("a script of more than 200 commands".into(), None)];
        }
        at = c.get(0).unwrap().end();
        if let Some(p) = c.name("paren") {
            match &code[p.range()] {
                "(" => outer.push(dir.clone()),
                ")" => dir = outer.pop().unwrap_or(dir),
                _ => {}
            }
        } else if let Some(m) = c.name("cargo") {
            // in a comment there is no command; in quotes there may be one
            if code[m.range()].starts_with(COMMENT) {
                continue;
            }
            let quoted = code[m.range()].trim().is_empty();
            let text = rest(m.start());
            at = if quoted {
                m.end()
            } else {
                m.start() + text.len()
            };
            // a directory given in front of it, or a `cd` in the same quotes
            let line = run[..m.start()].rfind('\n').map_or(0, |i| i + 1);
            let elsewhere = moved.is_match(&run[line..m.start()])
                || quoted && quoted_cd.is_match(&run[..m.start()]);
            let place = dir.clone().filter(|_| !elsewhere);
            out.push((text.trim().to_string(), place));
        } else if let Some(m) = c.name("any") {
            // the command itself is a variable or an expression
            let line = code[..m.start()].rfind('\n').map_or(0, |i| i + 1);
            let test = code[line..m.start()].rfind("[[") > code[line..m.start()].rfind("]]");
            // `$SUDO apt-get ..`: the word after it is no command of cargo
            let next = shell_words(rest(m.end()))
                .into_iter()
                .next()
                .unwrap_or_default();
            let other = next.starts_with(|c: char| c.is_ascii_alphabetic())
                && !CARGO_BUILD.contains(&next.as_str());
            if !code[m.range()].contains(COMMENT) && !test && !other {
                out.push((rest(m.start()).trim().to_string(), None));
            }
        } else if let Some(m) = c.name("cd") {
            // the `(` or `{` in front of it was part of this match
            if code[c.get(0).unwrap().range()].starts_with('(') {
                outer.push(dir.clone());
            } else if code[c.get(0).unwrap().range()].starts_with(')') {
                dir = outer.pop().unwrap_or(dir);
            }
            at = m.end();
            roams |= outer.is_empty() && repeated(&code[..m.start()]);
            if code[m.range()].trim_matches([' ', COMMENT]).is_empty() {
                continue; // text in quotes or in a comment
            }
            match m.as_str() {
                "pushd" => stack.push(dir.clone()),
                "popd" => {
                    dir = stack.pop().flatten();
                    continue;
                }
                _ => {}
            }
            let words = rest(m.end()).replace(['"', '\''], "");
            let mut words = words
                .split_whitespace()
                .filter(|w| !["--", "-P", "-L"].contains(w));
            dir = match (words.next(), words.next()) {
                (Some(w), None) => place(&dir, w),
                _ => None, // `cd` alone goes home; anything else is not read
            };
        }
    }
    if roams {
        out.iter_mut().for_each(|(_, d)| *d = None);
    }
    out
}

/// Why a workflow is larger than GitHub runs or sieve reads in reasonable time.
fn too_large(doc: &Yaml) -> Option<String> {
    for (jid, job) in entries(get(doc, "jobs")) {
        let matrix = get(job, "strategy").and_then(|s| get(s, "matrix"));
        let mut rows = 1usize;
        for (k, v) in entries(matrix) {
            let n = list(Some(v)).len().max(1);
            rows = if ["include", "exclude"].contains(&k.as_str()) {
                rows.max(n)
            } else {
                rows.saturating_mul(n)
            };
        }
        if rows > 256 {
            return Some(format!("{jid}: a matrix of more than 256 rows"));
        }
        let steps = list(get(job, "steps"));
        if steps.len() > 1000 {
            return Some(format!("{jid}: more than 1000 steps"));
        }
        if steps.iter().any(|s| run_of(s).len() > MAX_SCRIPT) {
            return Some(format!("{jid}: a script of more than 64 KiB"));
        }
    }
    None
}

/// A step of a job, or of a composite action of the repository that it uses.
struct Step {
    yaml: Yaml,
    /// The job's `defaults.run` do not reach into an action.
    in_action: bool,
    /// It uses a local action sieve cannot read, so anything may run.
    unread: bool,
}

/// The steps of a job, those of the repository's own composite actions
/// included.
fn all_steps(job: &Yaml, root: &Path) -> Vec<Step> {
    let step = |yaml: &Yaml, in_action| Step {
        yaml: yaml.clone(),
        in_action,
        unread: false,
    };
    let mut out = vec![];
    let mut seen = BTreeSet::new();
    let mut todo: Vec<Step> = list(get(job, "steps"))
        .into_iter()
        .rev()
        .map(|s| step(s, false))
        .collect();
    let repo = crate::repo::Repo {
        root: root.to_path_buf(),
        git: false,
        commit: None,
        names: None,
    };
    while let Some(mut st) = todo.pop() {
        let uses = get(&st.yaml, "uses").map(py_str).unwrap_or_default();
        if let Some(dir) = uses.trim().strip_prefix("./") {
            if seen.insert(dir.to_string()) {
                let action = ["action.yml", "action.yaml"]
                    .iter()
                    .find_map(|f| {
                        repo.read(&format!("{}/{f}", dir.trim_end_matches('/')))
                            .ok()
                    })
                    .and_then(|t| crate::yaml::value(&t).ok());
                match action.as_ref().and_then(|a| get(a, "runs")) {
                    Some(runs) if get(runs, "steps").is_some() => {
                        todo.extend(
                            list(get(runs, "steps"))
                                .into_iter()
                                .rev()
                                .map(|s| step(s, true)),
                        );
                    }
                    // a JavaScript or Docker action: a program of its own
                    _ => st.unread = true,
                }
            }
        }
        out.push(st);
    }
    out
}

/// The steps of [`all_steps`], as written.
fn yaml_steps(job: &Yaml, root: &Path) -> Vec<Yaml> {
    // `if: steps.cache.outputs.cache-hit != 'true'` on a set-up step of an action
    let hit = Regex::new(
        r"^\s*(\$\{\{)?\s*steps\.[A-Za-z0-9_-]+\.outputs\.cache-hit\s*[!=]=\s*'true'\s*(\}\})?\s*$",
    )
    .unwrap();
    all_steps(job, root)
        .into_iter()
        .filter(|s| {
            let cond = get(&s.yaml, "if").map(py_str).unwrap_or_default();
            !(s.in_action && hit.is_match(&cond) && commands_in(&run_of(&s.yaml), "").is_empty())
        })
        .map(|s| s.yaml)
        .collect()
}

/// Why the shell of a step does not run its script or hides its failure. A
/// name without `{0}` is one GitHub runs with the usual flags.
fn blind_shell(st: &Yaml, defaults: &[&Yaml]) -> Option<String> {
    let run = run_of(st);
    let shell = get_nn(st, "shell").map(py_str).or_else(|| {
        defaults.iter().find_map(|y| {
            let d = get(y, "defaults").and_then(|d| get(d, "run"));
            d.and_then(|r| get_nn(r, "shell")).map(py_str)
        })
    })?;
    if run.is_empty() || !shell.contains("{0}") {
        return None;
    }
    let known = Regex::new(
        r"\b(bash|sh|zsh|dash|pwsh|powershell|python[0-9.]*|perl|node|ruby|cmd|nu|msys2)\b",
    )
    .unwrap();
    let posix = Regex::new(r"\b(ba|z|da)?sh\b").unwrap();
    let stops = Regex::new(r"\s-[A-Za-z]*e[A-Za-z]*\b|\berrexit\b").unwrap();
    let dry = Regex::new(r"\s-[a-z]*n[a-z]*\s|\bnoexec\b").unwrap();
    let bad = !known.is_match(&shell)
        || dry.is_match(&shell)
        || posix.is_match(&shell) && !stops.is_match(&shell) && !run.contains("set -e");
    bad.then(|| format!("`shell: {shell}` does not run the script, or goes on after a failure"))
}

/// A note for each step of a mapped or guard job that can never run, or runs
/// only for some events or matrix rows. Not a failure: often it is meant so.
fn never_run(wfs: &[Wf], cfg: &Config) -> Vec<String> {
    let mut out = vec![];
    for wf in wfs {
        for (jid, job) in entries(get(&wf.doc, "jobs")) {
            let name = job_name(job, &jid);
            let guard = &cfg.workflows.never_skip_jobs;
            if mapped_classes(cfg, &name).is_none()
                && !guard.contains(&name)
                && !guard.contains(&jid)
            {
                continue;
            }
            for (i, st) in list(get(job, "steps")).iter().enumerate() {
                let c = get(st, "if").map(py_str).unwrap_or_default().to_lowercase();
                let c = c
                    .trim()
                    .trim_start_matches("${{")
                    .trim_end_matches("}}")
                    .trim();
                // a condition of the event can leave the step out of every pull request
                let event = c.contains("github.") || c.contains("matrix.") || c.contains("inputs.");
                let never = ["false", "0", "''", "null"].contains(&c);
                if never || event {
                    let what = if never { "never runs" } else { "may not run" };
                    let label = get_nn(st, "name")
                        .map(py_str)
                        .unwrap_or_else(|| i.to_string());
                    out.push(format!(
                        "    {what:<14} {name}: step {label} has `if: {c}`  [{}]",
                        wf.file
                    ));
                }
            }
        }
    }
    out
}

/// The names `[alias]` of the repository's cargo configuration defines.
fn cargo_aliases(root: &Path) -> BTreeSet<String> {
    let repo = crate::repo::Repo {
        root: root.to_path_buf(),
        git: false,
        commit: None,
        names: None,
    };
    [".cargo/config.toml", ".cargo/config"]
        .iter()
        .filter_map(|f| repo.read(f).ok()?.parse::<toml::Table>().ok())
        .filter_map(|t| t.get("alias")?.as_table().cloned())
        .flat_map(|t| t.into_iter().map(|(k, _)| k))
        .collect()
}

fn cargo_builds(wfs: &[Wf], cfg: &Config, root: &Path) -> Vec<CargoBuild> {
    let aliases = cargo_aliases(root);
    let mut out: Vec<CargoBuild> = vec![];
    let mut seen = BTreeSet::new();
    for wf in wfs {
        for (jid, job) in entries(get(&wf.doc, "jobs")) {
            let name = job_name(job, &jid);
            // What can skip the job is what its `if:` reads; the map may list
            // more. An `if:` of another form fails gate (b).
            let read = get(job, "if").and_then(|c| parse_gate_if(&py_str(c)).ok());
            let classes = match (mapped_classes(cfg, &name), read) {
                (_, Some((_, outs))) => outs,
                (Some(m), None) => m.clone(),
                (None, None) => continue, // ungated: it always runs
            };
            let job_wd = [job, &wf.doc].into_iter().find_map(|y| {
                get(y, "defaults")
                    .and_then(|d| get(d, "run"))
                    .and_then(|r| get(r, "working-directory"))
                    .map(py_str)
            });
            let mut steps = all_steps(job, root);
            if has(job, "uses") {
                // a called workflow has jobs of its own
                steps.push(Step {
                    yaml: job.clone(),
                    in_action: true,
                    unread: true,
                });
            }
            for step in &steps {
                let st = &step.yaml;
                // a backslash at the end of a line continues the command
                let run = run_of(st).replace("\\\r\n", " ").replace("\\\n", " ");
                let wd = get(st, "working-directory")
                    .map(py_str)
                    .or_else(|| job_wd.clone().filter(|_| !step.in_action))
                    .unwrap_or_default();
                let mut found = commands_in(&run, &wd);
                let uses = get(st, "uses").map(py_str).unwrap_or_default();
                if !uses.is_empty() {
                    // an action that is given a command to run
                    for (_, v) in entries(get(st, "with")) {
                        let v = py_str(v);
                        let given = commands_in(&v, "").into_iter();
                        // a tool named alone, as in `tool: cargo-nextest`, is not run
                        let run = |t: &str| !t.starts_with('$') && t.contains(char::is_whitespace);
                        found.extend(given.filter(|(t, _)| run(t)));
                    }
                }
                if step.unread || uses.starts_with("actions-rs/cargo@") {
                    found.push((format!("uses: {uses}"), None));
                }
                for (text, dir) in found {
                    let aliased = shell_words(&text)
                        .iter()
                        .skip(1)
                        .any(|w| aliases.contains(w));
                    let builds = if aliased {
                        vec![Builds::Anything]
                    } else {
                        command_builds(&text)
                    };
                    for builds in builds {
                        // the same command again says nothing new
                        if seen.insert((
                            wf.file.clone(),
                            jid.clone(),
                            format!("{builds:?}"),
                            dir.clone(),
                        )) {
                            out.push(CargoBuild {
                                file: wf.file.clone(),
                                jid: jid.clone(),
                                job: name.clone(),
                                classes: classes.clone(),
                                builds,
                                wd: dir.clone(),
                                text: text.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

/// The claims sieve's graph gives a class whose only Cargo root is `manifest`:
/// what `cargo build|test|run -p` of that package reads.
fn built_closure(
    repo: &crate::repo::Repo,
    cfg: &Config,
    manifest: &str,
) -> Result<Vec<String>, String> {
    let mut one = cfg.clone();
    one.classes = vec![crate::config::Class {
        name: "__built__".into(),
        cargo: vec![manifest.to_string()],
        ..Default::default()
    }];
    let g = crate::graph::derive(repo, &one).map_err(|e| e.message)?;
    let cg = g.get("__built__").ok_or("no closure derived")?;
    if let Some(u) = cg.unresolved.first() {
        return Err(format!("unresolved input {u}"));
    }
    Ok(cg.claims.keys().cloned().collect())
}

fn cross_class_check(r: &mut Report, builds: &[CargoBuild], root: &Path, cfg: &Config) {
    let repo = crate::repo::Repo {
        root: root.to_path_buf(),
        git: root.join(".git").exists(),
        commit: None,
        names: None,
    };
    let tracked = match repo.tracked() {
        Ok(t) => t,
        Err(e) => return r.refuse("d", format!("cross-class check cannot list files: {e}")),
    };
    // package name -> manifest, from the repository's own Cargo.toml files
    let mut packages: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in tracked
        .iter()
        .filter(|f| crate::repo::basename(f) == "Cargo.toml")
    {
        let Ok(text) = repo.read(f) else { continue };
        let Ok(v) = toml::from_str::<toml::Value>(&text) else {
            continue;
        };
        if let Some(n) = v
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
        {
            packages.entry(n.to_string()).or_default().push(f.clone());
        }
    }
    let graph = match crate::graph::derive(&repo, cfg) {
        Ok(g) => g,
        Err(e) => {
            return r.refuse(
                "d",
                format!("cross-class check cannot derive the graph: {}", e.message),
            )
        }
    };
    let every: Vec<String> = tracked
        .iter()
        .filter(|f| crate::repo::basename(f) == "Cargo.toml")
        .cloned()
        .collect();
    let mut closures: BTreeMap<String, Result<Vec<String>, String>> = BTreeMap::new();
    for b in builds {
        r.n += 1;
        let ctx = format!("cross-class {}", b.job);
        let what = &b.text;
        // a directory that is not there is made by the job: not a path to check
        let wd = b.wd.clone().filter(|d| d.is_empty() || repo.is_dir(d));
        let unread = |r: &mut Report| {
            r.fail("d", &ctx, &b.file, &b.jid, "cross-class-not-literal",
                format!("`{what}`: sieve cannot read which package it builds, so it may be any, and a class of this job skips some; write the command with `-p <name>` and plain words"));
        };
        let manifests: Vec<String> = match (&b.builds, &wd) {
            (Builds::Package(p), _) => {
                // `-p name@1.2.3` / `-p name:1.2.3` name a version of the same package
                let name = p.split(['@', ':']).next().unwrap_or(p);
                match packages.get(name) {
                    Some(m) => m.clone(),
                    None => {
                        r.fail(
                            "d",
                            &ctx,
                            &b.file,
                            &b.jid,
                            "cross-class-unresolved",
                            format!("`{what}`: no tracked Cargo.toml names package `{name}`"),
                        );
                        continue;
                    }
                }
            }
            (Builds::Manifest(m), Some(d)) => match crate::repo::norm(d, m) {
                Some(p) => vec![p],
                None => {
                    r.fail(
                        "d",
                        &ctx,
                        &b.file,
                        &b.jid,
                        "cross-class-unresolved",
                        format!("`{what}` leaves the repository"),
                    );
                    continue;
                }
            },
            (Builds::Here, Some(d)) => {
                // cargo takes the nearest manifest upward
                let mut d = d.clone();
                while !d.is_empty() && !repo.is_file(&format!("{d}/Cargo.toml")) {
                    d = crate::repo::dirname(&d).to_string();
                }
                crate::repo::norm(&d, "Cargo.toml")
                    .filter(|m| repo.is_file(m))
                    .into_iter()
                    .collect()
            }
            (Builds::Anything, _) | (_, None) => every.clone(),
        };
        // The job is skipped only for a path that every class it reads leaves
        // out: listed in its `not_read` (or inert) and not claimed. What the
        // command builds is the package's full Cargo closure as sieve derives
        // it for a root (all targets, dev-dependencies, path deps, literal
        // reads), not just its manifest.
        let skipped = |p: &str| {
            let under = |l: &String| {
                crate::graph::claimed(p, std::iter::once(l))
                    || (p.ends_with('/') && l.starts_with(p))
            };
            let inert = cfg.inert_files.iter().chain(&cfg.inert_prefixes).any(under);
            b.classes.iter().all(|c| {
                let claims = graph.get(c).is_some_and(|g| g.claims_path(p));
                let listed = cfg
                    .classes
                    .iter()
                    .any(|k| &k.name == c && k.not_read.iter().any(under));
                !claims && (listed || inert)
            })
        };
        let mut lost: Vec<String> = vec![];
        let mut failed_closure = None;
        for m in &manifests {
            let c = closures
                .entry(m.clone())
                .or_insert_with(|| built_closure(&repo, cfg, m));
            match c {
                Ok(claims) => lost.extend(claims.iter().filter(|c| skipped(c)).cloned()),
                Err(e) => {
                    lost.extend(Some(m.clone()).filter(|m| skipped(m)));
                    failed_closure = Some(format!("{m}: {e}"));
                }
            }
        }
        if b.builds == Builds::Anything || wd.is_none() && !matches!(b.builds, Builds::Package(_)) {
            if !lost.is_empty() {
                unread(r);
            }
        } else if let Some(e) = failed_closure {
            r.fail(
                "d",
                &ctx,
                &b.file,
                &b.jid,
                "cross-class-unresolved",
                format!("`{what}`: the closure it builds cannot be derived ({e})"),
            );
        } else if lost.is_empty() {
            r.text.push(format!(
                "    claims         {} builds {what}  [{}]",
                b.job, b.file
            ));
        } else {
            lost.sort();
            lost.dedup();
            let shown: Vec<&String> = lost.iter().take(5).collect();
            r.fail("d", &ctx, &b.file, &b.jid, "cross-class-build",
                format!("runs `{what}` but its classes {:?} do not claim {} input(s) it builds and list them in not_read or [inert], e.g. {shown:?}; a change there would skip this job", b.classes, lost.len()));
        }
    }
}

// --------------------------------------------------- (b) skip only via sieve

fn needs_result() -> Regex {
    Regex::new(r"^needs\.([A-Za-z0-9_-]+)\.result\s*!=\s*'success'$").unwrap()
}
fn atom() -> Regex {
    Regex::new(r"^needs\.([A-Za-z0-9_-]+)\.outputs\.([A-Za-z0-9_-]+)\s*!=\s*'false'$").unwrap()
}
fn mentions_classifier(run: &str) -> bool {
    Regex::new(r"\bsieve\s+classify\b").unwrap().is_match(run)
}

fn run_of(st: &Yaml) -> String {
    get_nn(st, "run").map(py_str).unwrap_or_default()
}

/// {job id -> (classifier step, output names wired to that step)} for every
/// job with a step that mentions the classifier (exactness is checked apart).
fn classifier_jobs(wf: &Yaml) -> BTreeMap<String, (&Yaml, BTreeSet<String>)> {
    let mut out = BTreeMap::new();
    for (jid, job) in entries(get(wf, "jobs")) {
        for st in list(get(job, "steps")) {
            if !mentions_classifier(&run_of(st)) {
                continue;
            }
            let sid = get_nn(st, "id").map(py_str);
            let mut outs = BTreeSet::new();
            for (k, v) in entries(get(job, "outputs")) {
                if let Some(sid) = &sid {
                    let re = Regex::new(&format!(
                        r"^\$\{{\{{\s*steps\.{}\.outputs\.{}\s*\}}\}}$",
                        regex::escape(sid),
                        regex::escape(&k)
                    ))
                    .unwrap();
                    if re.is_match(py_str(v).trim()) {
                        outs.insert(k);
                    }
                }
            }
            out.insert(jid.clone(), (st, outs));
        }
    }
    out
}

/// Whether `run:` is exactly `sieve classify --config <this config> --base
/// "$BASE_SHA" --event "$EVENT_NAME" --format github-output`, optionally with
/// `--record <path>` (sieve#25, see [record_path_ok]); flags in any order, the
/// program optionally given as a path ending in `sieve`.
fn run_problem(run: &str, cfg_path: &str) -> Option<String> {
    let want = format!(
        "sieve classify --config {cfg_path} --base \"$BASE_SHA\" --event \"$EVENT_NAME\" --format github-output"
    );
    let bad = || {
        Some(format!(
            "`run:` is {:?}, not exactly {want:?} (optionally with --record $RUNNER_TEMP/<file>)",
            run.trim()
        ))
    };
    let run = run.trim();
    // Chaining, redirection, substitution, continuation and single quotes
    // cannot survive the token match below: each glues onto a token or adds an
    // unknown one, and only the exact flag values are accepted.
    if run.is_empty() {
        return bad();
    }
    let mut toks: Vec<String> = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_tok = false;
    for ch in run.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                in_tok = true;
            }
            c if c.is_whitespace() && !quoted => {
                if in_tok {
                    toks.push(std::mem::take(&mut cur));
                    in_tok = false;
                }
            }
            c => {
                cur.push(c);
                in_tok = true;
            }
        }
    }
    if quoted {
        return bad();
    }
    if in_tok {
        toks.push(cur);
    }
    let prog_ok = toks.first().is_some_and(|p| {
        p.rsplit('/').next() == Some("sieve")
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
    });
    if !prog_ok || toks.get(1).map(String::as_str) != Some("classify") {
        return bad();
    }
    let norm = |p: &str| p.strip_prefix("./").unwrap_or(p).to_string();
    let (mut config, mut base, mut event, mut format, mut record) = (None, None, None, None, None);
    let mut i = 2;
    while i < toks.len() {
        let (flag, val) = (toks[i].as_str(), toks.get(i + 1));
        let slot = match flag {
            "--config" => &mut config,
            "--base" => &mut base,
            "--event" => &mut event,
            "--format" => &mut format,
            "--record" => &mut record,
            _ => return bad(),
        };
        let Some(v) = val else { return bad() };
        if slot.replace(v.clone()).is_some() {
            return bad();
        }
        i += 2;
    }
    let base_ok = matches!(base.as_deref(), Some("$BASE_SHA" | "${BASE_SHA}"));
    let event_ok = matches!(event.as_deref(), Some("$EVENT_NAME" | "${EVENT_NAME}"));
    let config_ok = config.as_deref().map(norm).as_deref() == Some(cfg_path);
    if base_ok
        && event_ok
        && config_ok
        && format.as_deref() == Some("github-output")
        && record.as_deref().is_none_or(record_path_ok)
    {
        None
    } else {
        bad()
    }
}

/// A `--record` value the gate accepts (sieve#25): `$RUNNER_TEMP/<name>` or a
/// relative path, made of `[A-Za-z0-9_.-/]` with no `..` segment. No other
/// variable, so the verdict cannot be pointed at $GITHUB_OUTPUT or $GITHUB_ENV.
fn record_path_ok(v: &str) -> bool {
    let rest = v
        .strip_prefix("$RUNNER_TEMP/")
        .or_else(|| v.strip_prefix("${RUNNER_TEMP}/"))
        .unwrap_or(v);
    !rest.is_empty()
        && !rest.starts_with('/')
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-/".contains(c))
        && rest.split('/').all(|s| !s.is_empty() && s != "..")
}

/// [problems] with how classifier job `cjid` runs the classifier.
fn classifier_wiring(wf: &Yaml, cjid: &str, cfg_path: &str, merge_group: bool) -> Vec<String> {
    let jobs = entries(get(wf, "jobs"));
    let job = jobs
        .iter()
        .find(|(j, _)| j == cjid)
        .map(|(_, y)| *y)
        .unwrap_or(&Yaml::Null);
    let steps: Vec<&Yaml> = list(get(job, "steps"))
        .into_iter()
        .filter(|s| mentions_classifier(&run_of(s)))
        .collect();
    if steps.len() != 1 {
        return vec![format!(
            "{cjid}: {} steps mention `sieve classify`; exactly one must run it",
            steps.len()
        )];
    }
    let st = steps[0];
    let mut probs = vec![];
    if let Some(p) = run_problem(&run_of(st), cfg_path) {
        probs.push(format!("{cjid}: classifier step {p}"));
    }
    let env: BTreeMap<String, String> = entries(get(st, "env"))
        .into_iter()
        .map(|(k, v)| (k, py_str(v).trim().to_string()))
        .collect();
    let want: BTreeMap<String, String> = CLASSIFIER_ENV
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    // REQ-041: with merge_group.classify on, BASE_SHA may also fall back to the
    // queue's base (merge_group.base_sha); off, only the pull request form.
    let mut want_mg = want.clone();
    want_mg.insert("BASE_SHA".into(), MERGE_GROUP_BASE.into());
    if env != want && !(merge_group && env == want_mg) {
        probs.push(format!(
            "{cjid}: classifier step `env:` is {env:?}, not exactly {want:?}"
        ));
    }
    for k in ["if", "continue-on-error"] {
        if has(st, k) {
            probs.push(format!("{cjid}: classifier step has `{k}:`"));
        }
        if has(job, k) {
            probs.push(format!("{cjid}: classifier job has `{k}:`"));
        }
    }
    for (where_, e) in [("job", get(job, "env")), ("workflow", get(wf, "env"))] {
        let keys: BTreeSet<String> = entries(e).into_iter().map(|(k, _)| k).collect();
        let hit: Vec<&&str> = CLASSIFIER_ENV_KEYS
            .iter()
            .filter(|k| keys.contains(**k))
            .collect();
        if !hit.is_empty() {
            probs.push(format!(
                "{cjid}: {where_}-level env sets {hit:?}, which the classifier reads"
            ));
        }
    }
    // `run:` is checked as bash reads it, from the repository root
    let defaults = |y: &Yaml, k: &str| {
        get(y, "defaults")
            .and_then(|d| get(d, "run"))
            .and_then(|r| get_nn(r, k))
            .map(py_str)
    };
    for (k, ok) in [
        (
            "shell",
            &[
                "bash",
                "sh",
                "bash -e {0}",
                "sh -e {0}",
                "bash --noprofile --norc -eo pipefail {0}",
            ][..],
        ),
        (
            "working-directory",
            &[".", "./", "${{ github.workspace }}"][..],
        ),
    ] {
        let v = get_nn(st, k)
            .map(py_str)
            .or_else(|| defaults(job, k))
            .or_else(|| defaults(wf, k));
        if let Some(v) = v.filter(|v| !ok.contains(&v.trim())) {
            probs.push(format!("{cjid}: classifier step runs with `{k}: {v}`"));
        }
    }
    // it must look at the pull request's own files
    let own = Regex::new(r"(?i)github\s*\.\s*(sha|ref|head_ref|event\s*\.\s*pull_request\s*\.\s*head\s*\.\s*(sha|ref))\b|^refs/pull/").unwrap();
    let base = Regex::new(r"(?i)\bbase\b|\bbase_ref\b|\bvars\b|\binputs\b").unwrap();
    let own_repo = Regex::new(
        r"(?i)^\$\{\{\s*github\.(repository|event\.pull_request\.head\.repo\.full_name)\s*\}\}$",
    )
    .unwrap();
    let moves = Regex::new(r"\bgit\b[^\n;&|]*\s(checkout|switch|reset|restore|pull)\b").unwrap();
    for s in list(get(job, "steps")) {
        let with = |k: &str| {
            get_nn(s, "with")
                .and_then(|w| get_nn(w, k))
                .map(py_str)
                .filter(|v| !v.is_empty())
        };
        let uses = get(s, "uses").map(py_str).unwrap_or_default();
        let here = with("path").is_none_or(|p| [".", "./"].contains(&p.trim()));
        if uses.to_lowercase().starts_with("actions/checkout@") && here {
            let other = with("ref").filter(|r| !own.is_match(r) || base.is_match(r));
            if let Some(r) = other.or(with("repository").filter(|r| !own_repo.is_match(r))) {
                probs.push(format!(
                    "{cjid}: the classifier's checkout is of `{r}`, not of the pull request"
                ));
            }
        }
        if moves.is_match(&run_of(s)) {
            probs.push(format!(
                "{cjid}: a step of the classifier job moves the checkout: `{}`",
                run_of(s).trim()
            ));
        }
    }
    // a step before it can set these for the rest of the job
    let mut all = String::new();
    flatten(job, &mut all);
    for k in ["GATE_PROBE_FILES", "SIEVE_FAULT"] {
        if all.contains(k) {
            probs.push(format!(
                "{cjid}: the classifier job mentions {k}, which replaces what sieve classifies"
            ));
        }
    }
    if get_nn(st, "id").is_none() {
        probs.push(format!(
            "{cjid}: classifier step has no id, so no output can be wired to it"
        ));
    }
    probs
}

fn split_top(expr: &str, op: &str) -> Vec<String> {
    let chars: Vec<char> = expr.chars().collect();
    let op: Vec<char> = op.chars().collect();
    let (mut parts, mut depth, mut cur, mut i) = (vec![], 0i32, String::new(), 0);
    while i < chars.len() {
        match chars[i] {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 && chars[i..].starts_with(&op) {
            parts.push(cur.trim().to_string());
            cur.clear();
            i += op.len();
            continue;
        }
        cur.push(chars[i]);
        i += 1;
    }
    parts.push(cur.trim().to_string());
    parts
}

/// Remove ONE pair of parentheses enclosing the whole expression, if any.
fn strip_parens(e: &str) -> (String, bool) {
    let e = e.trim();
    if !(e.starts_with('(') && e.ends_with(')')) {
        return (e.to_string(), false);
    }
    let mut depth = 0i32;
    let n = e.chars().count();
    for (i, ch) in e.chars().enumerate() {
        depth += (ch == '(') as i32;
        depth -= (ch == ')') as i32;
        if depth == 0 && i < n - 1 {
            return (e.to_string(), false);
        }
    }
    (e[1..e.len() - 1].trim().to_string(), true)
}

/// (classifier job, outputs) if `cond` is exactly the accepted form, else why not.
fn parse_gate_if(cond: &str) -> Result<(String, Vec<String>), String> {
    let mut e = cond.trim();
    if e.starts_with("${{") && e.ends_with("}}") && e.len() >= 5 {
        e = e[3..e.len() - 2].trim();
    }
    let conj = split_top(e, "&&");
    if conj.len() != 2 || conj[0] != "!cancelled()" {
        return Err(format!(
            "`if: {cond}` is not `!cancelled() && (needs.<C>.result != 'success' || \
needs.<C>.outputs.<o> != 'false')`"
        ));
    }
    let (inner, had) = strip_parens(&conj[1]);
    if !had {
        return Err(format!(
            "`if:` second term `{}` is not the parenthesised classifier disjunction",
            conj[1]
        ));
    }
    let terms: Vec<String> = split_top(&inner, "||")
        .iter()
        .map(|t| strip_parens(t).0)
        .collect();
    let (res_re, atom_re) = (needs_result(), atom());
    let res: Vec<_> = terms.iter().map(|t| res_re.captures(t)).collect();
    let atoms: Vec<_> = terms.iter().map(|t| atom_re.captures(t)).collect();
    if res.iter().filter(|m| m.is_some()).count() != 1 {
        return Err(
            "`if:` lacks exactly one `needs.<C>.result != 'success'`: a classifier that \
wrote false and then failed would skip the job"
                .into(),
        );
    }
    for ((t, r), a) in terms.iter().zip(&res).zip(&atoms) {
        if r.is_none() && a.is_none() {
            return Err(format!(
                "`if:` term `{t}` can skip it for a reason other than the classifier"
            ));
        }
    }
    let cs: BTreeSet<String> = res
        .iter()
        .chain(atoms.iter())
        .flatten()
        .map(|m| m[1].to_string())
        .collect();
    if cs.len() != 1 {
        return Err(format!(
            "`if:` mixes classifier jobs {:?}",
            cs.iter().collect::<Vec<_>>()
        ));
    }
    let outs: Vec<String> = atoms.iter().flatten().map(|a| a[2].to_string()).collect();
    if outs.is_empty() {
        return Err("`if:` reads no classifier output".into());
    }
    Ok((cs.into_iter().next().unwrap(), outs))
}

fn needs_of(job: &Yaml) -> Vec<String> {
    match get(job, "needs") {
        Some(Yaml::String(s)) => vec![s.clone()],
        Some(Yaml::Sequence(a)) => a.iter().map(py_str).collect(),
        _ => vec![],
    }
}

/// sieve#89: what to say about a job outside the required checks that reads an
/// output of a classifier job: (whether it is a warning, the message). `None`
/// if it reads none. Only conditions are judged, nothing else about the job.
fn unchecked_reader(cfg: &Config, wf: &Yaml, job: &Yaml) -> Option<(bool, String)> {
    let cls = classifier_jobs(wf);
    if cls.is_empty() {
        return None;
    }
    let needs = needs_of(job);
    let ids: Vec<String> = cls.keys().map(|c| regex::escape(c)).collect();
    let direct = Regex::new(&format!(
        r"(?i)\bneeds\s*\.\s*(({})|\*)\s*\.\s*(outputs\b|\*)",
        ids.join("|")
    ))
    .unwrap();
    // the whole object holds only the outputs of the jobs this one needs
    let whole = Regex::new(r"(?i)\btojson\s*\(\s*needs\b").unwrap();
    let needs_cls = needs.iter().any(|n| cls.contains_key(n));
    let reads = |s: &str| {
        let s = dotted(s);
        direct.is_match(&s) || (needs_cls && whole.is_match(&s))
    };
    if let Some(cond) = get_nn(job, "if").map(py_str).filter(|c| reads(c)) {
        let bad = match parse_gate_if(&cond) {
            Err(why) => Some(why),
            Ok((c, outs)) => match cls.get(&c) {
                None => Some(format!(
                    "`if:` reads needs.{c}, which does not run `sieve classify`"
                )),
                Some(_) if !needs.contains(&c) => Some(format!(
                    "`if:` reads needs.{c} but the job does not need it"
                )),
                Some((_, wired)) => {
                    let probs = classifier_wiring(wf, &c, &cfg.path, cfg.merge_group_classify);
                    if probs.is_empty() {
                        outs.iter().find(|o| !wired.contains(*o)).map(|o| {
                            format!("`if:` reads output {o:?}, which job {c} does not wire to the classifier step")
                        })
                    } else {
                        Some(probs.join("; "))
                    }
                }
            },
        };
        if let Some(why) = bad {
            return Some((true, why));
        }
    }
    for (i, st) in list(get(job, "steps")).iter().enumerate() {
        let sif = get(st, "if").map(py_str).unwrap_or_default();
        if reads(&sif) {
            let label = get_nn(st, "name").map_or(i.to_string(), py_str);
            return Some((
                true,
                format!("step {label} has `if: {sif}`: the job is green when that step is skipped"),
            ));
        }
    }
    if get_nn(job, "if").map(py_str).is_some_and(|c| reads(&c)) {
        return Some((false, "its `if:` has the form of a required job".into()));
    }
    let mut text = String::new();
    flatten(job, &mut text);
    reads(&text).then(|| (false, "it reads the output outside a condition".into()))
}

struct Skip {
    problem: Option<Problem>,
    /// (classifier job, output) pairs this job reads.
    used: Vec<(String, String)>,
}

/// Every way a required job can be skipped other than through the classifier:
///  - job `if:`: absent, or exactly the gated form, wired to the classifier
///    step and reading only the outputs `[workflows.job_outputs]` gives it;
///  - `needs:` only classifier jobs and other required jobs; a need that has
///    an `if:` of its own can be skipped, which skips this job through the
///    implicit success(), unless this job carries the classifier form;
///  - no step `if:` reading `needs.*` or `steps.*.outputs` (gale#319);
///  - no `continue-on-error` on the job; on a step only if a later step reads
///    its outcome/conclusion or it is on `[workflows.coe_exempt]`;
///  - a matrix this check can prove non-empty;
///  - the classifier step: exact `run:`/`env:`, no `if:`/`continue-on-error`
///    on step or job, no EVENT_NAME/BASE_SHA/GATE_PROBE_FILES in job- or
///    workflow-level env.
fn job_skip_state(
    root: &Path,
    cfg: &Config,
    wf: &Wf,
    jid: &str,
    required_jids: &BTreeSet<String>,
) -> Skip {
    let skippable = |code: &'static str, msg: String, used: Vec<(String, String)>| Skip {
        problem: Some((code, msg)),
        used,
    };
    let jobs = entries(get(&wf.doc, "jobs"));
    let job = jobs
        .iter()
        .find(|(j, _)| j == jid)
        .map(|(_, y)| *y)
        .unwrap_or(&Yaml::Null);
    let name = job_name(job, jid);
    let cls = classifier_jobs(&wf.doc);
    let needs = needs_of(job);
    let cond = get_nn(job, "if");
    let mut used = vec![];

    if has(job, "continue-on-error") {
        return skippable(
            "continue-on-error-job",
            "`continue-on-error` on a required job: it reports success whatever fails".into(),
            used,
        );
    }
    let steps = yaml_steps(job, root);
    let steps: Vec<&Yaml> = steps.iter().collect();
    // Contexts are case-insensitive and also read by index (needs['x']).
    let step_if = Regex::new(
        r"(?i)\bneeds\s*[.\[]|\bsteps\s*(\.\s*([A-Za-z0-9_-]+|\*)|\[[^\]]*\])\s*\.\s*(outputs\b|\*)|\btojson\s*\(\s*(needs|steps|vars|github\s*\)|github\s*\.\s*event\b)|\bhashfiles\s*\(|\bvars\s*[.\[]|\bpull_request\s*\.\s*(labels|title|body|draft|assignees|milestone)\b",
    )
    .unwrap();
    let ids: Vec<String> = cls.keys().map(|c| regex::escape(c)).collect();
    let needs_output = Regex::new(&format!(
        r"(?i)\bneeds\s*\.\s*(({})\b|\*)[^}}]*\boutputs\b|\btojson\s*\(\s*needs",
        ids.join("|")
    ))
    .unwrap();
    for (i, st) in steps.iter().enumerate() {
        let label = get_nn(st, "name")
            .map(py_str)
            .unwrap_or_else(|| i.to_string());
        let sif = get(st, "if").map(py_str).unwrap_or_default();
        if step_if.is_match(&dotted(&sif)) || env_condition_problem(&sif, st) {
            return skippable(
                "step-if-output",
                format!(
                    "step {label} has `if: {sif}`: a step-level skip reports the job green having checked nothing"
                ),
                used,
            );
        }
        if let Some(s) = blind_shell(st, &[job, &wf.doc]) {
            return skippable("step-shell", format!("step {label}: {s}"), used);
        }
        // the step can end early, and green, on a value the classifier wrote
        let mut read = String::new();
        for y in ["run", "env", "with", "working-directory", "shell"]
            .iter()
            .filter_map(|k| get(st, k))
        {
            flatten(y, &mut read);
        }
        // a variable of the job reaches every step
        get(job, "env")
            .into_iter()
            .for_each(|y| flatten(y, &mut read));
        if cond.is_some() && needs_output.is_match(&dotted(&read)) {
            return skippable(
                "step-reads-output",
                format!(
                    "step {label} reads an output of the classifier: whether the job checks anything is for its `if:` alone"
                ),
                used,
            );
        }
        if get(st, "continue-on-error").is_some_and(|c| truthy(c) && py_str(c) != "false") {
            let observed = outcome_read_later(&steps, i);
            let exempt = cfg.workflows.coe_exempt.contains_key(&format!(
                "{}:{jid}:{}",
                wf.file,
                get_nn(st, "name").map(py_str).unwrap_or_default()
            ));
            if !observed && !exempt {
                return skippable(
                    "continue-on-error-step",
                    format!(
                        "step {label} has `continue-on-error` and no later step reads its outcome (nor is it on [workflows.coe_exempt])"
                    ),
                    used,
                );
            }
        }
    }

    // sieve#30: exactly always() or !cancelled() never skips the job.
    if let Some(cond) = cond.filter(|c| !unconditional_if(c)) {
        let Yaml::String(cond) = cond else {
            return skippable(
                "if-form",
                format!("`if: {}` is not the classifier form", py_str(cond)),
                used,
            );
        };
        let (c, outs) = match parse_gate_if(cond) {
            Ok(x) => x,
            Err(why) => return skippable("if-form", why, used),
        };
        let Some((_, wired)) = cls.get(&c) else {
            return skippable(
                "classifier-not-run",
                format!("`if:` reads needs.{c}, which does not run `sieve classify`"),
                used,
            );
        };
        if !needs.contains(&c) {
            return skippable(
                "classifier-not-needed",
                format!("`if:` reads needs.{c} but the job does not need it"),
                used,
            );
        }
        let probs = classifier_wiring(&wf.doc, &c, &cfg.path, cfg.merge_group_classify);
        if !probs.is_empty() {
            return skippable("classifier-wiring", probs.join("; "), used);
        }
        for o in &outs {
            if !wired.contains(o) {
                return skippable(
                    "output-unwired",
                    format!("`if:` reads output {o:?}, which job {c} does not wire to the classifier step"),
                    used,
                );
            }
        }
        let Some(allowed) = mapped_classes(cfg, &name) else {
            return skippable(
                "job-not-mapped",
                "gated by the classifier but not on the hand-maintained [workflows.job_outputs] map"
                    .into(),
                used,
            );
        };
        let stray: BTreeSet<&String> = outs.iter().filter(|o| !allowed.contains(o)).collect();
        if !stray.is_empty() {
            return skippable(
                "output-not-allowed",
                format!("reads {stray:?}, another job's classifier output ([workflows.job_outputs] allows {allowed:?})"),
                used,
            );
        }
        used = outs.iter().map(|o| (c.clone(), o.clone())).collect();
    }

    for n in &needs {
        if cls.contains_key(n) {
            if cond.is_none() {
                return skippable(
                    "needs-classifier-without-if",
                    format!("needs classifier {n} without the classifier `if:`: a failed classifier skips it"),
                    used,
                );
            }
            continue;
        }
        if !required_jids.contains(n) {
            // An always()/!cancelled() job runs whatever its need did, so it is
            // not skipped; it must still check the need's result itself, or a
            // failed or skipped need lets it report success (relay's gates).
            if cond.is_some_and(unconditional_if) {
                let mut text = String::new();
                flatten(job, &mut text);
                let reads = Regex::new(&format!(
                    r"(?i)needs\s*(\.\s*{n}|\[\s*['\x22]{n}['\x22]\s*\])\s*\.\s*result|tojson\(\s*needs\s*\)",
                    n = regex::escape(n)
                ))
                .unwrap();
                if reads.is_match(&text) {
                    continue;
                }
                return skippable(
                    "needs-result-unread",
                    format!("needs {n}, which is not itself required, and no step reads needs.{n}.result: with `if:` always()/!cancelled() it runs when {n} fails or skips, and reports success unless it checks"),
                    used,
                );
            }
            return skippable(
                "needs-not-required",
                format!("needs {n}, which is not itself required: if {n} fails or skips, this job is skipped and reports success"),
                used,
            );
        }
        let need_job = jobs.iter().find(|(j, _)| j == n).map(|(_, y)| *y);
        if need_job.is_some_and(|nj| get_nn(nj, "if").is_some()) && cond.is_none() {
            return skippable(
                "needs-gated-job",
                format!("needs {n}, which has its own `if:`: when {n} is skipped this job is skipped too (implicit success()), unless it carries the classifier form"),
                used,
            );
        }
    }

    if let Some(m) = get(job, "strategy").and_then(|s| get_nn(s, "matrix")) {
        let bad = match m {
            Yaml::Mapping(h) => {
                get(m, "exclude").is_some_and(truthy)
                    || h.iter().any(|(k, v)| {
                        !key_is(k, "include")
                            && !matches!(v, Yaml::Sequence(a) if !a.is_empty())
                            // sieve#74: both literal lists share a value, so neither is empty
                            && !matches!(v, Yaml::String(s) if conditional_axis(s).is_some())
                    })
                    || (h.len() == 1 && get(m, "include").is_some_and(|i| !truthy(i)))
            }
            _ => true,
        };
        if bad {
            return skippable(
                "matrix-unprovable",
                "a matrix this check cannot prove non-empty (expression, `exclude:`, or empty axis)"
                    .into(),
                used,
            );
        }
    }
    Skip {
        problem: None,
        used,
    }
}

// ------------------------------------------------------------------- report

#[derive(Default)]
struct Report {
    n: usize,
    failures: Vec<serde_json::Value>,
    refused: Vec<serde_json::Value>,
    /// Jobs outside the required checks that read an output of sieve.
    not_checked: Vec<serde_json::Value>,
    ok: Vec<(String, String)>,
    text: Vec<String>,
}

impl Report {
    #[allow(clippy::too_many_arguments)]
    fn fail(&mut self, gate: &str, ctx: &str, wf: &str, job: &str, code: &str, msg: String) {
        self.text.push(format!(
            "  FAIL [{gate}] {code:<22} {ctx}   [{wf}] -- {msg}"
        ));
        self.failures.push(json!({
            "gate": gate, "context": ctx, "workflow": wf, "job": job,
            "code": code, "message": msg,
        }));
    }
    fn refuse(&mut self, input: &str, msg: impl Into<String>) {
        self.refused
            .push(json!({"input": input, "message": msg.into()}));
    }
}

pub fn cmd_check_workflows(
    workflows: Option<&str>,
    required: Option<&str>,
    format: Option<&str>,
    root: PathBuf,
    cfg: &Config,
) -> ExitCode {
    let format = format.unwrap_or("text");
    if !["json", "text"].contains(&format) {
        crate::log::err!("sieve: unknown --format `{format}`");
        return ExitCode::from(2);
    }
    let at = |p: &str| -> PathBuf {
        if Path::new(p).is_absolute() {
            PathBuf::from(p)
        } else {
            root.join(p)
        }
    };
    let wfdir = at(workflows.unwrap_or(DEFAULT_WORKFLOWS));
    let req_rel = required
        .or(cfg.workflows.required_contexts.as_deref())
        .unwrap_or(DEFAULT_REQUIRED);
    let reqfile = at(req_rel);
    let mut r = Report::default();

    // One context per line; a line whose first non-blank character is `#` is
    // a comment (a "mirrors protection" header), never a context. A file with
    // no context left is refused: an empty list would pass vacuously.
    let contexts: Vec<String> = match crate::repo::read_unlinked(&root, &reqfile) {
        Ok(t) => {
            let c: Vec<String> = t
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(str::to_string)
                .collect();
            if c.is_empty() {
                r.refuse(
                    &reqfile.to_string_lossy(),
                    "required contexts: no context listed (blank and comment lines only)"
                        .to_string(),
                );
            }
            c
        }
        Err(e) => {
            r.refuse(
                &reqfile.to_string_lossy(),
                format!("required contexts: {e}"),
            );
            vec![]
        }
    };
    if contexts.len() > 1000 {
        r.refuse(
            &reqfile.to_string_lossy(),
            "more than 1000 required contexts".to_string(),
        );
    }
    let mut files: Vec<(String, PathBuf)> = vec![];
    match std::fs::read_dir(&wfdir) {
        Ok(rd) => {
            let name_re = Regex::new(r"^.*\.y.*ml$").unwrap();
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if name_re.is_match(&n) && !e.path().is_dir() {
                    files.push((n, e.path()));
                }
            }
            files.sort();
        }
        Err(e) => r.refuse(
            &wfdir.to_string_lossy(),
            format!("workflows directory: {e}"),
        ),
    }
    if !r.refused.is_empty() {
        return finish(r, format, &contexts, &wfdir);
    }

    let mut wfs: Vec<Wf> = vec![];
    for (name, path) in &files {
        let parsed = crate::repo::read_unlinked(&root, path)
            .map_err(|e| e.to_string())
            .and_then(|t| match crate::yaml::value(&t) {
                Ok(_) if t.len() > 1024 * 1024 => Err("more than 1 MiB".to_string()),
                v => v,
            })
            .and_then(|d| match too_large(&d) {
                Some(why) => Err(why),
                None => Ok(d),
            });
        r.n += 1;
        match parsed {
            Err(e) => {
                // The reference skips an unparseable file; a file whose jobs
                // cannot be read is a gate that cannot run, so it fails here.
                r.fail(
                    "a",
                    "",
                    name,
                    "",
                    "unparseable",
                    format!("unparseable ({e})"),
                );
            }
            Ok(doc) => {
                if matches!(doc, Yaml::Mapping(_)) {
                    let state = trigger_state(&doc);
                    wfs.push(Wf {
                        file: name.clone(),
                        doc,
                        state,
                    });
                }
            }
        }
    }
    // job display name -> hits
    let mut idx: BTreeMap<String, Vec<Hit>> = BTreeMap::new();
    for (wi, wf) in wfs.iter().enumerate() {
        for (jid, job) in entries(get(&wf.doc, "jobs")) {
            // sieve#30: a name built from `${{ matrix.<key> }}` is expanded per row
            for name in matrix_names(job, &jid) {
                idx.entry(name).or_default().push(Hit {
                    wf: wi,
                    jid: jid.clone(),
                });
            }
        }
    }
    let matrix_suffix = Regex::new(r"\s*\(.*\)\s*$").unwrap();
    let lookup = |ctx: &str| -> Vec<&Hit> {
        idx.get(ctx)
            .or_else(|| idx.get(matrix_suffix.replace(ctx, "").as_ref()))
            .map(|v| {
                // under its base name only a job whose rows cannot be listed
                // may produce the context
                v.iter()
                    .filter(|h| {
                        let jobs = entries(get(&wfs[h.wf].doc, "jobs"));
                        let job = jobs.iter().find(|(j, _)| *j == h.jid).map(|(_, j)| *j);
                        job.is_some_and(|j| {
                            job_name(j, &h.jid) == ctx
                                || matrix_names(j, &h.jid).iter().any(|n| n == ctx)
                                || (get(j, "strategy").and_then(|s| get(s, "matrix")).is_some()
                                    && matrix_rows(j).is_none())
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    // Job ids, per workflow file, that host a required context: a need on one
    // of these is visible, because if it fails its own required check is red.
    let mut required_jids: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for ctx in &contexts {
        for h in lookup(ctx) {
            required_jids.entry(h.wf).or_default().insert(h.jid.clone());
        }
    }
    let mut classifier_outputs: BTreeSet<String> = BTreeSet::new();
    let mut classifier_where: BTreeSet<String> = BTreeSet::new();
    let none = BTreeSet::new();
    for ctx in &contexts {
        let hits = lookup(ctx);
        r.n += 1;
        if hits.is_empty() {
            r.fail(
                "a",
                ctx,
                "",
                ctx,
                "unmapped",
                "no job in any workflow produces this name".into(),
            );
            continue;
        }
        for h in hits {
            let wf = &wfs[h.wf];
            let mut problem = wf.state.clone().map(|(c, d)| ("a", c, d));
            if problem.is_none() {
                let s = job_skip_state(
                    &root,
                    cfg,
                    wf,
                    &h.jid,
                    required_jids.get(&h.wf).unwrap_or(&none),
                );
                for (c, o) in s.used {
                    classifier_outputs.insert(o);
                    classifier_where.insert(format!("{}:{c}", wf.file));
                }
                problem = s.problem.map(|(c, d)| ("b", c, d));
            }
            match problem {
                None => {
                    r.text
                        .push(format!("    ok             {ctx}   [{}]", wf.file));
                    r.ok.push((ctx.clone(), wf.file.clone()));
                }
                Some((gate, code, detail)) => r.fail(gate, ctx, &wf.file, &h.jid, code, detail),
            }
        }
    }

    // sieve#89: the conditions above are checked for required jobs only. Name
    // every other job that reads an output of sieve, so a PASS cannot be read
    // as a word about it. A wrong condition there warns; it does not fail.
    for (wi, wf) in wfs.iter().enumerate() {
        for (jid, job) in entries(get(&wf.doc, "jobs")) {
            if required_jids.get(&wi).is_some_and(|j| j.contains(&jid)) {
                continue;
            }
            let Some((warn, msg)) = unchecked_reader(cfg, &wf.doc, job) else {
                continue;
            };
            let name = job_name(job, &jid);
            r.text.push(format!(
                "    {:<14} {name}   [{}] -- reads an output of sieve and is not a required check: {msg}",
                if warn { "WARNING" } else { "not checked" },
                wf.file
            ));
            r.not_checked.push(json!({
                "workflow": wf.file, "job": jid, "name": name,
                "level": if warn { "warning" } else { "note" }, "message": msg,
            }));
        }
    }

    // never-skip guard jobs (REQ-028): each runs on every pull request and in
    // the merge queue, and does its work. Fail closed on anything that could
    // skip it or empty it: an if: beyond always()/!cancelled() on the job, on
    // any job it needs (transitively), or on any of its steps; a missing need;
    // a truthy continue-on-error; a matrix given as an expression or with an
    // empty axis; a reusable-workflow call (its callee is not checked here);
    // a workflow trigger gate (a) rejects.
    for name in &cfg.workflows.never_skip_jobs {
        r.n += 1;
        let mut found = false;
        for wf in &wfs {
            let jobs = get(&wf.doc, "jobs");
            for (jid, job) in entries(jobs) {
                if job_name(job, &jid) != *name && jid != *name {
                    continue;
                }
                found = true;
                let ctx = format!("never-skip {name}");
                match never_skip_problem(&root, &wf.doc, &wf.state, jobs, &jid, job) {
                    Some((code, detail)) => r.fail(
                        if code.starts_with("never-skip-trigger") {
                            "a"
                        } else {
                            "b"
                        },
                        &ctx,
                        &wf.file,
                        &jid,
                        &code,
                        detail,
                    ),
                    None => r
                        .text
                        .push(format!("    never-skip     {name}   [{}]", wf.file)),
                }
            }
        }
        if !found {
            r.fail(
                "b",
                &format!("never-skip {name}"),
                "",
                name,
                "never-skip-missing",
                "no job with this name or id in any workflow".into(),
            );
        }
    }

    // (d) REQ-026: a gated job that builds a Cargo package by name or manifest
    // must have a class that claims that package's manifest; otherwise a
    // change to that package skips a job that builds it.
    let builds = cargo_builds(&wfs, cfg, &root);
    for n in never_run(&wfs, cfg) {
        r.text.push(n);
    }
    if !builds.is_empty() {
        cross_class_check(&mut r, &builds, &root, cfg);
    }

    // (c) the classifier it reads fails OPEN
    if !classifier_outputs.is_empty() {
        let where_ = classifier_where
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if !root.join(".git").exists() {
            r.refuse("c", "no .git: the fail-open spot checks need git");
        } else {
            let cases = crate::check::fail_open_cases(&root, cfg);
            let n = cases.len();
            let mut held = true;
            for (ok, msg) in cases {
                r.n += 1;
                if !ok {
                    held = false;
                    r.fail(
                        "c",
                        "",
                        "",
                        "(classifier)",
                        "fails-closed",
                        format!("{msg} [{where_}]"),
                    );
                }
            }
            if held {
                r.text.push(format!(
                    "    fails open     sieve classify: {n} scenario(s) x {} class(es), every output of {} read is 'true'  [{where_}]",
                    cfg.classes.len(),
                    classifier_outputs.len()
                ));
            }
        }
    }
    finish(r, format, &contexts, &wfdir)
}

const UNGUARDED: &str = "\n    UNGUARDED: that this file still matches the real branch protection was NOT\n    checked (reading protection needs admin rights the default GITHUB_TOKEN lacks).\n    The [workflows.job_outputs] map is HAND-MAINTAINED: this check proves a job reads\n    only its own outputs, not that the map is right (the false-skip controls test that).\n";

fn finish(r: Report, format: &str, contexts: &[String], wfdir: &Path) -> ExitCode {
    if format == "json" {
        let out = json!({
            "schema": crate::WORKFLOWS_SCHEMA,
            "pass": r.failures.is_empty() && r.refused.is_empty(),
            "checks": r.n,
            "failures": r.failures,
            "refused": r.refused,
            "not_checked": r.not_checked,
        });
        println!("{}", crate::log::json(&out));
    } else {
        crate::log::out!(
            "  {} required context(s) against {}",
            contexts.len(),
            wfdir.display()
        );
        println!();
        for l in &r.text {
            crate::log::out!("{l}");
        }
        for f in &r.refused {
            crate::log::out!(
                "  REFUSED [{}] {}",
                f["input"].as_str().unwrap_or(""),
                f["message"].as_str().unwrap_or("")
            );
        }
        println!("{UNGUARDED}");
        if !r.failures.is_empty() {
            crate::log::out!(
                "  FAIL: {} problem(s): a required context may not be produced, or may be skipped by something other than the change classifier",
                r.failures.len()
            );
        } else if !r.refused.is_empty() {
            crate::log::out!("  REFUSED: {} input(s) missing", r.refused.len());
        } else {
            crate::log::out!(
                "  PASS: {} required context(s) map to jobs that report on every PR and in the merge queue,",
                contexts.len()
            );
            crate::log::out!(
                "        and can be skipped only through the classifier wiring this check verifies"
            );
        }
        if !r.not_checked.is_empty() {
            let warned = r.not_checked.iter().filter(|j| j["level"] == "warning");
            crate::log::out!(
                "  NOT CHECKED: {} job(s) outside the required checks read an output of sieve, {} with a warning (see above)",
                r.not_checked.len(),
                warned.count()
            );
        }
    }
    if !r.failures.is_empty() {
        ExitCode::from(1)
    } else if !r.refused.is_empty() {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}
