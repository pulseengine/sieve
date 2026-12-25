//! `sieve check-graph`: controls on the real tree. Exit 0 pass, 1 a control
//! failed, 2 usage, 3 a control could not run (refused).

use crate::classify::{self, is_run_all};
use crate::config::Config;
use crate::graph::{self, Graph};
use crate::repo::{norm, Repo};
use serde_json::json;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

pub const CONTROLS: &[&str] = &[
    "graph-inputs",
    "cargo-metadata",
    "true-inputs",
    "no-job",
    "inert-overlap",
    "not-read",
    "fail-open",
    "bazel-srcs",
    "bazel-snapshot",
    "depinfo",
];

#[derive(Default)]
struct Report {
    n: usize,
    failures: Vec<serde_json::Value>,
    refused: Vec<serde_json::Value>,
}

impl Report {
    fn expect(&mut self, control: &str, ok: bool, code: &str, msg: impl FnOnce() -> String) {
        self.n += 1;
        if !ok {
            self.failures
                .push(json!({"control": control, "code": code, "message": msg()}));
        }
    }
    fn refuse(&mut self, control: &str, msg: impl Into<String>) {
        self.refused
            .push(json!({"control": control, "message": msg.into()}));
    }
}

pub fn cmd_check_graph(
    controls: &[String],
    depinfo: &[String],
    format: Option<&str>,
    root: PathBuf,
    cfg: &Config,
) -> ExitCode {
    let format = format.unwrap_or("text");
    if !["json", "text"].contains(&format) {
        crate::log::err!("sieve: unknown --format `{format}`");
        return ExitCode::from(2);
    }
    for c in controls {
        if !CONTROLS.contains(&c.as_str()) {
            crate::log::err!(
                "sieve: unknown control `{c}` (known: {})",
                CONTROLS.join(", ")
            );
            return ExitCode::from(2);
        }
    }
    let mut dep_specs = Vec::new();
    for d in depinfo {
        let Some((class, file)) = d.split_once('=') else {
            crate::log::err!("sieve: --depinfo takes <class>=<file.d>");
            return ExitCode::from(2);
        };
        if !cfg.classes.iter().any(|c| c.name == class) {
            crate::log::err!("sieve: --depinfo: no class `{class}`");
            return ExitCode::from(2);
        }
        dep_specs.push((class.to_string(), file.to_string()));
    }
    let selected: Vec<&str> = if controls.is_empty() {
        CONTROLS
            .iter()
            .copied()
            .filter(|c| *c != "depinfo" || !dep_specs.is_empty())
            .collect()
    } else {
        controls.iter().map(String::as_str).collect()
    };
    let has_git = root.join(".git").exists();
    let repo = Repo {
        root: root.clone(),
        git: has_git,
        commit: None,
        names: None,
    };
    let mut r = Report::default();

    let needs_graph = selected
        .iter()
        .any(|c| !["bazel-srcs", "fail-open"].contains(c));
    let g: Option<Graph> = if needs_graph {
        match graph::derive(&repo, cfg) {
            Ok(g) => Some(g),
            Err(e) => {
                r.expect("graph", false, e.code, || {
                    format!("the build graph cannot be derived: {}", e.message)
                });
                None
            }
        }
    } else {
        None
    };
    // A file list that cannot be read is not an empty one: the controls that
    // need it are refused (exit 3), never run against nothing.
    let tracked = match repo.tracked() {
        Ok(t) => t,
        Err(e) => {
            for c in selected
                .iter()
                .filter(|c| ["graph-inputs", "true-inputs", "no-job"].contains(c))
            {
                r.refuse(c, format!("cannot list the repository's files: {e}"));
            }
            Vec::new()
        }
    };
    let tracked_ok = !r.refused.iter().any(|f| {
        f["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("cannot list"))
    });

    for &c in &selected {
        match (c, &g) {
            ("bazel-srcs", _) => {
                for class in &cfg.classes {
                    for b in &class.bazel_build {
                        match graph::bazel_literal_srcs(&repo, b) {
                            Ok(srcs) => {
                                for s in srcs {
                                    r.expect(c, repo.exists(&s), "bazel-src-missing", || {
                                        format!("{b}: src {s} does not exist")
                                    });
                                }
                            }
                            Err(e) => r.expect(c, false, e.code, || e.message.clone()),
                        }
                    }
                }
            }
            ("fail-open", _) => {
                if !has_git {
                    r.refuse(c, "no .git: the fail-open spot checks need git");
                    continue;
                }
                for (ok, msg) in fail_open_cases(&root, cfg) {
                    r.expect(c, ok, "fail-open", || msg);
                }
            }
            (_, None) => {} // graph failure already reported
            ("graph-inputs", Some(_)) if !tracked_ok => {} // refused above
            ("graph-inputs", Some(g)) => {
                // sieve#23: each hand entry must still claim a tracked file. A
                // moved directory leaves a dead prefix that claims nothing, and
                // its new location then runs everything without anyone noticing.
                for class in &cfg.classes {
                    for h in &class.hand {
                        let live = tracked
                            .iter()
                            .any(|f| graph::claimed(f, std::iter::once(h)));
                        r.expect(c, live, "hand-matches-nothing", || {
                            format!("{}: hand entry `{h}` matches no tracked file", class.name)
                        });
                    }
                }
                for (name, cg) in g {
                    r.expect(c, cg.unresolved.is_empty(), "unresolved", || {
                        format!("{name}: unresolved input(s) {:?}: the class always runs; resolve or record", &cg.unresolved[..cg.unresolved.len().min(3)])
                    });
                    let files: Vec<&String> = tracked
                        .iter()
                        // under scope_leaf_edits a .github/ claim takes effect (REQ-030,
                        // REQ-035, REQ-036), so it counts
                        .filter(|f| cg.claims_path(f) && !is_run_all(cfg, f))
                        .collect();
                    r.expect(c, !files.is_empty(), "claims-nothing", || {
                        format!("{name}: the graph claims no tracked file")
                    });
                    for f in files {
                        let v = classify::classify(&repo, cfg, std::slice::from_ref(f), g);
                        let ok = matches!(&v, Ok(v) if v.classes.get(name) == Some(&true));
                        let docs =
                            matches!(&v, Ok(v) if !v.run_all && v.classes.values().all(|b| !b));
                        // A file the docs rule treats as docs only selects nothing, by design.
                        r.expect(c, ok || docs, "input-not-selecting", || {
                            format!("{name}: graph input {f} does not select it")
                        });
                    }
                }
            }
            ("cargo-metadata", Some(g)) => cargo_metadata(&repo, cfg, g, &mut r),
            ("true-inputs", Some(_)) if !tracked_ok => {} // refused above
            ("true-inputs", Some(g)) => {
                for class in &cfg.classes {
                    for p in &class.true_inputs {
                        r.expect(c, tracked.contains(p), "true-input-untracked", || {
                            format!("{}: true input {p} is not a tracked file", class.name)
                        });
                        let v = classify::classify(&repo, cfg, std::slice::from_ref(p), g);
                        r.expect(
                            c,
                            matches!(&v, Ok(v) if v.classes.get(&class.name) == Some(&true)),
                            "false-skip",
                            || {
                                format!(
                                    "{p} is a true input of {} but does not select it",
                                    class.name
                                )
                            },
                        );
                        // ...and selects it because the graph claims it, not as an unknown path.
                        r.expect(c, g[&class.name].claims_path(p), "edge-lost", || {
                            format!("{p} selects {} only as an unknown path; the graph walk lost this edge", class.name)
                        });
                    }
                }
            }
            ("no-job", Some(_)) if !tracked_ok => {} // refused above
            ("no-job", Some(g)) => {
                for p in &cfg.no_job {
                    r.expect(c, tracked.contains(p), "no-job-untracked", || {
                        format!("no-job control {p} is not a tracked file")
                    });
                    let v = classify::classify(&repo, cfg, std::slice::from_ref(p), g);
                    r.expect(
                        c,
                        matches!(&v, Ok(v) if !v.run_all && v.classes.values().all(|b| !b)),
                        "selects-a-job",
                        || {
                            format!(
                                "{p} must select no class, got {:?}",
                                v.as_ref().map(|v| v
                                    .classes
                                    .iter()
                                    .filter(|x| *x.1)
                                    .map(|x| x.0.clone())
                                    .collect::<Vec<_>>())
                            )
                        },
                    );
                }
            }
            ("inert-overlap", Some(g)) => {
                for (name, cg) in g {
                    for claim in cg.claims.keys() {
                        let overlaps = classify::is_inert(cfg, claim)
                            || (claim.ends_with('/')
                                && cfg
                                    .inert_prefixes
                                    .iter()
                                    .any(|i| i.starts_with(claim.as_str())))
                            || (claim.ends_with('/')
                                && cfg
                                    .inert_files
                                    .iter()
                                    .any(|i| i.starts_with(claim.as_str())));
                        r.expect(c, !overlaps, "inert-overlap", || {
                            format!("{name}: graph input {claim} overlaps the inert list")
                        });
                    }
                }
            }
            ("not-read", Some(_)) if !tracked_ok => {} // refused above
            ("not-read", Some(g)) => {
                for class in &cfg.classes {
                    let Some(cg) = g.get(&class.name) else {
                        continue;
                    };
                    for n in &class.not_read {
                        let files: Vec<&String> = tracked
                            .iter()
                            .filter(|f| graph::claimed(f, std::iter::once(n)))
                            .collect();
                        r.expect(c, !files.is_empty(), "not-read-matches-nothing", || {
                            format!(
                                "{}: not_read entry `{n}` matches no tracked file",
                                class.name
                            )
                        });
                        let read = files.iter().find(|f| cg.claims_path(f));
                        r.expect(c, read.is_none(), "not-read-overlap", || {
                            format!(
                                "{}: not_read entry `{n}` covers {}, which the graph shows it reads",
                                class.name,
                                read.map_or("", |f| f.as_str())
                            )
                        });
                    }
                }
            }
            ("bazel-snapshot", Some(g)) => {
                for class in &cfg.classes {
                    if class.bazel_snapshot.is_some() {
                        let stale = g[&class.name]
                            .unresolved
                            .iter()
                            .any(|u| u.code == "bazel-snapshot-stale");
                        r.expect(c, !stale, "bazel-snapshot-stale", || {
                            format!(
                                "{}: the Bazel snapshot is stale; regenerate and commit it",
                                class.name
                            )
                        });
                    }
                }
            }
            ("depinfo", Some(g)) => {
                if dep_specs.is_empty() {
                    r.refuse(c, "no --depinfo <class>=<file.d> given");
                }
                for (class, file) in &dep_specs {
                    let path = if PathBuf::from(file).is_absolute() {
                        PathBuf::from(file)
                    } else {
                        root.join(file)
                    };
                    let text = match std::fs::read_to_string(&path) {
                        Ok(t) => t,
                        Err(e) => {
                            r.refuse(c, format!("{file}: {e}"));
                            continue;
                        }
                    };
                    let tracked = match repo.tracked() {
                        Ok(t) => t,
                        Err(e) => {
                            r.refuse(c, e);
                            continue;
                        }
                    };
                    let (inputs, lost) = depinfo_inputs(&root, &text, &tracked);
                    // what a build script wrote into a folder the class claims
                    let lost = lost
                        .into_iter()
                        .filter(|(p, _)| !(g[class].claims_path(p) && repo.is_file(p)));
                    let lost: Vec<String> = lost.map(|(_, why)| why).collect();
                    for why in &lost {
                        // a class that always runs cannot miss it
                        r.expect(
                            c,
                            !g[class].unresolved.is_empty(),
                            "depinfo-unplaced",
                            || format!("{class}: {why} ({file})"),
                        );
                    }
                    if inputs.is_empty() && lost.is_empty() {
                        r.refuse(c, format!("{file}: names no file of this repository (built in another directory?)"));
                    }
                    for p in inputs {
                        r.expect(c, is_run_all(cfg, &p) || g[class].claims_path(&p), "depinfo-unclaimed", || {
                            format!("{class}: rustc read {p} ({file}) but the graph does not claim it")
                        });
                    }
                }
            }
            _ => unreachable!(),
        }
    }

    let pass = r.failures.is_empty() && r.refused.is_empty();
    if format == "json" {
        let out = json!({
            "schema": crate::CHECK_SCHEMA,
            "pass": pass,
            "controls": r.n,
            "failures": r.failures,
            "refused": r.refused,
        });
        println!("{}", crate::log::json(&out));
    } else {
        for f in &r.failures {
            crate::log::out!(
                "  FAIL [{}] {}: {}",
                f["control"].as_str().unwrap_or(""),
                f["code"].as_str().unwrap_or(""),
                f["message"].as_str().unwrap_or("")
            );
        }
        for f in &r.refused {
            crate::log::out!(
                "  REFUSED [{}] {}",
                f["control"].as_str().unwrap_or(""),
                f["message"].as_str().unwrap_or("")
            );
        }
        crate::log::out!(
            "  {}/{} control(s) hold; {} refused",
            r.n - r.failures.len(),
            r.n,
            r.refused.len()
        );
    }
    if !r.failures.is_empty() {
        ExitCode::from(1)
    } else if !r.refused.is_empty() {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

/// The fail-open spot checks, shared with `check-workflows` gate (c): push,
/// merge_group, a pull request with no base, a base git cannot diff and an
/// empty diff must each select every class. One `(held, message)` per case.
pub fn fail_open_cases(root: &std::path::Path, cfg: &Config) -> Vec<(bool, String)> {
    let zero = "0".repeat(40);
    let mut cases: Vec<(Option<&str>, Option<&str>)> = vec![
        (Some("push"), None),
        (Some("merge_group"), Some("HEAD")),
        (Some("merge_group"), Some(zero.as_str())),
        (Some("merge_group"), None),
        (Some("pull_request"), Some("HEAD")),
        (Some("pull_request"), Some(zero.as_str())),
        (Some("pull_request"), None),
    ];
    // REQ-041: without the opt-in, a merge_group run with a real diff still
    // selects everything (the parent commit gives one when it exists)
    if !cfg.merge_group_classify
        && crate::gitrepo::diff_names(root, "HEAD~1", "HEAD").is_ok_and(|p| !p.is_empty())
    {
        cases.push((Some("merge_group"), Some("HEAD~1")));
    }
    cases
        .into_iter()
        .map(|(ev, base)| {
            let v = classify::git_mode(root, cfg, &cfg.path, ev, base, None);
            (
                v.run_all && v.classes.values().all(|b| *b),
                format!(
                    "event {ev:?} base {base:?}: expected everything selected, got {:?}",
                    v.reason
                ),
            )
        })
        .collect()
}

/// Repository-relative inputs named by a rustc dep-info file, and the paths
/// sieve cannot place, each with the reason. Absolute paths outside the
/// repository (toolchain, registry) and untracked build outputs under target/
/// are not inputs to classify.
pub fn depinfo_inputs(
    root: &std::path::Path,
    text: &str,
    tracked: &[String],
) -> (Vec<String>, Vec<(String, String)>) {
    let root_abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut out = std::collections::BTreeSet::new();
    let mut lost = std::collections::BTreeSet::new();
    let known = |p: &str| {
        let dir = format!("{p}/");
        tracked.iter().any(|t| t == p || t.starts_with(&dir))
    };
    for line in text.lines() {
        let Some((_, deps)) = split_rule(line) else {
            continue;
        };
        for tok in split_escaped(deps) {
            let p = PathBuf::from(&tok);
            let rel = if p.is_absolute() {
                let below = |p: &std::path::Path| {
                    let r = p.strip_prefix(&root_abs).or_else(|_| p.strip_prefix(root));
                    // `b/../a/x` is `a/x`
                    r.ok().and_then(|r| norm("", &crate::repo::slashed(r)))
                };
                // another name of the repository, through a link or `..`
                match below(&p).or_else(|| below(&p.canonicalize().ok()?)) {
                    Some(r) => r,
                    None => continue,
                }
            } else {
                match norm("", &tok) {
                    // rustc writes them relative to the folder cargo ran in
                    Some(r) if known(&r) || r.starts_with("target/") => r,
                    _ => {
                        let why = "is no tracked file seen from the repository's top folder";
                        lost.insert((tok.clone(), format!("{tok} {why}")));
                        continue;
                    }
                }
            };
            if rel.is_empty() {
                lost.insert((rel, "the whole repository is an input".to_string()));
            } else if !rel.starts_with("target/") || known(&rel) {
                out.insert(rel);
            }
        }
    }
    (out.into_iter().collect(), lost.into_iter().collect())
}

/// `target: deps` with the colon not part of a Windows drive or an escape.
fn split_rule(line: &str) -> Option<(&str, &str)> {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == b':' && (i + 1 == b.len() || b[i + 1] == b' ' || b[i + 1] == b'\t') {
            return Some((&line[..i], &line[i + 1..]));
        }
        i += 1;
    }
    None
}

fn split_escaped(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' if it.peek() == Some(&' ') => {
                cur.push(' ');
                it.next();
            }
            ' ' | '\t' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// cargo itself agrees: every package and target `cargo metadata` reports,
/// following path dependencies, is claimed by the walk.
fn cargo_metadata(repo: &Repo, cfg: &Config, g: &Graph, r: &mut Report) {
    // cargo and rustup would read, and quote, a file outside the repository
    for f in ["rust-toolchain", "rust-toolchain.toml", "Cargo.toml"] {
        if repo.path(f).is_symlink() && repo.read(f).is_err() {
            r.refuse(
                "cargo-metadata",
                format!("{f} is a link that leaves the repository"),
            );
            return;
        }
    }
    let root_abs = repo
        .root
        .canonicalize()
        .unwrap_or_else(|_| repo.root.clone());
    let rel = |p: &str| -> Option<String> {
        PathBuf::from(p)
            .strip_prefix(&root_abs)
            .ok()
            .map(crate::repo::slashed)
    };
    for class in &cfg.classes {
        let mut manifests = class.cargo.clone();
        for pat in &class.cargo_glob {
            manifests.extend(repo.glob(pat));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut todo: Vec<(String, bool)> = manifests.into_iter().map(|m| (m, true)).collect();
        while let Some((m, is_root)) = todo.pop() {
            if !seen.insert((m.clone(), is_root)) {
                continue;
            }
            let mut c = Command::new("cargo");
            c.args([
                "metadata",
                "--no-deps",
                "--offline",
                "--format-version",
                "1",
                "--manifest-path",
            ])
            .arg(repo.path(&m))
            .current_dir(&repo.root);
            let o = crate::run::output(&mut c, std::time::Duration::from_secs(120));
            let o = match o {
                Ok(o) => o,
                Err(e) => {
                    r.refuse("cargo-metadata", format!("cargo: {e}"));
                    return;
                }
            };
            if !o.status.success() {
                r.expect("cargo-metadata", false, "cargo-metadata-failed", || {
                    format!(
                        "cargo metadata {m}: {}",
                        // not the lines it quotes from a file
                        String::from_utf8_lossy(&o.stderr)
                            .lines()
                            .filter(|l| !l.contains('|'))
                            .collect::<Vec<_>>()
                            .join(" ")
                            .trim()
                            .chars()
                            .take(300)
                            .collect::<String>()
                    )
                });
                continue;
            }
            let meta: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
            if meta["packages"].as_array().is_none_or(Vec::is_empty) {
                r.expect("cargo-metadata", false, "cargo-metadata-failed", || {
                    format!("cargo metadata {m}: names no package")
                });
                continue;
            }
            // cargo lists every member of the workspace; a job on one of them
            // builds that one and what it depends on
            let own = meta["packages"].as_array().into_iter().flatten().any(|p| {
                let at = p["manifest_path"].as_str().and_then(rel);
                at.as_deref() == Some(m.as_str())
            });
            for pkg in meta["packages"].as_array().into_iter().flatten() {
                let Some(pm) = pkg["manifest_path"].as_str().and_then(rel) else {
                    continue;
                };
                if pm != m && (own || !is_root) {
                    continue;
                }
                r.expect("cargo-metadata", g[&class.name].claims_path(&pm), "cargo-unclaimed", || {
                    format!("{}: cargo metadata reports manifest {pm} but the walk does not claim it", class.name)
                });
                for t in pkg["targets"].as_array().into_iter().flatten() {
                    let kinds: Vec<&str> = t["kind"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|k| k.as_str())
                        .collect();
                    let compiled = is_root
                        || kinds.iter().any(|k| {
                            [
                                "lib",
                                "rlib",
                                "cdylib",
                                "staticlib",
                                "dylib",
                                "proc-macro",
                                "custom-build",
                            ]
                            .contains(k)
                        });
                    if !compiled {
                        continue;
                    }
                    let Some(src) = t["src_path"].as_str().and_then(rel) else {
                        continue;
                    };
                    r.expect("cargo-metadata", g[&class.name].claims_path(&src), "cargo-unclaimed", || {
                        format!("{}: cargo metadata reports target {} {src} (from {m}) but the walk does not claim it", class.name, kinds.join("/"))
                    });
                }
                for d in pkg["dependencies"].as_array().into_iter().flatten() {
                    if let Some(p) = d["path"].as_str().and_then(rel) {
                        if is_root || d["kind"].as_str() != Some("dev") {
                            let dm = if p.is_empty() {
                                "Cargo.toml".to_string()
                            } else {
                                format!("{p}/Cargo.toml")
                            };
                            todo.push((dm, false));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depinfo_parses_and_filters() {
        let root = std::env::temp_dir();
        let d = "target/x.d: ffi/src/lib.rs /rustup/core/lib.rs a\\ b.rs\n\nffi/src/lib.rs:\n";
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let tracked = s(&["a b.rs", "ffi/src/lib.rs", "target/t.rs"]);
        assert_eq!(
            depinfo_inputs(&root, d, &tracked),
            (s(&["a b.rs", "ffi/src/lib.rs"]), vec![])
        );
        // tracked below target/, relative to another folder, the top folder
        let top = root.canonicalize().unwrap();
        let d = format!(
            "x: target/t.rs target/o.rs src/lib.rs ../y {}/b/..\n",
            top.display()
        );
        let (inputs, lost) = depinfo_inputs(&root, &d, &tracked);
        assert_eq!(inputs, s(&["target/t.rs"]));
        assert_eq!(lost.len(), 3, "{lost:?}");
    }
}
