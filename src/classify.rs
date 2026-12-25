//! Classification: which classes a change set selects. Fails open: any doubt
//! selects every class.

use crate::config::Config;
use crate::graph::{self, Graph};
use crate::repo::{basename, dirname, Repo};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct Verdict {
    pub run_all: bool,
    /// What was looked at: `commits`, `paths` (a list, for tests), or `nothing`
    /// when everything runs without a look.
    pub compared: &'static str,
    pub reason: Option<String>,
    pub classes: BTreeMap<String, bool>,
    pub unknown_paths: Vec<String>,
    pub inputs_hash: Option<String>,
    /// Human-readable notes (unresolved classes); stderr only.
    pub notes: Vec<String>,
    /// Emit a GitHub `::warning::` (internal failures).
    pub warn: bool,
    /// class -> unresolved inputs as {code, input} (REQ-021); always in the JSON.
    pub unresolved: BTreeMap<String, Vec<serde_json::Value>>,
    /// class -> why it was selected: {path, claim, via} per changed path, or
    /// {unresolved} (REQ-020; printed with --explain).
    pub explain: BTreeMap<String, Vec<serde_json::Value>>,
}

impl Verdict {
    pub fn all(cfg: &Config, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Verdict {
            run_all: true,
            compared: "nothing",
            warn: reason.starts_with("internal:"),
            reason: Some(reason),
            classes: cfg.classes.iter().map(|c| (c.name.clone(), true)).collect(),
            unknown_paths: vec![],
            inputs_hash: None,
            notes: vec![],
            unresolved: BTreeMap::new(),
            explain: BTreeMap::new(),
        }
    }
}

pub fn is_run_all(cfg: &Config, p: &str) -> bool {
    run_all_except(cfg, p, None)
}

/// Whether `p` is a run-all path for a reason other than the run-all basename
/// `skip_base` (REQ-027 narrows only `Cargo.lock`). An entry the adopter wrote is
/// never skipped. In any case: a macOS runner reads `Sieve.yaml` as `sieve.yaml`.
fn run_all_except(cfg: &Config, p: &str, skip_base: Option<&str>) -> bool {
    let low = |s: &str| s.to_ascii_lowercase();
    let (p, own) = (low(p), &cfg.adopter_run_all_basenames);
    let base = basename(&p);
    // a link or submodule of that name replaces everything below it
    let prefix =
        |x: &String| p.starts_with(&low(x)) || x.strip_suffix('/').map(low) == Some(p.clone());
    cfg.run_all_prefixes.iter().any(prefix)
        || cfg.run_all_files.iter().any(|x| low(x) == p)
        || cfg
            .run_all_basenames
            .iter()
            .filter(|x| Some(x.as_str()) != skip_base || own.contains(x))
            .any(|x| low(x) == base)
        || crate::config::RUN_ALL_STEMS
            .iter()
            .any(|x| base.starts_with(&low(x)))
        || cfg.run_all_suffixes.iter().any(|x| p.ends_with(&low(x)))
        || p.split('/')
            .any(|c| cfg.run_all_dirs.iter().any(|d| low(d) == c))
}

pub fn is_inert(cfg: &Config, p: &str) -> bool {
    cfg.inert_prefixes.iter().any(|x| p.starts_with(x.as_str()))
        || cfg.inert_files.iter().any(|x| x == p)
}

/// Whether the head has no file `p`, in this spelling where the index says so.
fn gone(repo: &Repo, tracked: Option<&BTreeSet<String>>, p: &str) -> bool {
    std::fs::symlink_metadata(repo.path(p)).is_err()
        || match tracked {
            Some(t) => !t.contains(p),
            None => !listed(repo, p),
        }
}

/// Whether the folders on the way list every part of `p` in this spelling.
fn listed(repo: &Repo, p: &str) -> bool {
    let ends = p.match_indices('/').map(|(i, _)| i).chain([p.len()]);
    ends.map(|i| &p[..i]).all(|q| {
        repo.list(dirname(q))
            .iter()
            .any(|e| e.file_name().to_str() == Some(basename(q)))
    })
}

fn docs_candidate(p: &str) -> bool {
    let b = basename(p);
    p.ends_with(".md") || b.starts_with("LICENSE")
}

/// Which docs basenames some tracked non-markdown file names. One pass over
/// the tree for all candidates (the reference's per-file `git grep` took 50 s
/// for 1,200 .md files). A file that cannot be read counts as naming them all.
pub fn docs_named(
    repo: &Repo,
    cfg: &Config,
    candidates: &BTreeSet<String>,
) -> Result<BTreeSet<String>, String> {
    let mut named = BTreeSet::new();
    if candidates.is_empty() {
        return Ok(named);
    }
    let pats: Vec<&String> = candidates.iter().collect();
    let ac = aho_corasick::AhoCorasick::new(&pats).map_err(|e| format!("docs index: {e}"))?;
    for f in repo.tracked()? {
        if f.ends_with(".md") || f == cfg.path || cfg.docs_namer_exclude.contains(&f) {
            continue;
        }
        match repo.bytes(&f) {
            Ok(bytes) => {
                for m in ac.find_overlapping_iter(&bytes) {
                    named.insert(pats[m.pattern().as_usize()].clone());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {} // tracked but deleted in the worktree
            Err(_) => return Ok(candidates.clone()),
        }
        if named.len() == candidates.len() {
            break;
        }
    }
    Ok(named)
}

pub fn inputs_hash(cfg: &Config, g: &Graph) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(cfg.digest.as_bytes());
    for (c, cg) in g {
        h.update(b"\0class\0");
        h.update(c.as_bytes());
        for (claim, src) in &cg.claims {
            h.update(b"\0");
            h.update(claim.as_bytes());
            h.update(b"=");
            h.update(src.as_bytes());
        }
        for u in &cg.unresolved {
            h.update(b"\0unresolved\0");
            h.update(u.to_string().as_bytes());
        }
    }
    crate::repo::hex(&h.finalize())
}

/// REQ-027: `None` when `p` is not a nested `Cargo.lock` (the root one, or a
/// path that is run-all for another reason); `Ok` when a class's Cargo walk
/// claims it as its workspace's lockfile; otherwise why it still selects
/// everything.
fn nested_lock(repo: &Repo, cfg: &Config, p: &str, g: &Graph) -> Option<Result<(), String>> {
    if basename(p) != "Cargo.lock" || p == "Cargo.lock" {
        return None;
    }
    if run_all_except(cfg, p, Some("Cargo.lock")) {
        return None;
    }
    if !g
        .values()
        .any(|cg| cg.claims.get(p).is_some_and(|s| *s == "cargo-lock"))
    {
        return Some(Err(
            "no class's Cargo walk reaches the workspace that owns it".into(),
        ));
    }
    if let Err(why) = members_claimed(repo, p, g) {
        return Some(Err(why));
    }
    match bazel_names(repo, p) {
        Ok(None) => Some(Ok(())),
        Ok(Some(f)) => Some(Err(format!(
            "{f} names it (a crate_universe lockfile feeds Bazel targets sieve does not trace to it, DD-009)"
        ))),
        Err(e) => Some(Err(e)),
    }
}

/// Every package that builds with lockfile `p` (each tracked manifest under
/// its directory whose Cargo workspace is that directory's) is claimed by
/// some class, so the selection covers every build the lock pins. A member
/// list reaching outside the directory fails.
fn members_claimed(repo: &Repo, p: &str, g: &Graph) -> Result<(), String> {
    let dir = dirname(p);
    let root = format!("{dir}/Cargo.toml");
    let doc: toml::Value = repo
        .read(&root)
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .ok_or_else(|| format!("{root} does not read as TOML"))?;
    let outside = doc
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .is_some_and(|m| {
            m.iter()
                .filter_map(toml::Value::as_str)
                .any(|s| s.split('/').any(|c| c == "..") || s.starts_with('/'))
        });
    if outside {
        return Err(format!("{root} lists a member outside its directory"));
    }
    let prefix = format!("{dir}/");
    for f in repo.tracked()? {
        if !f.starts_with(&prefix) || basename(&f) != "Cargo.toml" || f == root {
            continue;
        }
        // a member as Cargo decides it, or (to fail open) by nearest root
        let member = graph::cargo_workspace_of(repo, &f).as_deref() == Some(root.as_str())
            || graph::nearest_workspace_of(repo, &f).as_deref() == Some(root.as_str());
        if !member {
            continue;
        }
        if !g.values().any(|cg| cg.claims_path(&f)) {
            return Err(format!("workspace member {f} is claimed by no class"));
        }
    }
    Ok(())
}

/// The first tracked Bazel or Nix file that may name lockfile `p`. Files:
/// BUILD, MODULE.bazel*, WORKSPACE*, and anything ending in .bazel, .bzl,
/// .star or .nix. A file may name `p` when it contains the path; a label for
/// it from any package above it (`//:a/b/Cargo.lock`, `//a:b/Cargo.lock`,
/// `//a/b:Cargo.lock`); both `Cargo.lock` and the directory (a label built
/// by concatenation); or, for a BUILD file at or above its directory, `.lock`
/// at all (a relative label or a glob such as `*.lock`). Over-matching only
/// selects more.
fn bazel_names(repo: &Repo, p: &str) -> Result<Option<String>, String> {
    let parts: Vec<&str> = p.split('/').collect();
    let labels: Vec<String> = (0..parts.len())
        .map(|i| format!("//{}:{}", parts[..i].join("/"), parts[i..].join("/")))
        .collect();
    let dir = dirname(p);
    for f in repo.tracked()? {
        let b = basename(&f);
        let build = b == "BUILD" || (b.starts_with("BUILD.") && b.ends_with(".bazel"));
        let nix = b.ends_with(".nix");
        if !(build
            || b.starts_with("MODULE.bazel")
            || b.starts_with("WORKSPACE")
            || b.ends_with(".bazel")
            || b.ends_with(".bzl")
            || b.ends_with(".star")
            || b.ends_with(".nix"))
        {
            continue;
        }
        let text = match repo.bytes(&f) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("read {f}: {e}")),
        };
        let fdir = dirname(&f);
        let above = fdir.is_empty() || dir == fdir || dir.starts_with(&format!("{fdir}/"));
        if text.contains(p)
            || labels.iter().any(|l| text.contains(l.as_str()))
            || ((build || nix) && above && text.contains(".lock"))
            || (nix && nix_paths(&text, fdir).iter().any(|r| r == p))
            // a label built by concatenation: "//dir" + ":Cargo.lock"
            || (text.contains("Cargo.lock") && text.contains(dir))
        {
            return Ok(Some(f));
        }
    }
    Ok(None)
}

/// Classify an explicit change set against a derived graph.
pub fn classify(
    repo: &Repo,
    cfg: &Config,
    changed: &[String],
    g: &Graph,
) -> Result<Verdict, String> {
    let changed: Vec<String> = changed.iter().filter(|c| !c.is_empty()).cloned().collect();
    if changed.is_empty() {
        return Ok(Verdict::all(cfg, "no changed paths"));
    }
    let mut v = Verdict {
        run_all: false,
        compared: "nothing",
        reason: None,
        classes: cfg
            .classes
            .iter()
            .map(|c| (c.name.clone(), false))
            .collect(),
        unknown_paths: vec![],
        inputs_hash: Some(inputs_hash(cfg, g)),
        notes: vec![],
        warn: false,
        unresolved: BTreeMap::new(),
        explain: BTreeMap::new(),
    };
    for (c, cg) in g {
        if !cg.unresolved.is_empty() {
            v.unresolved
                .insert(c.clone(), cg.unresolved.iter().map(|u| u.json()).collect());
            v.explain.entry(c.clone()).or_default().extend(
                cg.unresolved
                    .iter()
                    .map(|u| serde_json::json!({"unresolved": u.json()})),
            );
        }
        if let Some(u) = cg.unresolved.first() {
            v.classes.insert(c.clone(), true);
            v.notes
                .push(format!("{c}: unresolved input ({u}); always runs"));
        }
    }
    let candidates: BTreeSet<String> = changed
        .iter()
        .filter(|p| docs_candidate(p))
        .map(|p| basename(p).to_string())
        .collect();
    let named = docs_named(repo, cfg, &candidates)?;
    let tracked: Option<BTreeSet<String>> = match repo.git || repo.root.join(".git").exists() {
        _ if repo.commit.is_some() => Some(repo.tracked()?.into_iter().collect()),
        // the component cannot read the index
        true if !cfg!(target_os = "wasi") => {
            let t = crate::gitrepo::index_paths(&repo.root)?;
            let lost = |p: &&String| {
                std::fs::symlink_metadata(repo.root.join(p)).is_err() && !changed.contains(p)
            };
            if let Some(p) = t.iter().find(lost) {
                let why = format!("incomplete checkout: {p} is not there");
                return Ok(Verdict::all(cfg, why));
            }
            Some(t.into_iter().collect())
        }
        _ => None,
    };
    let mut run_all: Option<String> = None;
    for p in &changed {
        // A control character could forge a workflow command in the log.
        let malformed = p.starts_with('/')
            || p.chars().any(char::is_control)
            || p.split('/').any(|c| c == ".." || c == "." || c.is_empty());
        if malformed {
            v.unknown_paths.push(p.clone());
            run_all.get_or_insert_with(|| {
                format!("run-all path: {p} is not a repository-relative path")
            });
            continue;
        }
        // The graph is that of the head, which has nothing to follow to a
        // file that is gone (the old name of a renamed one included).
        // Two spellings of a name beyond ASCII can open the same file.
        let gone = gone(repo, tracked.as_ref(), p);
        if !is_inert(cfg, p) && (gone || !p.is_ascii()) {
            let via = if gone { "deleted" } else { "name-not-ascii" };
            for (c, cg) in g.iter() {
                if cg.claims.values().any(|src| *src != "hand") {
                    v.explain
                        .entry(c.clone())
                        .or_default()
                        .push(serde_json::json!({"path": p, "claim": p, "via": via}));
                    v.classes.insert(c.clone(), true);
                }
            }
        }
        if is_run_all(cfg, p) {
            if let Some(r) = nested_lock(repo, cfg, p, g) {
                match r {
                    Ok(()) => {
                        // Every class that claims it, and every class that
                        // claims anything inside its workspace: the lock pins
                        // every member's build, walked or hand-claimed.
                        let ws = format!("{}/", dirname(p));
                        for (c, cg) in g.iter() {
                            let inside = cg.claims.keys().find(|k| k.starts_with(&ws));
                            if let Some((claim, via)) = cg.claim_of(p) {
                                v.explain.entry(c.clone()).or_default().push(
                                    serde_json::json!({"path": p, "claim": claim, "via": via}),
                                );
                            } else if let Some(k) = inside {
                                v.explain.entry(c.clone()).or_default().push(
                                    serde_json::json!({"path": p, "claim": k, "via": "cargo-lock-workspace"}),
                                );
                            } else {
                                continue;
                            }
                            v.classes.insert(c.clone(), true);
                        }
                        let hit = |c: &str| {
                            g.get(c).is_some_and(|cg| {
                                cg.claims_path(p) || cg.claims.keys().any(|k| k.starts_with(&ws))
                            })
                        };
                        select_unlisted(cfg, p, hit, &mut v);
                    }
                    Err(why) => {
                        run_all.get_or_insert_with(|| {
                            format!("run-all path: {p} is a nested Cargo.lock that is not scoped: {why}")
                        });
                    }
                }
                continue;
            }
            run_all.get_or_insert_with(|| {
                format!("run-all path: {p} is CI, toolchain, build-system or sieve config")
            });
            continue;
        }
        let hits: Vec<&String> = g
            .iter()
            .filter(|(_, cg)| cg.claims_path(p))
            .map(|(c, _)| c)
            .collect();
        for c in &hits {
            if let Some((claim, via)) = g[*c].claim_of(p) {
                v.explain
                    .entry((*c).clone())
                    .or_default()
                    .push(serde_json::json!({"path": p, "claim": claim, "via": via}));
            }
            v.classes.insert((*c).clone(), true);
        }
        // That another class claims the path does not show that this one does
        // not read it: its graph can miss an input. Only the class's own
        // `not_read` list says so.
        if !is_inert(cfg, p) {
            select_unlisted(cfg, p, |c| hits.iter().any(|h| *h == c), &mut v);
        }
        if is_inert(cfg, p) {
            if !hits.is_empty() {
                run_all.get_or_insert_with(|| {
                    format!("run-all path: {p} is inert AND an input of {hits:?}")
                });
            }
            continue;
        }
        if hits.is_empty() {
            let listed = !cfg.classes.is_empty()
                && cfg
                    .classes
                    .iter()
                    .all(|c| graph::claimed(p, c.not_read.iter()));
            // A .md file is no safer than another: a tool that walks a folder
            // reads it without its name standing anywhere. The search for the
            // name can only add runs.
            if listed && !(docs_candidate(p) && named.contains(basename(p))) {
                continue;
            }
            v.unknown_paths.push(p.clone());
            run_all.get_or_insert_with(|| {
                if listed {
                    format!("run-all path: every class lists {p} in not_read, but another file names it")
                } else {
                    format!("run-all path: {p} is claimed by no class")
                }
            });
        }
    }
    if let Some(r) = run_all {
        let unknown = std::mem::take(&mut v.unknown_paths);
        let notes = std::mem::take(&mut v.notes);
        let hash = v.inputs_hash.take();
        let unresolved = std::mem::take(&mut v.unresolved);
        let explain = std::mem::take(&mut v.explain);
        v = Verdict::all(cfg, r);
        v.unknown_paths = unknown;
        v.notes = notes;
        v.inputs_hash = hash;
        v.unresolved = unresolved;
        v.explain = explain;
    }
    Ok(v)
}

/// Selects each class that neither claims `p` (`hit`) nor lists it in its
/// `not_read`: nothing shows that it does not read the file.
fn select_unlisted(cfg: &Config, p: &str, hit: impl Fn(&str) -> bool, v: &mut Verdict) {
    for c in cfg.classes.iter().filter(|c| !hit(&c.name)) {
        if !graph::claimed(p, c.not_read.iter()) {
            v.explain
                .entry(c.name.clone())
                .or_default()
                .push(serde_json::json!({"path": p, "claim": "not listed", "via": "not_read"}));
            v.classes.insert(c.name.clone(), true);
        }
    }
}

/// Derive the graph, then classify; a graph that cannot be derived selects all.
pub fn classify_paths(repo: &Repo, cfg: &Config, changed: &[String]) -> Verdict {
    if changed.iter().all(|c| c.trim().is_empty()) {
        return Verdict::all(cfg, "no changed paths");
    }
    match graph::derive(repo, cfg) {
        Ok(g) => classify(repo, cfg, changed, &g)
            .unwrap_or_else(|e| Verdict::all(cfg, format!("internal: {e}"))),
        Err(e) => Verdict::all(
            cfg,
            format!(
                "internal: build graph unreadable: {}: {}",
                e.code, e.message
            ),
        ),
    }
}

/// git mode: classify `base...head` for a pull_request event; anything else
/// (another event, no base, a failed or empty diff) selects everything.
pub fn git_mode(
    root: &std::path::Path,
    disk: &Config,
    cfg_arg: &str,
    event: Option<&str>,
    base: Option<&str>,
    head: Option<&str>,
) -> Verdict {
    let ev = event.unwrap_or("");
    let head = head.unwrap_or("HEAD");
    // The classes and all rules are those of the head commit. The file on disk
    // names the classes only where everything runs because the commit's cannot
    // be read.
    let commit = if cfg!(target_os = "wasi") {
        Err("not read".to_string())
    } else {
        crate::snapshot::Head::open(root, head)
            .map_err(|e| format!("cannot read the commit {head}: {e}"))
            .and_then(|h| match committed(&h, cfg_arg) {
                Ok(c) => Ok((h, c)),
                Err(e) => Err(format!("the config in the commit {head}: {e}")),
            })
    };
    let cfg = commit.as_ref().map_or(disk, |(_, c)| c).clone();
    // REQ-041: a merge_group run is classified like a pull request only when
    // the config opts in; its base is merge_group.base_sha, its head HEAD.
    if ev != "pull_request" && !(ev == "merge_group" && cfg.merge_group_classify) {
        let what = if ev.is_empty() { "<none>" } else { ev };
        let why = match ev {
            "merge_group" => " (merge_group.classify is off)",
            _ => "",
        };
        return Verdict::all(&cfg, format!("event {what} is not pull_request{why}"));
    }
    let base = base.unwrap_or("").trim();
    if base.is_empty() {
        return Verdict::all(&cfg, "no base sha");
    }
    // gix reads loose objects and packs through mmap, which WASI lacks: fail
    // open with the reason on stdout (plant's controls read it), instead of
    // failing deep inside gix (REQ-031).
    if cfg!(target_os = "wasi") {
        return Verdict::all(
            &cfg,
            "git mode is unsupported in the WASI component (gix reads objects through mmap); pass the changed paths with --paths or --paths-file",
        );
    }
    let snap = match commit {
        Ok((h, _)) => h
            .against(base)
            .map_err(|e| format!("cannot compare {base} with {head}: {e}")),
        Err(e) => Err(e),
    };
    let snap = match snap {
        Ok(s) => s,
        Err(e) => return Verdict::all(&cfg, e),
    };
    let mut v = if snap.changed.is_empty() {
        Verdict::all(&cfg, "empty diff")
    } else {
        let repo = Repo {
            root: snap.root.clone(),
            git: false,
            commit: Some(snap.tree.clone()),
            names: None,
        };
        classify_paths(&repo, &cfg, &snap.changed)
    };
    v.compared = "commits";
    v
}

/// The config in the head commit: a plain file of it, named by its path there.
fn committed(head: &crate::snapshot::Head, arg: &str) -> Result<Config, String> {
    let name = arg.strip_prefix("./").unwrap_or(arg);
    if !crate::config::valid_rel(name) {
        return Err(format!("`{arg}` is not the path of a file in the commit"));
    }
    // DD-010: the YAML form wins where both are there
    let yaml = crate::config::other_format(name);
    let mut found = None;
    if name.ends_with(".toml") {
        found = head.text(&yaml)?.map(|t| (yaml, t));
    }
    if found.is_none() {
        found = head.text(name)?.map(|t| (name.to_string(), t));
    }
    let (name, text) = found.ok_or(format!("{name} is not there"))?;
    crate::config::parse(&text, &name).map_err(|e| format!("invalid config: {e}"))
}

/// Relative paths (`./x`, `../x`) in a Nix file, resolved against its
/// directory `fdir`; a path that leaves the repository is dropped.
fn nix_paths(text: &str, fdir: &str) -> Vec<String> {
    let re = regex::Regex::new(r#"(?:^|[\s=(\[{;:"'])(\.\.?/[A-Za-z0-9._/+-]+)"#).unwrap();
    re.captures_iter(text)
        .filter_map(|c| crate::repo::norm(fdir, &c[1]))
        .collect()
}
