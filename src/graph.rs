//! Derive each class's inputs from the build graph at the checked-out head.
//!
//! A `GraphError` means the graph cannot be derived at all: classification
//! then selects everything. An `unresolved` entry means one class has an
//! input sieve cannot name: that class always runs.

use crate::config::{Class, Config};
use crate::lex::{lex, unescape};
use crate::repo::{basename, dirname, norm, Names, Repo};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use toml::Value;

#[derive(Debug)]
pub struct GraphError {
    /// A stable machine code (`manifest-unparseable`, `bazel-srcs-not-literal`, ...).
    pub code: &'static str,
    pub message: String,
}

impl GraphError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        GraphError {
            code,
            message: message.into(),
        }
    }
}

/// Where an edge came from, as `sieve graph` reports it.
pub type Source = &'static str;

#[derive(Debug, Default, Clone)]
pub struct ClassGraph {
    /// claim -> source. A claim ending in `/` covers a directory.
    pub claims: BTreeMap<String, Source>,
    pub unresolved: Vec<Unresolved>,
    /// Format strings already looked up, with the package folder.
    formats: BTreeSet<(String, String)>,
}

/// An input the derivation knows it cannot see: the class always runs.
#[derive(Debug, Clone)]
pub struct Unresolved {
    /// A stable code (REQ-021): include-unresolved, include-dir-unresolved,
    /// include-alias, path-attr-unresolved, cargo-replacement, bazel-glob,
    /// incbin-unresolved, symlink-outside, source-unreadable, generate-unbalanced,
    /// generate-path-not-literal, bazel-label-leaves-repo, bazel-dep-no-build,
    /// bazel-snapshot-stale, cargo-config-include, build-rs-whole-repository,
    /// source-too-complex, names-too-long.
    pub code: &'static str,
    pub input: String,
}

impl Unresolved {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({"code": self.code, "input": self.input})
    }
}

impl std::fmt::Display for Unresolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.input)
    }
}

impl ClassGraph {
    fn unresolve(&mut self, code: &'static str, input: String) {
        self.unresolved.push(Unresolved { code, input });
    }

    fn add(&mut self, claim: String, src: Source) {
        self.claims.entry(claim).or_insert(src);
    }
    pub fn claims_path(&self, p: &str) -> bool {
        self.claim_of(p).is_some()
    }
    /// The claim that covers `p` and the edge it came from, if any.
    pub fn claim_of(&self, p: &str) -> Option<(&String, &Source)> {
        // a claim without `/` can name a folder that is gone or spelled
        // differently here: it covers what lies below it too
        let above = p
            .match_indices('/')
            .flat_map(|(i, _)| [p[..=i].to_string(), p[..i].to_string()]);
        // a changed link or submodule changes every file read through it
        let inside = format!("{p}/");
        let below = || {
            let next = self.claims.range(inside.clone()..).next();
            next.filter(|(c, _)| c.starts_with(&inside))
        };
        above
            .chain([p.to_string()])
            .find_map(|c| self.claims.get_key_value(&c))
            .or_else(below)
    }
}

pub fn claimed<'a>(p: &str, claims: impl IntoIterator<Item = &'a String>) -> bool {
    claims.into_iter().any(|c| {
        if c.ends_with('/') {
            // the bare directory path too: a submodule (gitlink) bump diffs as `dir`
            p.starts_with(c.as_str()) || p == &c[..c.len() - 1]
        } else {
            p == c
        }
    })
}

pub type Graph = BTreeMap<String, ClassGraph>;

/// Test hook: SIEVE_FAULT=toml makes every manifest unparseable, SIEVE_FAULT=panic
/// panics in the walk. Both can only make sieve select MORE (fail open).
fn fault(kind: &str) -> bool {
    std::env::var("SIEVE_FAULT")
        .map(|v| v.split(',').any(|k| k == kind))
        .unwrap_or(false)
}

pub fn derive(repo: &Repo, cfg: &Config) -> Result<Graph, GraphError> {
    if fault("panic") {
        panic!(
            "SIEVE_FAULT={}",
            std::env::var("SIEVE_FAULT").unwrap_or_default()
        );
    }
    // who needs the index itself refuses without it; a walk lists more
    let tracked = repo.tracked().unwrap_or_else(|_| repo.walk(""));
    let repo = &Repo {
        root: repo.root.clone(),
        git: repo.git,
        commit: repo.commit.clone(),
        names: Some(Names::new(&tracked).with_unfetched(&repo.root, &tracked)),
    };
    let mut g = Graph::new();
    for class in &cfg.classes {
        let one = derive_class(repo, cfg, class);
        if repo.names.as_ref().is_some_and(Names::late) {
            let why = "the walk took too long, so its result is not used";
            return Err(GraphError::new("too-slow", why.to_string()));
        }
        if let Some(d) = repo.names.as_ref().and_then(|n| n.unlisted.take()) {
            let why = format!("{d}: this folder cannot be listed");
            return Err(GraphError::new("folder-unreadable", why));
        }
        g.insert(class.name.clone(), one?);
    }
    Ok(g)
}

/// The other spellings of what the class claims: on macOS and Windows
/// `Docs/x` opens `docs/x`.
fn follow_case(names: &Names, cg: &mut ClassGraph) {
    let more: Vec<String> = cg
        .claims
        .iter()
        .filter(|(_, src)| **src != "hand")
        .flat_map(|(c, _)| names.spellings(c).filter(move |x| *x != c))
        .filter(|x| !cg.claims.contains_key(*x))
        .cloned()
        .collect();
    for c in more {
        cg.add(c, "other-case");
    }
}

fn derive_class(repo: &Repo, cfg: &Config, class: &Class) -> Result<ClassGraph, GraphError> {
    let mut cg = ClassGraph::default();
    let mut w = CargoWalk {
        repo,
        seen: BTreeSet::new(),
        todo: Vec::new(),
        docs: BTreeMap::new(),
        configs: BTreeSet::new(),
    };
    let mut manifests: Vec<String> = class.cargo.clone();
    for pat in &class.cargo_glob {
        let found = repo.glob(pat);
        if found.is_empty() {
            return Err(GraphError::new(
                "glob-matches-nothing",
                format!("{}: {pat} matches nothing", class.name),
            ));
        }
        manifests.extend(found);
    }
    w.todo
        .extend(manifests.into_iter().rev().map(|m| (m, true)));
    // a list, not recursion: a long chain must not use up the stack
    while let Some((m, as_root)) = w.todo.pop() {
        w.walk(&m, as_root, &mut cg)?;
    }
    for z in &class.zephyr {
        walk_zephyr(repo, cfg, z, &mut cg)?;
    }
    let mut bazel_seen = BTreeSet::new();
    let mut builds: Vec<String> = class.bazel_build.clone();
    while let Some(b) = builds.pop() {
        if bazel_seen.insert(b.clone()) {
            match bazel_walk(repo, &b, &mut cg) {
                Ok(next) => builds.extend(next),
                Err(e) if class.bazel_build.contains(&b) => return Err(e),
                // reached through another package: only this class is unsure
                Err(e) => cg.unresolve(e.code, e.message),
            }
        }
    }
    if let Some(s) = &class.bazel_snapshot {
        bazel_snapshot(repo, s, &mut cg)?;
    }
    for h in &class.hand {
        cg.add(h.clone(), "hand");
    }
    let mut read = BTreeSet::new();
    loop {
        let before = cg.claims.len();
        follow_c_includes(repo, &mut read, &mut cg);
        follow_symlinks(repo, &mut cg);
        if let Some(n) = &repo.names {
            follow_case(n, &mut cg);
            if n.too_many && cg.unresolved.is_empty() {
                let all = "the names of the tracked files together";
                cg.unresolve("names-too-long", all.to_string());
            }
        }
        if cg.claims.len() == before {
            not_fetched(repo, &mut cg);
            not_plain(repo, &mut cg);
            return Ok(cg);
        }
    }
}

/// A commit with a link, a submodule or an entry of unknown kind: sieve does not
/// look behind it, and a tool can look for it without its name standing
/// anywhere (`.cargo`, a member pattern). So every class with a graph runs, and
/// one with `hand` entries alone when an entry touches it.
fn not_plain(repo: &Repo, cg: &mut ClassGraph) {
    let Some(c) = &repo.commit else { return };
    if let Some(p) = &c.filter {
        if cg.claims.values().any(|s| *s != "hand") {
            let why = format!("{p}: sets a filter, so a file can differ from its commit");
            cg.unresolve("git-filter", why);
        }
    }
    let graph = cg.claims.values().any(|s| *s != "hand");
    let touched = |p: &&String| graph || cg.claims_path(p);
    if let Some(p) = c.odd.iter().find(touched) {
        let why = format!("{p}: a link, a submodule or an unknown kind of file");
        cg.unresolve("not-a-plain-file", why);
    }
}

/// A claim on a submodule that is not fetched: its files, and what they read,
/// are not known.
fn not_fetched(repo: &Repo, cg: &mut ClassGraph) {
    let Some(n) = &repo.names else { return };
    let mut found = BTreeSet::new();
    for sub in &n.unfetched {
        let inside = format!("{sub}/");
        let reads = |(c, src): (&String, &Source)| {
            *src != "hand" && (c == sub || c.starts_with(&inside) || covers(c, sub))
        };
        if cg.claims.iter().any(reads) {
            found.insert(sub.clone());
        }
    }
    for sub in found {
        let why = format!("{sub}: this submodule is not fetched");
        cg.unresolve("submodule-not-fetched", why);
    }
}

fn covers(claim: &str, p: &str) -> bool {
    claim.ends_with('/') && p.starts_with(claim)
}

// ── Cargo ──────────────────────────────────────────────────────────────────

struct CargoWalk<'a> {
    /// The cargo config files read so far.
    configs: BTreeSet<String>,
    repo: &'a Repo,
    seen: BTreeSet<(String, bool)>,
    /// manifests still to walk, and whether each is a root of the class
    todo: Vec<(String, bool)>,
    /// manifests of workspace roots, each parsed once
    docs: BTreeMap<String, std::rc::Rc<Value>>,
}

fn load_toml(repo: &Repo, rel: &str) -> Result<Value, GraphError> {
    let text = repo
        .read(rel)
        .map_err(|e| GraphError::new("manifest-unreadable", format!("{rel}: {e}")))?;
    if fault("toml") {
        return Err(GraphError::new(
            "manifest-unparseable",
            format!("{rel}: SIEVE_FAULT=toml"),
        ));
    }
    toml::from_str(&text).map_err(|e| {
        GraphError::new(
            "manifest-unparseable",
            format!("{rel}: {}", e.to_string().lines().next().unwrap_or("")),
        )
    })
}

const DEP_KEYS: &[&str] = &[
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
];

/// (is_dev, name, spec) for every dependency table in a manifest.
fn dep_tables(doc: &Value) -> Vec<(bool, &String, &Value)> {
    fn push<'v>(out: &mut Vec<(bool, &'v String, &'v Value)>, t: &'v Value) {
        for k in DEP_KEYS {
            if let Some(tab) = t.get(*k).and_then(Value::as_table) {
                for (n, spec) in tab {
                    out.push((k.starts_with("dev"), n, spec));
                }
            }
        }
    }
    let mut out = Vec::new();
    push(&mut out, doc);
    if let Some(targets) = doc.get("target").and_then(Value::as_table) {
        for t in targets.values() {
            push(&mut out, t);
        }
    }
    if let Some(ws) = doc
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(Value::as_table)
    {
        for (n, spec) in ws {
            out.push((false, n, spec));
        }
    }
    out
}

/// The package table, also under the old name cargo still accepts.
fn package(doc: &Value) -> Option<&Value> {
    doc.get("package").or_else(|| doc.get("project"))
}

/// The files a cargo config includes, each relative to it: a path, a table with
/// `path`, or a list of these. `None` for one that names no path.
pub fn config_includes(doc: &Value) -> Vec<Option<&str>> {
    let one = |v: &'_ Value| -> bool { v.is_str() || v.is_table() };
    match doc.get("include") {
        None => vec![],
        Some(Value::Array(a)) => a.iter().map(included).collect(),
        Some(v) if one(v) => vec![included(v)],
        Some(_) => vec![None],
    }
}

fn included(v: &Value) -> Option<&str> {
    v.as_str().or_else(|| v.get("path").and_then(Value::as_str))
}

/// The `path` of every entry of `[patch]` and `[replace]`: what Cargo builds
/// in place of a registry or git crate, for the whole workspace.
fn replacements(doc: &Value) -> Vec<&Value> {
    let tables = |k: &str| doc.get(k).and_then(Value::as_table).into_iter();
    let patch = tables("patch").flat_map(|t| t.values().filter_map(Value::as_table));
    patch
        .chain(tables("replace"))
        .flat_map(|t| t.values())
        .filter_map(|spec| spec.get("path"))
        .collect()
}

/// The `path` of a dependency spec. A path that is not a string is an error:
/// sieve cannot know what the dependency compiles from.
fn dep_path<'v>(
    manifest: &str,
    name: &str,
    spec: &'v Value,
) -> Result<Option<&'v str>, GraphError> {
    match spec.get("path") {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(other) => Err(GraphError::new(
            "manifest-invalid",
            format!("{manifest}: dependency `{name}` has a path that is not a string ({other})"),
        )),
    }
}

impl CargoWalk<'_> {
    fn walk(
        &mut self,
        manifest: &str,
        as_root: bool,
        cg: &mut ClassGraph,
    ) -> Result<(), GraphError> {
        if !self.seen.insert((manifest.to_string(), as_root)) {
            return Ok(());
        }
        let repo = self.repo;
        let doc = load_toml(repo, manifest)?;
        let mdir = dirname(manifest).to_string();
        cg.add(manifest.to_string(), "cargo");
        let pkg = package(&doc);

        // The enclosing workspace root's manifest shapes this build too.
        let ws_root = enclosing_workspace(repo, &mdir, &doc);
        if let Some(wr) = &ws_root {
            if wr != manifest {
                cg.add(wr.clone(), "cargo");
            }
        }
        // REQ-027: the lockfile of the workspace Cargo really uses (exclude
        // honoured) pins this build; the root Cargo.lock stays built-in
        // run-all. Only from a root walk: a crate reached as a path dependency
        // builds with its dependant's lock, not its own workspace's.
        if as_root {
            // A package with no [workspace] in it or above it is its own
            // workspace root, and the lock beside it pins its build (cargo-fuzz
            // crates, standalone tools).
            let cw = cargo_workspace(repo, &mdir, &doc)
                .or_else(|| pkg.is_some().then(|| manifest.to_string()));
            if let Some(w) = cw.as_ref().filter(|w| *w != manifest) {
                cg.add(w.clone(), "cargo");
            }
            // Only the workspace root's [patch] and [replace] count.
            if let Some(w) = &cw {
                let wdoc = if w == manifest {
                    doc.clone()
                } else {
                    load_toml(repo, w)?
                };
                for p in replacements(&wdoc) {
                    self.replacement(w, dirname(w), p, cg);
                }
            }
            // .cargo/config.toml of the package's directory and those above it
            let mut d = mdir.as_str();
            loop {
                for name in ["config.toml", "config"] {
                    let f = format!("{d}/.cargo/{name}");
                    let f = f.trim_start_matches('/');
                    if repo.is_file(f) {
                        self.config(f, cg)?;
                    }
                }
                if d.is_empty() {
                    break;
                }
                d = dirname(d);
            }
            if let Some(cw) = cw.filter(|w| w != "Cargo.toml") {
                let lock = format!("{}/Cargo.lock", dirname(&cw));
                if repo.is_file(&lock) {
                    cg.add(lock, "cargo-lock");
                }
            }
        }

        let mut rs_roots: Vec<String> = Vec::new();
        // Crate roots: a target root resolves `mod x;` in its own directory.
        let mut target_roots: BTreeSet<String> = BTreeSet::new();
        let mut explicit: Vec<String> = Vec::new();
        for kind in ["lib", "bin", "test", "bench", "example"] {
            let items: Vec<&Value> = match doc.get(kind) {
                Some(Value::Array(a)) => a.iter().collect(),
                Some(t @ Value::Table(_)) => vec![t],
                _ => vec![],
            };
            for t in items {
                if let Some(p) = t.get("path").and_then(Value::as_str) {
                    if kind == "lib" || as_root {
                        explicit.push(p.to_string());
                    }
                }
            }
        }
        if pkg.is_some() {
            if !mdir.is_empty() {
                // A crate in its own directory is claimed whole.
                cg.add(format!("{mdir}/"), "cargo");
                rs_roots.extend(repo.walk(&mdir).into_iter().filter(|f| f.ends_with(".rs")));
            } else {
                // The repository-root package shares its directory with
                // everything, so its targets are claimed one by one.
                let has_lib_path = doc.get("lib").and_then(|l| l.get("path")).is_some();
                if !has_lib_path && repo.is_file("src/lib.rs") {
                    explicit.push("src/lib.rs".into());
                }
                if as_root {
                    let auto = [
                        ("bin", "src/bin"),
                        ("test", "tests"),
                        ("bench", "benches"),
                        ("example", "examples"),
                    ];
                    for (kind, d) in auto {
                        let off = pkg
                            .and_then(|p| p.get(format!("auto{kind}s")))
                            .and_then(Value::as_bool)
                            == Some(false);
                        if off || !repo.is_dir(d) {
                            continue;
                        }
                        let mut ents: Vec<_> = repo
                            .list(d)
                            .iter()
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect();
                        ents.sort();
                        for e in ents {
                            let p = format!("{d}/{e}");
                            if e.ends_with(".rs") {
                                explicit.push(p);
                            } else if repo.is_file(&format!("{p}/main.rs")) {
                                explicit.push(format!("{p}/main.rs"));
                                // a multi-file target: its directory is its source
                                cg.add(format!("{p}/"), "cargo");
                            }
                        }
                    }
                    if repo.is_file("src/main.rs") {
                        explicit.push("src/main.rs".into());
                    }
                }
            }
            let build = match pkg.and_then(|p| p.get("build")) {
                None | Some(Value::Boolean(true)) => vec!["build.rs"],
                Some(Value::String(s)) => vec![s.as_str()],
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
                _ => vec![],
            };
            for b in build {
                if let Some(rel) = norm(&mdir, b) {
                    if repo.is_file(&rel) {
                        cg.add(rel.clone(), "cargo");
                        scan_build_rs(repo, &rel, &mdir, cg);
                        target_roots.insert(rel.clone());
                        rs_roots.push(rel);
                    }
                }
            }
            if let Some(comp) = pkg
                .and_then(|p| p.get("metadata"))
                .and_then(|m| m.get("component"))
            {
                metadata_component_paths(repo, &mdir, comp, cg);
            }
            for f in ["readme", "license-file"] {
                if let Some(p) = pkg.and_then(|p| p.get(f)).and_then(Value::as_str) {
                    if let Some(c) = repo.claim_for(norm(&mdir, p)) {
                        cg.add(c, "cargo");
                    }
                }
            }
        }
        for p in explicit {
            if let Some(rel) = norm(&mdir, &p) {
                if mdir.is_empty() && p.ends_with("lib.rs") {
                    // the root package's library directory, as the reference does.
                    // Only the library: claiming every target's directory (benches/,
                    // tests/) turned unknown paths there into claimed ones and
                    // narrowed selection on 71 of gale's last 400 commits.
                    let d = dirname(&rel);
                    if !d.is_empty() {
                        cg.add(format!("{d}/"), "cargo");
                    }
                }
                target_roots.insert(rel.clone());
                cg.add(rel.clone(), "cargo");
                rs_roots.push(rel);
            }
        }

        // #[path], include!, generate!, string literals; the module tree.
        let mut seen = BTreeSet::new();
        let mut todo: Vec<(String, bool)> = rs_roots
            .into_iter()
            .map(|f| {
                let is_root = target_roots.contains(&f) || basename(&f) == "build.rs";
                (f, is_root)
            })
            .collect();
        while let Some((f, is_root)) = todo.pop() {
            if !seen.insert((f.clone(), is_root)) {
                continue;
            }
            for (sub, own_dir) in scan_rs(repo, &f, &mdir, is_root, cg) {
                cg.add(sub.clone(), "cargo");
                todo.push((sub, own_dir));
            }
        }

        // Path dependencies, transitively.
        for (is_dev, name, spec) in dep_tables(&doc) {
            if is_dev && !as_root {
                continue;
            }
            if let Some(p) = dep_path(manifest, name, spec)? {
                self.walk_dep(manifest, &mdir, p)?;
            } else if spec.get("workspace").and_then(Value::as_bool) == Some(true) {
                if let Some(wr) = &ws_root {
                    if wr != manifest {
                        let wdoc = match self.docs.get(wr) {
                            Some(d) => d.clone(),
                            None => {
                                let d = std::rc::Rc::new(load_toml(repo, wr)?);
                                self.docs.insert(wr.clone(), d.clone());
                                d
                            }
                        };
                        let wspec = wdoc
                            .get("workspace")
                            .and_then(|w| w.get("dependencies"))
                            .and_then(|d| d.get(name.as_str()));
                        if let Some(ws) = wspec {
                            if let Some(p) = dep_path(wr, name, ws)? {
                                self.walk_dep(wr, dirname(wr), p)?;
                            }
                        }
                    }
                }
            }
        }
        if let Some(members) = doc
            .get("workspace")
            .and_then(|w| w.get("members"))
            .and_then(Value::as_array)
        {
            for pat in members.iter().filter_map(Value::as_str) {
                let full = if mdir.is_empty() {
                    pat.to_string()
                } else {
                    format!("{mdir}/{pat}")
                };
                for d in repo.glob(&full) {
                    let m = format!("{d}/Cargo.toml");
                    if repo.is_file(&m) {
                        self.todo.push((m, as_root));
                    }
                }
            }
        }
        Ok(())
    }

    /// A cargo config file and the files it includes.
    fn config(&mut self, file: &str, cg: &mut ClassGraph) -> Result<(), GraphError> {
        let mut todo = vec![file.to_string()];
        while let Some(f) = todo.pop() {
            // what it names does not depend on the package that asks
            if !self.configs.insert(f.clone()) {
                continue;
            }
            cg.add(f.clone(), "cargo");
            let c = load_toml(self.repo, &f)?;
            // a path in a config file starts at the folder above the file's own
            let dir = dirname(dirname(&f)).to_string();
            let paths = c.get("paths").and_then(Value::as_array);
            for p in replacements(&c)
                .into_iter()
                .chain(paths.into_iter().flatten())
            {
                self.replacement(&f, &dir, p, cg);
            }
            for i in config_includes(&c) {
                match i.and_then(|i| norm(dirname(&f), i)) {
                    Some(n) if self.repo.is_file(&n) => todo.push(n),
                    // cargo stops on a missing one, unless it is optional; then
                    // a file added there counts
                    Some(n) => cg.add(n, "cargo"),
                    None => cg.unresolve(
                        "cargo-config-include",
                        format!("{f}: an include that names no file of this repository"),
                    ),
                }
            }
        }
        Ok(())
    }

    fn walk_dep(&mut self, manifest: &str, mdir: &str, p: &str) -> Result<(), GraphError> {
        let m = manifest_in(mdir, p).ok_or_else(|| {
            GraphError::new(
                "path-dep-leaves-repo",
                format!("{manifest}: path dependency {p} leaves the repository"),
            )
        })?;
        self.todo.push((m, false));
        Ok(())
    }

    /// A crate named by [patch], [replace] or `paths`. Cargo may not use it for
    /// this class, so one sieve cannot follow leaves only the class unresolved.
    fn replacement(&mut self, file: &str, dir: &str, p: &Value, cg: &mut ClassGraph) {
        match p.as_str().and_then(|p| manifest_in(dir, p)) {
            Some(m) if self.repo.is_file(&m) => self.todo.push((m, false)),
            _ => cg.unresolve(
                "cargo-replacement",
                format!("{file}: no crate of this repository at the replacement path {p}"),
            ),
        }
    }
}

/// The manifest of the crate at path `p`, relative to `dir`.
fn manifest_in(dir: &str, p: &str) -> Option<String> {
    let d = norm(dir, p)?;
    Some(
        format!("{d}/Cargo.toml")
            .trim_start_matches('/')
            .to_string(),
    )
}

/// The nearest manifest at or above `mdir` that declares [workspace].
fn enclosing_workspace(repo: &Repo, mdir: &str, doc: &Value) -> Option<String> {
    workspace_root(repo, mdir, doc, false)
}

/// The workspace root Cargo uses for the package in `mdir`: like
/// [`enclosing_workspace`], but a root whose `exclude` covers the package is
/// skipped and the search goes on upward, as Cargo does (REQ-027 picks the
/// lockfile from this).
fn cargo_workspace(repo: &Repo, mdir: &str, doc: &Value) -> Option<String> {
    workspace_root(repo, mdir, doc, true)
}

fn workspace_root(repo: &Repo, mdir: &str, doc: &Value, honour_exclude: bool) -> Option<String> {
    if doc.get("workspace").is_some() {
        return Some(if mdir.is_empty() {
            "Cargo.toml".into()
        } else {
            format!("{mdir}/Cargo.toml")
        });
    }
    if let Some(p) = package(doc)
        .and_then(|p| p.get("workspace"))
        .and_then(Value::as_str)
    {
        let d = norm(mdir, p)?;
        return Some(if d.is_empty() {
            "Cargo.toml".into()
        } else {
            format!("{d}/Cargo.toml")
        });
    }
    let mut d = mdir.to_string();
    while !d.is_empty() {
        d = dirname(&d).to_string();
        let m = if d.is_empty() {
            "Cargo.toml".to_string()
        } else {
            format!("{d}/Cargo.toml")
        };
        if let Some(v) = repo.manifest(&m) {
            if v.get("workspace").is_some() && !(honour_exclude && excludes(&v, &d, mdir)) {
                return Some(m);
            }
        }
    }
    None
}

/// Every `path` string under [package.metadata.component], relative to the manifest.
fn metadata_component_paths(repo: &Repo, mdir: &str, v: &Value, cg: &mut ClassGraph) {
    match v {
        Value::Table(t) => {
            for (k, x) in t {
                if k == "path" {
                    if let Some(s) = x.as_str() {
                        if let Some(c) = repo.claim_for(norm(mdir, s)) {
                            cg.add(c, "cargo");
                        }
                        continue;
                    }
                }
                metadata_component_paths(repo, mdir, x, cg);
            }
        }
        Value::Array(a) => a
            .iter()
            .for_each(|x| metadata_component_paths(repo, mdir, x, cg)),
        _ => {}
    }
}

// ── Rust source scans ──────────────────────────────────────────────────────

const STR: &str = r#""((?:[^"\\]|\\(?s:.))*)""#;

struct Res {
    path_attr: Regex,
    cfg_attr_path: Regex,
    include: Regex,
    manifest_dir: Regex,
    alias: Regex,
    inline_mod: Regex,
    mod_file: Regex,
    generate: Regex,
    join_chain: Regex,
    join_lit: Regex,
    incbin: Regex,
    literal: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| Res {
        path_attr: Regex::new(&format!(r"#\s*\[\s*path\s*=\s*{STR}\s*\]")).unwrap(),
        cfg_attr_path: Regex::new(&format!(r"#\s*\[\s*cfg_attr\s*\((?:[^\]]*?)\bpath\s*=\s*{STR}")).unwrap(),
        include: Regex::new(r"\binclude(_str|_bytes|_dir)?\s*!\s*[(\[{]").unwrap(),
        manifest_dir: Regex::new(&format!(
            r#"^concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*{STR}\s*,?\s*\)$"#
        ))
        .unwrap(),
        // a macro under another name hides every use of it
        alias: Regex::new(
            r"\binclude(?:_str|_bytes|_dir)?\s+as\s+\w|\bwit_bindgen\s*::\s*(?:\{[^}]*)?\bgenerate\s+as\s+\w",
        )
        .unwrap(),
        inline_mod: Regex::new(
            r"^\s*(?:#\s*\[[^\]]*\]\s*)*(?:pub\s*(?:\([^)]*\)\s*)?)?mod\s+(?:r#)?\w+\s*\{",
        )
        .unwrap(),
        mod_file: Regex::new(r"\bmod\s+(?:r#)?\w+\s*;").unwrap(),
        generate: Regex::new(r"\bgenerate\s*!\s*[(\[{]").unwrap(),
        join_chain: Regex::new(r#"(?:\.join\(\s*"(?:[^"\\]|\\.)*"\s*\)\s*)+"#).unwrap(),
        join_lit: Regex::new(&format!(r"\.join\(\s*{STR}\s*\)")).unwrap(),
        incbin: Regex::new(r#"\.incbin\s+(?:\\?"([^"\\]*)\\?"|(\S+))"#).unwrap(),
        literal: Regex::new(STR).unwrap(),
    })
}

/// A source's text. One that is there but cannot be read hides what it pulls
/// in, so its class always runs.
fn read_source(repo: &Repo, file: &str, cg: &mut ClassGraph) -> Option<String> {
    match repo.read(file) {
        Ok(t) => Some(t),
        // a link to nothing is reported by follow_symlinks
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            cg.unresolve("source-unreadable", format!("{file}: {e}"));
            None
        }
    }
}

/// Claim what one .rs file pulls in from elsewhere; return the module files to
/// walk, and whether each resolves its own modules in its own directory.
fn scan_rs(
    repo: &Repo,
    file: &str,
    mdir: &str,
    crate_root: bool,
    cg: &mut ClassGraph,
) -> Vec<(String, bool)> {
    let Some(text) = read_source(repo, file, cg) else {
        return vec![];
    };
    let lexed = lex(&text);
    let src = &lexed.code;
    let r = res();
    let fdir = dirname(file);
    let mut out = Vec::new();

    // A crate root (lib.rs, main.rs, a target root such as tests/it.rs) and a
    // mod.rs resolve modules in their own directory; any other file in a
    // directory named after it.
    let stem = basename(file).trim_end_matches(".rs");
    let subdir = if crate_root || ["lib", "main", "mod"].contains(&stem) {
        fdir.to_string()
    } else {
        norm(fdir, stem).unwrap_or_default()
    };
    let Some((mods, scopes)) = module_decls(src) else {
        cg.unresolve(
            "source-too-complex",
            format!("{file}: modules nested deeper than {MAX_NESTING}"),
        );
        return out;
    };
    if r.path_attr.find_iter(src).nth(MAX_PATH_ATTRS).is_some() {
        cg.unresolve(
            "source-too-complex",
            format!("{file}: more than {MAX_PATH_ATTRS} #[path] attributes"),
        );
        return out;
    }

    for re in [&r.path_attr, &r.cfg_attr_path] {
        for m in re.captures_iter(src) {
            let at = m.get(0).unwrap();
            if lexed.in_literal(at.start()) {
                continue; // text inside a string literal is not an attribute
            }
            let lit = unescape(&m[1]);
            // In a file the path is relative to the file's directory; inside
            // `mod a { .. }` to the directory of a's own modules.
            let inner = scopes
                .iter()
                .filter(|(s, e, _)| *s <= at.start() && at.start() < *e)
                .max_by_key(|(s, _, _)| *s);
            let base = match inner {
                Some((_, _, path)) => format!("{subdir}/{}", path.join("/")),
                None => fdir.to_string(),
            };
            // a file that is not there is claimed all the same: this change
            // may have deleted it
            let rel = norm(base.trim_start_matches('/'), &lit);
            // `#[path] mod a { .. }` only moves the modules inside a
            if let Some(m) = r.inline_mod.find(&src[at.end()..]) {
                let open = at.end() + m.end() - 1;
                let end = matching(src.as_bytes(), open).unwrap_or(src.len());
                if r.mod_file.is_match(&src[open..end]) {
                    cg.unresolve("path-attr-unresolved", format!("{file}: #[path = {lit:?}]"));
                }
                continue;
            }
            let Some(rel) = rel else {
                cg.unresolve("path-attr-unresolved", format!("{file}: #[path = {lit:?}]"));
                continue;
            };
            if repo.is_file(&rel) {
                out.push((rel.clone(), true));
            }
            if let Some(c) = repo.claim_for(Some(rel)) {
                cg.add(c, "path-attr");
            }
        }
    }
    if let Some(m) = r
        .alias
        .find_iter(src)
        .find(|m| !lexed.in_literal(m.start()))
    {
        cg.unresolve("include-alias", format!("{file}: {}", m.as_str()));
    }
    let mut from = 0;
    for m in r.include.captures_iter(src) {
        let at = m.get(0).unwrap();
        if at.start() < from || lexed.in_literal(at.start()) {
            continue; // text inside a string literal is not a macro call
        }
        let kind = m.get(1).map_or("", |k| k.as_str());
        let code = if kind == "_dir" {
            "include-dir-unresolved"
        } else {
            "include-unresolved"
        };
        let Some(end) = matching(src.as_bytes(), at.end() - 1) else {
            cg.unresolve(code, format!("{file}: unbalanced include{kind}!"));
            break; // the class always runs: nothing more to find out
        };
        from = end;
        let arg = src[at.end()..end].trim();
        let lit = whole_literal(arg);
        let target = if kind == "_dir" {
            lit.map(|l| l.replacen("$CARGO_MANIFEST_DIR", "", 1))
                .filter(|l| !l.contains('$'))
                .map(|l| norm(mdir, l.trim_start_matches('/')))
        } else if let Some(l) = lit {
            Some(norm(fdir, &l))
        } else if let Some(c) = r.manifest_dir.captures(arg) {
            Some(norm(mdir, unescape(&c[1]).trim_start_matches('/')))
        } else if is_out_dir_include(arg) {
            continue; // generated by the build script, whose inputs are scanned
        } else {
            None
        };
        // `Some(None)`: a path that leaves the repository, and may come back
        let Some(target @ Some(_)) = target else {
            cg.unresolve(
                code,
                format!(
                    "{file}: include{kind}!({})",
                    arg.chars().take(60).collect::<String>()
                ),
            );
            continue;
        };
        if let Some(c) = repo.claim_for(target) {
            if kind.is_empty() && repo.is_file(&c) {
                out.push((c.clone(), true)); // source: it can include more
            }
            cg.add(c, "include");
        }
    }
    scan_generate(repo, file, src, mdir, cg);
    for lit in &lexed.literals {
        let lit = unescape(lit);
        for m in r.incbin.captures_iter(&lit) {
            match m.get(1) {
                Some(p) if !p.as_str().contains(['{', '$']) => {
                    if let Some(c) = repo.claim_for(norm(mdir, p.as_str())) {
                        cg.add(c, "include");
                    }
                }
                _ => cg.unresolve("incbin-unresolved", format!("{file}: .incbin {}", &m[0])),
            }
        }
        // A literal naming an existing repository path relative to the
        // package root (cargo's cwd for tests and the build): a runtime read.
        // A leading `/` is tried relative too: format!("{}/../x", env!("CARGO_MANIFEST_DIR")).
        if !lit.is_empty() && !lit.contains('\n') {
            // a leading `{}` or `{name}` placeholder stands for the manifest dir
            let after_placeholder = lit
                .strip_prefix('{')
                .and_then(|s| s.split_once('}'))
                .map(|(_, rest)| rest)
                .unwrap_or(&lit);
            // a macro may look from `src/` (pest) or from the file itself
            for base in [norm(mdir, "src"), Some(fdir.to_string())] {
                let rel = base.and_then(|b| norm(&b, &lit));
                if let Some(rel) = rel.filter(|r| !r.is_empty() && lit.starts_with("../")) {
                    if repo.exists(&rel) {
                        if let Some(c) = repo.claim_for(Some(rel)) {
                            cg.add(c, "literal");
                        }
                    }
                }
            }
            for l in [
                lit.as_str(),
                lit.trim_start_matches('/'),
                after_placeholder.trim_start_matches('/'),
            ] {
                if let Some(rel) = norm(mdir, l) {
                    if rel.is_empty() {
                        continue;
                    }
                    if repo.exists(&rel) {
                        if let Some(c) = repo.claim_for(Some(rel)) {
                            cg.add(c, "literal");
                        }
                    } else if l.contains('/')
                        && !l.contains(['{', '}', '$', ':'])
                        && (!l.contains(char::is_whitespace) || l.starts_with("../"))
                    {
                        // a path this change may have deleted: claim it exactly
                        cg.add(rel, "literal");
                    }
                }
            }
        }
    }
    let holes = lexed
        .literals
        .iter()
        .map(|l| unescape(l))
        .filter(|l| l.contains('{') && l.contains('/'));
    for lit in holes {
        if !cg.formats.insert((mdir.to_string(), lit.clone())) {
            continue;
        }
        if cg.formats.len() > MAX_FORMATS {
            cg.unresolve(
                "source-too-complex",
                format!("{file}: more than {MAX_FORMATS} format strings with a path"),
            );
            return out;
        }
        for rel in format_matches(repo, mdir, &lit) {
            cg.add(rel, "literal");
        }
    }
    for m in r.join_chain.find_iter(src) {
        let parts: Vec<String> = r
            .join_lit
            .captures_iter(m.as_str())
            .map(|c| unescape(&c[1]))
            .collect();
        if let Some(rel) = norm(mdir, &parts.join("/")) {
            if repo.exists(&rel) {
                if let Some(c) = repo.claim_for(Some(rel)) {
                    cg.add(c, "literal");
                }
            }
        }
    }

    // Module files this file loads. Inline `mod a { mod b; }` nests: b is at
    // <dir>/a/b.rs.
    for path in mods {
        let rel = path.join("/");
        for cand in [
            format!("{subdir}/{rel}.rs"),
            format!("{subdir}/{rel}/mod.rs"),
        ] {
            let cand = cand.trim_start_matches('/').to_string();
            if repo.is_file(&cand) {
                out.push((cand, false));
            }
        }
    }
    out
}

/// The value of an argument that is one string literal (and maybe a comma).
fn whole_literal(arg: &str) -> Option<String> {
    let arg = arg.strip_suffix(',').unwrap_or(arg).trim_end();
    let m = res().literal.captures(arg)?;
    (m.get(0)?.range() == (0..arg.len())).then(|| unescape(&m[1]))
}

/// The files a format string such as `../a/data/{n}.txt` can name. Each is
/// claimed by itself: claiming the directory would count a file nobody has
/// seen yet as known, and a new file must run everything.
fn format_matches(repo: &Repo, mdir: &str, lit: &str) -> Vec<String> {
    static HOLE: OnceLock<Regex> = OnceLock::new();
    // a leading placeholder stands for the manifest directory
    let lit = lit
        .strip_prefix('{')
        .and_then(|s| s.split_once('}'))
        .map_or(lit, |(_, rest)| rest)
        .trim_start_matches('/');
    let fixed = lit.split('/').take_while(|c| !c.contains('{'));
    if !lit.contains('{')
        || lit.contains(['\n', '*', '?', '[', ':'])
        || !fixed.clone().any(|c| !matches!(c, "" | "." | ".."))
        || !repo.is_dir(&norm(mdir, &fixed.collect::<Vec<_>>().join("/")).unwrap_or_default())
    {
        return vec![];
    }
    let hole = HOLE.get_or_init(|| Regex::new(r"(?:\{[^{}/]*\})+").unwrap());
    let pat = hole.replace_all(lit, "*");
    let mut found = repo.glob(&format!("{mdir}/{pat}"));
    found.retain(|p| repo.is_file(p));
    found
}

/// Every out-of-line `mod name;` with the inline modules around it, as a
/// path: `mod a { mod b; }` gives [a, b]; and the byte range and path of every
/// inline module. Strings in `code` are skipped when counting braces.
/// `None` when modules are nested deeper than [`MAX_NESTING`].
fn module_decls(code: &str) -> Option<(Vec<Vec<String>>, Vec<Scope>)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\bmod\s+(?:r#)?(\w+)\s*([;{])").unwrap());
    let decls: Vec<(usize, usize, String, bool)> = re
        .captures_iter(code)
        .map(|c| {
            let g = c.get(2).unwrap();
            (
                c.get(0).unwrap().start(),
                g.start(),
                c[1].to_string(),
                &c[2] == "{",
            )
        })
        .collect();
    let b = code.as_bytes();
    let (mut out, mut stack, mut depth, mut next) =
        (Vec::new(), Vec::<(String, i32, usize)>::new(), 0i32, 0usize);
    let mut scopes: Vec<Scope> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while next < decls.len() && decls[next].0 < i {
            next += 1; // a declaration that began inside a skipped string
        }
        if next < decls.len() && decls[next].0 == i {
            let (_, brace_at, name, inline) = decls[next].clone();
            next += 1;
            if inline {
                if stack.len() >= MAX_NESTING {
                    return None;
                }
                scopes.push((brace_at, code.len(), vec![]));
                stack.push((name, depth + 1, scopes.len() - 1));
                scopes.last_mut().unwrap().2 = stack.iter().map(|(n, ..)| n.clone()).collect();
                depth += 1;
            } else {
                let mut p: Vec<String> = stack.iter().map(|(n, ..)| n.clone()).collect();
                p.push(name);
                out.push(p);
            }
            i = brace_at + 1;
            continue;
        }
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' => depth += 1,
            b'}' => {
                if let Some((_, _, k)) = stack.pop_if(|(_, d, _)| *d == depth) {
                    scopes[k].1 = i;
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    Some((out, scopes))
}

/// No source written by hand comes near these; past them the class always runs.
const MAX_NESTING: usize = 64;
const MAX_PATH_ATTRS: usize = 1000;
const MAX_FORMATS: usize = 1000;

/// Where an inline module begins and ends, and its path in the file.
type Scope = (usize, usize, Vec<String>);

/// Exactly `concat!(env!("OUT_DIR"), "<literal>")` with no `..` in the
/// literal: a file the build script generated. Any other form that mentions
/// OUT_DIR could reach back into the source tree and is unresolved.
fn is_out_dir_include(arg: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"^concat!\s*\(\s*env!\s*\(\s*"OUT_DIR"\s*\)\s*,\s*"([^"\\]*)"\s*,?\s*\)$"#)
            .unwrap()
    });
    re.captures(arg)
        .is_some_and(|c| !c[1].split('/').any(|p| p == ".."))
}

/// A symlink at or inside a claim makes the class read its target too: claim
/// the target when it is inside the repository, and leave the class
/// unresolved when it is not. Repeats until no new claim appears (chains).
fn follow_symlinks(repo: &Repo, cg: &mut ClassGraph) {
    let mut done: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut found: Vec<String> = Vec::new();
        for claim in cg.claims.keys() {
            let base = claim.trim_end_matches('/');
            // every ancestor component, the claim itself, and (for a directory) its contents
            let mut cands: Vec<String> = Vec::new();
            let mut acc = String::new();
            for comp in base.split('/') {
                acc = if acc.is_empty() {
                    comp.to_string()
                } else {
                    format!("{acc}/{comp}")
                };
                cands.push(acc.clone());
            }
            if claim.ends_with('/') {
                cands.extend(repo.walk(base));
            }
            for c in cands {
                if done.contains(&c) {
                    continue;
                }
                if std::fs::symlink_metadata(repo.path(&c))
                    .is_ok_and(|m| m.file_type().is_symlink())
                {
                    found.push(c);
                }
            }
        }
        if found.is_empty() {
            return;
        }
        for s in found {
            done.insert(s.clone());
            // the same rule as for reading: what is refused there is not claimed here
            let target = crate::repo::resolve(&repo.root, &s).ok();
            match target {
                Some(rel) if !rel.is_empty() => {
                    // the next link of a chain is an input as well
                    let here = crate::repo::resolve(&repo.root, dirname(&s)).ok();
                    let next = std::fs::read_link(repo.path(&s))
                        .ok()
                        .and_then(|t| crate::repo::norm(&here?, &crate::repo::slashed(&t)));
                    if let Some(c) = repo.claim_for(next.filter(|n| !n.is_empty())) {
                        cg.add(c, "symlink");
                    }
                    if let Some(c) = repo.claim_for(Some(rel)) {
                        cg.add(c, "symlink");
                    }
                }
                _ => cg.unresolve(
                    "symlink-outside",
                    format!("{s}: symlink points outside the repository or nowhere"),
                ),
            }
        }
    }
}

/// `#include "x.h"` in a claimed C, C++ or assembler file: the file named
/// relative to the including one, and what that one includes. Headers found
/// through an include path (`-I`) are not seen. Hand-written claims are left
/// alone: they say themselves what the class reads.
fn follow_c_includes(repo: &Repo, read: &mut BTreeSet<String>, cg: &mut ClassGraph) {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re =
        RE.get_or_init(|| Regex::new(r#"(?m)^[ \t]*#[ \t]*include[ \t]*"([^"\n]+)""#).unwrap());
    let is_c = |f: &str| {
        let ext = basename(f).rsplit_once('.').map_or("", |(_, e)| e);
        [
            "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "inc", "S", "s",
        ]
        .contains(&ext)
    };
    let mut todo: Vec<String> = Vec::new();
    for (claim, src) in &cg.claims {
        if *src == "hand" {
            continue;
        }
        match claim.strip_suffix('/') {
            Some(d) => todo.extend(repo.walk(d)),
            None => todo.push(claim.clone()),
        }
    }
    while let Some(f) = todo.pop() {
        if !is_c(&f) || !read.insert(f.clone()) {
            continue;
        }
        let Some(text) = read_source(repo, &f, cg) else {
            continue;
        };
        for m in re.captures_iter(&text) {
            let Some(rel) = norm(dirname(&f), &m[1]).filter(|r| repo.is_file(r)) else {
                continue; // from an include path, or a system header
            };
            if !cg.claims_path(&rel) {
                cg.add(rel.clone(), "c-include");
            }
            todo.push(rel);
        }
    }
}

/// `wit_bindgen::generate!` paths, found by brace matching so a nested
/// `with: { .. }` before `path:` does not hide it.
fn scan_generate(repo: &Repo, file: &str, src: &str, mdir: &str, cg: &mut ClassGraph) {
    let b = src.as_bytes();
    let mut from = 0;
    for m in res().generate.find_iter(src) {
        if m.start() < from {
            continue;
        }
        let i = m.end() - 1;
        let Some(end) = matching(b, i) else {
            cg.unresolve(
                "generate-unbalanced",
                format!("{file}: generate! with unbalanced delimiters"),
            );
            break; // the class always runs: nothing more to find out
        };
        from = end;
        let body = &src[i + 1..end];
        let inner = body.trim();
        let mut paths: Vec<String> = Vec::new();
        let mut resolved = true;
        if inner.starts_with('{') {
            let ib = inner.as_bytes();
            let Some(iend) = matching(ib, 0) else {
                cg.unresolve(
                    "generate-unbalanced",
                    format!("{file}: generate! with unbalanced braces"),
                );
                continue;
            };
            match top_level_value(&inner[1..iend], "path") {
                Some(v) => {
                    let v = v.trim();
                    let lits: Vec<String> = res()
                        .literal
                        .captures_iter(v)
                        .map(|c| unescape(&c[1]))
                        .collect();
                    let literal_only =
                        v.starts_with('"') || (v.starts_with('[') && v.ends_with(']'));
                    if lits.is_empty() || !literal_only {
                        resolved = false;
                    }
                    paths = lits;
                }
                None => paths.push("wit".into()),
            }
        } else {
            // generate!("world") or generate!(): the default wit/ directory.
            paths.push("wit".into());
        }
        if !resolved {
            cg.unresolve(
                "generate-path-not-literal",
                format!("{file}: generate! path is not a literal"),
            );
            continue;
        }
        for p in paths {
            if let Some(c) = repo.claim_for(norm(mdir, &p)) {
                cg.add(c, "wit");
            }
        }
    }
}

/// Index of the delimiter matching b[open], skipping string literals.
fn matching(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// In `k: v, k2: { .. }, ...` the text of the value of `key` at depth 0.
fn top_level_value<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0;
    let mut item_start = 0;
    let mut items = Vec::new();
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => depth -= 1,
            b',' if depth == 0 => {
                items.push(&s[item_start..i]);
                item_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    items.push(&s[item_start.min(s.len())..]);
    items.into_iter().find_map(|it| {
        let (k, v) = it.split_once(':')?;
        (k.trim() == key).then_some(v)
    })
}

/// Every string literal in a build script that names a path is an input.
fn scan_build_rs(repo: &Repo, file: &str, mdir: &str, cg: &mut ClassGraph) {
    let Some(text) = read_source(repo, file, cg) else {
        return;
    };
    let literals: Vec<String> = lex(&text).literals.iter().map(|l| unescape(l)).collect();
    // `rerun-if-changed={}` with the path as an argument
    let mut open = false;
    for line in literals.iter().flat_map(|l| l.lines()) {
        let watched = ["cargo:", "cargo::"]
            .iter()
            .find_map(|p| line.strip_prefix(p)?.strip_prefix("rerun-if-changed="));
        let lit = watched.unwrap_or(line);
        // `rerun-if-changed={}/../x`: the placeholder is the package folder,
        // or perhaps the top folder
        let hole = lit
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .filter(|_| watched.is_some());
        let lit = hole.map_or(lit, |(_, rest)| rest.trim_start_matches('/'));
        if lit.is_empty() {
            open |= hole.is_some();
            continue;
        }
        if lit.contains(['{', '}', '$', '\\'])
            || (lit.contains(' ') && watched.is_none())
            || lit.starts_with('-')
            || lit.starts_with("cargo:")
        {
            continue;
        }
        let Some(rel) = norm(mdir, lit) else {
            continue;
        };
        let top = hole.and_then(|_| norm("", lit));
        let rel = match top.filter(|t| !t.is_empty() && repo.exists(t)) {
            Some(t) if !repo.exists(&rel) => t,
            _ => rel,
        };
        if rel.is_empty() && watched.is_some() {
            whole_repository(file, cg);
        }
        if !rel.is_empty() && (repo.exists(&rel) || lit.contains('/')) {
            if let Some(c) = repo.claim_for(Some(rel)) {
                cg.add(c, "build-rs");
            }
        }
    }
    let up = |l: &String| l.starts_with("..") && norm(mdir, l).is_some_and(|r| r.is_empty());
    if open && literals.iter().any(up) {
        whole_repository(file, cg);
    }
}

fn whole_repository(file: &str, cg: &mut ClassGraph) {
    cg.unresolve(
        "build-rs-whole-repository",
        format!("{file}: the build script reads the repository's top folder"),
    );
}

// ── Zephyr ─────────────────────────────────────────────────────────────────

fn walk_zephyr(
    repo: &Repo,
    cfg: &Config,
    module: &str,
    cg: &mut ClassGraph,
) -> Result<(), GraphError> {
    let text = repo
        .read(module)
        .map_err(|e| GraphError::new("zephyr-module-unreadable", format!("{module}: {e}")))?;
    cg.add(module.to_string(), "zephyr");
    let re = Regex::new(r"(?m)^\s*(?:cmake|kconfig|cmake-ext|settings|dts_root|board_root|soc_root|arch_root|module_ext_root)\s*:\s*(\S+)\s*$").unwrap();
    let entries: Vec<String> = re
        .captures_iter(&text)
        .map(|c| c[1].trim_matches(['"', '\'']).to_string())
        .collect();
    if entries.is_empty() {
        return Err(GraphError::new(
            "zephyr-module-empty",
            format!("{module}: no cmake/kconfig entry"),
        ));
    }
    // module.yml paths are relative to the module root, the directory above zephyr/module.yml.
    let mroot = {
        let d = dirname(module);
        if basename(d) == "zephyr" {
            dirname(d).to_string()
        } else {
            d.to_string()
        }
    };
    let var_re = if cfg.cmake_root_vars.is_empty() {
        None
    } else {
        let alt = cfg
            .cmake_root_vars
            .iter()
            .map(|v| regex::escape(v))
            .collect::<Vec<_>>()
            .join("|");
        Some(Regex::new(&format!(r"\$\{{(?:{alt})\}}/([A-Za-z0-9_./-]+)")).unwrap())
    };
    let is_cmake = |f: &str| basename(f) == "CMakeLists.txt" || f.ends_with(".cmake");
    let mut todo: Vec<String> = Vec::new();
    for e in &entries {
        let Some(rel) = norm(&mroot, e) else { continue };
        if rel.is_empty() {
            // `cmake: .`: the repository's own CMakeLists.txt and what it names
            todo.push("CMakeLists.txt".into());
            continue;
        }
        if let Some(c) = repo.claim_for(Some(rel.clone())) {
            cg.add(c, "zephyr");
        }
        if repo.is_dir(&rel) {
            todo.extend(repo.walk(&rel).into_iter().filter(|f| is_cmake(f)));
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(f) = todo.pop() {
        if !seen.insert(f.clone()) {
            continue;
        }
        let Some(src) = read_source(repo, &f, cg) else {
            continue;
        };
        if !cg.claims_path(&f) {
            cg.add(f.clone(), "zephyr");
        }
        let src = cmake_code(&src);
        // A CMake file that is named is read too, also under a claim.
        let mut name = |p: String, cg: &mut ClassGraph| {
            if repo.is_dir(&p) {
                todo.extend(repo.walk(&p).into_iter().filter(|f| is_cmake(f)));
            } else if is_cmake(&p) {
                todo.push(p.clone());
            }
            if !cg.claims_path(&p) {
                if let Some(cl) = repo.claim_for(Some(p)) {
                    cg.add(cl, "zephyr");
                }
            }
        };
        if let Some(re) = &var_re {
            for p in re.captures_iter(&src).filter_map(|c| norm(&mroot, &c[1])) {
                name(p, cg);
            }
        }
        // Every token that names an existing path relative to this CMake file:
        // zephyr_library_sources(../drivers/foo.c) and the like. A directory
        // only when written as a path or given to a command that takes one: a
        // word such as project(app) is not the directory app.
        let mut takes_dir = false;
        for c in cmake_token_re().captures_iter(&src) {
            if let Some(command) = c.get(1) {
                let command = command.as_str().to_ascii_lowercase();
                takes_dir =
                    command == "add_subdirectory" || command.ends_with("include_directories");
                continue;
            }
            let (var, tok) = (c.get(2).is_some(), &c[3]);
            let Some(p) = norm(dirname(&f), tok).filter(|p| !p.is_empty() && repo.exists(p)) else {
                continue;
            };
            if repo.is_dir(&p) && !(takes_dir || var || tok.starts_with('.') || tok.contains('/')) {
                continue;
            }
            name(p, cg);
        }
    }
    Ok(())
}

/// A command name before `(`, or a word that may be a path.
fn cmake_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"\b([A-Za-z_]\w*)\s*\(|(\$\{CMAKE_CURRENT_(?:SOURCE|LIST)_DIR\}/)?([A-Za-z0-9_.+-][A-Za-z0-9_./+-]*)"#,
        )
        .unwrap()
    })
}

/// The length of a CMake bracket text (`[[ .. ]]`, `[=[ .. ]=]`) at the start
/// of `s`; one without an end goes to the end of the file.
fn bracket(s: &str) -> Option<usize> {
    let inner = s.strip_prefix('[')?;
    let level = inner.len() - inner.trim_start_matches('=').len();
    inner[level..].strip_prefix('[')?;
    let end = format!("]{}]", "=".repeat(level));
    let from = level + 2;
    Some(
        s[from..]
            .find(&end)
            .map_or(s.len(), |k| from + k + end.len()),
    )
}

/// A CMake file without its comments: `# ..` to the end of the line and
/// `#[[ .. ]]`, neither inside a quoted argument.
fn cmake_code(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut quoted = false;
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        let mut n = c.len_utf8();
        match c {
            '\\' => n += rest[1..].chars().next().map_or(0, char::len_utf8),
            '"' => quoted = !quoted,
            // a bracket argument, [[ .. ]] or [=[ .. ]=], is plain text
            '[' if !quoted => n = bracket(rest).unwrap_or(n),
            '#' if !quoted => {
                n = bracket(&rest[1..]).map_or(rest.find('\n').unwrap_or(rest.len()), |b| b + 1);
                out.push(' ');
                rest = &rest[n..];
                continue;
            }
            _ => {}
        }
        out.push_str(&rest[..n]);
        rest = &rest[n..];
    }
    out
}

// ── Bazel ──────────────────────────────────────────────────────────────────

/// The literal `srcs` of a BUILD file, as repository paths. A glob, a
/// variable, a concatenation or an @external label cannot be proven and is
/// the error `bazel-srcs-not-literal`.
pub fn bazel_literal_srcs(repo: &Repo, build: &str) -> Result<Vec<String>, GraphError> {
    let code = bazel_code(repo, build)?;
    let pkg = dirname(build).to_string();
    let labels = bazel_attr_labels(&code, build, "srcs", "bazel-srcs-not-literal")?;
    if let Some(l) = labels.iter().find(|l| l.starts_with('@')) {
        return Err(GraphError::new(
            "bazel-srcs-not-literal",
            format!("{build}: srcs names the external label {l}"),
        ));
    }
    labels
        .iter()
        .map(|l| {
            label_path(&pkg, l).ok_or_else(|| {
                GraphError::new(
                    "bazel-label-leaves-repo",
                    format!("{build}: srcs label {l} leaves the repository"),
                )
            })
        })
        .collect()
}

fn bazel_code(repo: &Repo, build: &str) -> Result<String, GraphError> {
    let text = repo
        .read(build)
        .map_err(|e| GraphError::new("bazel-build-unreadable", format!("{build}: {e}")))?;
    Ok(starlark(&text))
}

/// Every label in every literal `<attr> = [...]` list of a BUILD file. Any
/// other form (glob, variable, select, concatenation) is the error `code`.
fn bazel_attr_labels(
    code: &str,
    build: &str,
    attr: &str,
    err: &'static str,
) -> Result<Vec<String>, GraphError> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\b(srcs|hdrs|data|deps)\s*=\s*").unwrap());
    let b = code.as_bytes();
    let mut out = Vec::new();
    for m in re.captures_iter(code).filter(|m| &m[1] == attr) {
        let i = m.get(0).unwrap().end();
        let bad = |why: &str| GraphError::new(err, format!("{build}: {attr} {why}"));
        if i >= b.len() || b[i] != b'[' {
            return Err(bad("is not a literal list"));
        }
        let end = matching(b, i).ok_or_else(|| bad("has an unbalanced list"))?;
        let after = code[end + 1..].trim_start();
        if !(after.starts_with(',') || after.starts_with(')')) {
            return Err(bad("is concatenated with a non-literal"));
        }
        let inner = &code[i + 1..end];
        let lit_re = &res().literal;
        let rest = lit_re.replace_all(inner, "");
        if rest.chars().any(|c| !(c.is_whitespace() || c == ',')) {
            return Err(bad("holds a non-literal element"));
        }
        out.extend(lit_re.captures_iter(inner).map(|c| unescape(&c[1])));
    }
    Ok(out)
}

/// A file label as a repository path: `//p:n` -> p/n, `:n` or `n` -> pkg/n.
fn label_path(pkg: &str, label: &str) -> Option<String> {
    let (p, n) = match label.strip_prefix("//") {
        Some(l) => l.split_once(':').unwrap_or((l, basename(l))),
        None => (pkg, label.trim_start_matches(':')),
    };
    // norm refuses a label that climbs out of the repository (`//../x:y`).
    let joined = norm(p, n)?;
    (!joined.is_empty()).then_some(joined)
}

/// One BUILD file of a Bazel class: its literal srcs, hdrs, data and deps, and
/// every other string in it that names a file or a target of this repository
/// (`tools`, `compile_data`, `actual`, ...). Returns the BUILD files of the
/// targets it names, to be read the same way. An @external label is not a
/// repository input: MODULE.bazel and its lock select everything.
fn bazel_walk(repo: &Repo, build: &str, cg: &mut ClassGraph) -> Result<Vec<String>, GraphError> {
    static NOT_INPUT: OnceLock<Regex> = OnceLock::new();
    static GLOB: OnceLock<Regex> = OnceLock::new();
    cg.add(build.to_string(), "bazel");
    let pkg = dirname(build).to_string();
    let code = bazel_code(repo, build)?;
    let mut labels = Vec::new();
    for attr in ["hdrs", "data", "deps"] {
        labels.extend(bazel_attr_labels(
            &code,
            build,
            attr,
            "bazel-deps-not-literal",
        )?);
    }
    bazel_literal_srcs(repo, build)?;
    labels.extend(bazel_attr_labels(
        &code,
        build,
        "srcs",
        "bazel-srcs-not-literal",
    )?);
    // also a file that is not there: this change may have deleted it
    for p in labels.iter().filter(|l| !l.starts_with('@')) {
        if let Some(p) = label_path(&pkg, p) {
            cg.add(p, "bazel");
        }
    }
    if labels
        .iter()
        .any(|l| label_path(&pkg, l).is_none() && !l.starts_with('@'))
    {
        cg.unresolve(
            "bazel-label-leaves-repo",
            format!("{build}: a label leaves the repository"),
        );
    }
    // Who may use a target, and the macros loaded (*.bzl selects everything).
    let not_input = NOT_INPUT.get_or_init(|| {
        Regex::new(r"\b(?:default_)?visibility\s*=\s*\[[^\]]*\]|\bload\s*\([^)]*\)").unwrap()
    });
    let rest = not_input.replace_all(&code, "");
    let glob = GLOB.get_or_init(|| Regex::new(r"\bglob\s*\(").unwrap());
    if glob.is_match(&rest) {
        cg.unresolve("bazel-glob", format!("{build}: a glob outside srcs"));
    }
    let mut next = Vec::new();
    for l in res().literal.captures_iter(&rest).map(|c| unescape(&c[1])) {
        if l.starts_with("//conditions:") || l.starts_with("//visibility:") {
            continue;
        }
        let absolute = l.starts_with("//");
        let Some(path) = label_path(&pkg, &l) else {
            if absolute && !labels.contains(&l) {
                cg.unresolve(
                    "bazel-label-leaves-repo",
                    format!("{build}: label {l} leaves the repository"),
                );
            }
            continue;
        };
        let is_file = repo.is_file(&path);
        if is_file {
            cg.add(path.clone(), "bazel");
        }
        if !is_file && basename(&path).contains('.') && !l.contains(char::is_whitespace) {
            cg.add(path, "bazel"); // the name of a file, maybe a deleted one
        }
        if !absolute {
            continue; // a target of this package, or no label at all
        }
        // No whole-package claim: that would turn unknown files in the
        // package into claimed ones and switch off their fail-open.
        let dep_pkg = norm("", l[2..].split(':').next().unwrap_or("")).unwrap_or_default();
        let found = ["BUILD.bazel", "BUILD"]
            .iter()
            .map(|f| format!("{dep_pkg}/{f}").trim_start_matches('/').to_string())
            .find(|f| repo.is_file(f));
        match found {
            // a rule may have the name of a file beside it
            Some(f) => next.push(f),
            None if is_file => {}
            None => cg.unresolve(
                "bazel-dep-no-build",
                format!("{build}: {l} has no BUILD file in the repository"),
            ),
        }
    }
    Ok(next)
}

/// A BUILD file without comments and with every string ('x', """x""", r"x")
/// written as "x". A label of the main repository (`@//p:n`, `@@//p:n`)
/// becomes `//p:n`.
fn starlark(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'#' => i += text[i..].find('\n').unwrap_or(text.len() - i),
            q @ (b'"' | b'\'') => {
                let raw = i > 0
                    && matches!(b[i - 1], b'r' | b'R')
                    && (i < 2 || !(b[i - 2].is_ascii_alphanumeric() || b[i - 2] == b'_'));
                let n = if b[i..].starts_with(&[q, q, q]) { 3 } else { 1 };
                let start = i + n;
                let mut j = start;
                while j < b.len() && !b[j..].starts_with(&[q, q, q][..n]) {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let body = text.get(start..j.min(b.len())).unwrap_or("");
                let value = if raw {
                    body.to_string()
                } else {
                    unescape(body)
                };
                let value = value
                    .trim_start_matches('@')
                    .strip_prefix("//")
                    .map_or(value.clone(), |label| format!("//{label}"));
                if raw {
                    out.pop(); // the prefix
                }
                out.push('"');
                out.push_str(&value.replace('\\', "\\\\").replace('"', "\\\""));
                out.push('"');
                i = j + n;
            }
            _ => {
                let c = text[i..].chars().next().unwrap_or(' ');
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

/// A committed `bazel query` snapshot: its files claim their package
/// directories (so a new file in a glob is covered). A stale fingerprint
/// makes the class unresolved.
fn bazel_snapshot(
    repo: &Repo,
    s: &crate::config::BazelSnapshot,
    cg: &mut ClassGraph,
) -> Result<(), GraphError> {
    let text = repo
        .read(&s.file)
        .map_err(|e| GraphError::new("bazel-snapshot-unreadable", format!("{}: {e}", s.file)))?;
    let snap: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| GraphError::new("bazel-snapshot-unreadable", format!("{}: {e}", s.file)))?;
    let files = snap["gates"][&s.key]["files"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            GraphError::new(
                "bazel-snapshot-unreadable",
                format!("{}: no files for {}", s.file, s.key),
            )
        })?;
    // a label, `./x` or an object would claim nothing, or a folder of the disk
    let list = |v: &serde_json::Value| -> Option<Vec<String>> {
        let one = |f: &serde_json::Value| {
            let f = f.as_str()?;
            (!f.is_empty() && norm("", f).as_deref() == Some(f)).then(|| f.to_string())
        };
        v.as_array()?.iter().map(one).collect()
    };
    let files = list(&serde_json::Value::Array(files.clone())).ok_or_else(|| {
        let why = "`files` holds more than paths from the repository's top folder";
        GraphError::new("bazel-snapshot-unreadable", format!("{}: {why}", s.file))
    })?;
    for f in &files {
        let d = dirname(f);
        cg.add(
            if d.is_empty() {
                f.to_string()
            } else {
                format!("{d}/")
            },
            "bazel",
        );
    }
    let fp_files = list(&snap["fingerprint_files"]).unwrap_or_default();
    if !fp_files.iter().any(|f| repo.is_file(f)) {
        cg.unresolve(
            "bazel-snapshot-stale",
            format!("{}: `fingerprint_files` names no file", s.file),
        );
    } else if bazel_fingerprint(repo, &fp_files) != snap["fingerprint"].as_str().unwrap_or("") {
        cg.unresolve(
            "bazel-snapshot-stale",
            format!(
                "{}: fingerprint is stale (a BUILD/.bzl/MODULE file changed)",
                s.file
            ),
        );
    }
    Ok(())
}

pub fn bazel_fingerprint(repo: &Repo, files: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let mut sorted = files.to_vec();
    sorted.sort();
    let mut h = Sha256::new();
    for f in sorted {
        h.update(f.as_bytes());
        h.update(b"\0");
        match repo.bytes(&f) {
            Ok(b) => h.update(&b),
            Err(_) => h.update(b"<missing>"),
        }
        h.update(b"\0");
    }
    crate::repo::hex(&h.finalize())
}

/// Whether the root manifest in `root_dir` excludes the package directory
/// `mdir`, as Cargo decides it: an `exclude` entry covers it and no `members`
/// entry does (an explicit member wins over an exclude). A member glob counts
/// when it matches the package directory or any directory above it.
fn excludes(root: &Value, root_dir: &str, mdir: &str) -> bool {
    let rel = if root_dir.is_empty() {
        mdir
    } else {
        match mdir
            .strip_prefix(root_dir)
            .and_then(|r| r.strip_prefix('/'))
        {
            Some(r) => r,
            None => return false,
        }
    };
    let entries = |key: &str| -> Vec<String> {
        root.get("workspace")
            .and_then(|w| w.get(key))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|e| {
                        let e = e.trim_end_matches('/');
                        e.strip_prefix("./").unwrap_or(e).to_string()
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let covers = |e: &str| rel == e || rel.starts_with(&format!("{e}/"));
    if !entries("exclude").iter().any(|e| covers(e)) {
        return false;
    }
    // rel and every directory above it, inside the workspace
    let mut ancestors = vec![rel.to_string()];
    let mut d = rel;
    while let Some((up, _)) = d.rsplit_once('/') {
        ancestors.push(up.to_string());
        d = up;
    }
    !entries("members")
        .iter()
        .any(|m| covers(m) || ancestors.iter().any(|a| crate::repo::wildcard(m, a)))
}

/// The workspace root manifest Cargo uses for `manifest` (exclude honoured),
/// if it reads and parses (REQ-027 counts a nested workspace's members).
pub fn cargo_workspace_of(repo: &Repo, manifest: &str) -> Option<String> {
    let doc = toml::from_str::<Value>(&repo.read(manifest).ok()?).ok()?;
    cargo_workspace(repo, dirname(manifest), &doc)
}

/// The nearest manifest at or above `manifest` that declares [workspace],
/// exclude ignored (REQ-027 also counts these as members, to fail open).
pub fn nearest_workspace_of(repo: &Repo, manifest: &str) -> Option<String> {
    let doc = toml::from_str::<Value>(&repo.read(manifest).ok()?).ok()?;
    enclosing_workspace(repo, dirname(manifest), &doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str, files: &[(&str, &str)]) -> Repo {
        let root = std::env::temp_dir().join(format!("sieve-graph-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (p, body) in files {
            let fp = root.join(p);
            std::fs::create_dir_all(fp.parent().unwrap()).unwrap();
            std::fs::write(fp, body).unwrap();
        }
        Repo {
            root,
            git: false,
            commit: None,
            names: None,
        }
    }

    #[test]
    fn generate_without_path_claims_the_default_wit_dir() {
        let repo = tree(
            "gen-default",
            &[
                ("c/src/lib.rs", "wit_bindgen::generate!({ world: \"w\" });"),
                ("c/wit/w.wit", "x"),
            ],
        );
        let mut cg = ClassGraph::default();
        scan_rs(&repo, "c/src/lib.rs", "c", true, &mut cg);
        assert!(cg.claims.contains_key("c/wit/"), "{:?}", cg.claims);
        assert_eq!(cg.claims["c/wit/"], "wit");
    }

    #[test]
    fn generate_with_a_non_literal_path_is_unresolved() {
        let repo = tree(
            "gen-var",
            &[(
                "c/src/lib.rs",
                "wit_bindgen::generate!({ world: \"w\", path: WIT_DIR });",
            )],
        );
        let mut cg = ClassGraph::default();
        scan_rs(&repo, "c/src/lib.rs", "c", true, &mut cg);
        assert_eq!(cg.unresolved.len(), 1, "{:?}", cg.unresolved);
    }

    #[test]
    fn a_bazel_label_leaving_the_repository_is_unresolved_and_not_read() {
        let repo = tree(
            "bazel-escape",
            &[("app/BUILD.bazel", "cc_binary(name=\"a\", srcs=[\"a.cc\"], deps=[\"//../outside:x\"], data=[\"//../../etc:passwd\"])\n")],
        );
        let mut cg = ClassGraph::default();
        let next = bazel_walk(&repo, "app/BUILD.bazel", &mut cg).unwrap();
        assert!(next.is_empty(), "{next:?}");
        assert!(!cg.unresolved.is_empty());
        assert!(cg
            .unresolved
            .iter()
            .all(|u| u.code == "bazel-label-leaves-repo"));
        assert!(
            cg.claims
                .keys()
                .all(|c| !c.contains("..") && !c.starts_with('/')),
            "{:?}",
            cg.claims
        );
        assert_eq!(label_path("", "//../x:y"), None);
        assert_eq!(label_path("p", ":n").as_deref(), Some("p/n"));
    }

    #[test]
    fn module_decls_track_inline_nesting() {
        let d = module_decls("mod a { mod b; fn f() { let s = \"}\"; } mod c { mod d; } } mod e; #[cfg(x)] mod g; mod h; mod i;").unwrap();
        let got: Vec<String> = d.0.iter().map(|p| p.join("/")).collect();
        assert_eq!(got, ["a/b", "a/c/d", "e", "g", "h", "i"]);
    }

    #[test]
    fn a_directory_claim_covers_its_bare_path() {
        let claims = vec!["external/testsuite/".to_string()];
        assert!(claimed("external/testsuite", &claims));
        assert!(claimed("external/testsuite/a.wast", &claims));
        assert!(!claimed("external/testsuite2", &claims));
    }

    #[test]
    fn a_manifest_dir_format_literal_is_a_runtime_read() {
        let repo = tree(
            "fmtlit",
            &[
                (
                    "crates/c/tests/t.rs",
                    "let p = format!(\"{}/../../test-data/x.aadl\", env!(\"CARGO_MANIFEST_DIR\"));",
                ),
                ("test-data/x.aadl", "x"),
            ],
        );
        let mut cg = ClassGraph::default();
        scan_rs(&repo, "crates/c/tests/t.rs", "crates/c", true, &mut cg);
        assert_eq!(
            cg.claims.get("test-data/x.aadl"),
            Some(&"literal"),
            "{:?}",
            cg.claims
        );
    }

    #[test]
    fn only_the_exact_out_dir_form_is_exempt() {
        assert!(is_out_dir_include(r#"concat!(env!("OUT_DIR"), "/gen.rs")"#));
        assert!(!is_out_dir_include(
            r#"concat!(env!("OUT_DIR"), "/../../../src/x.rs")"#
        ));
        assert!(!is_out_dir_include(
            r#"concat!(env!("OUT_DIR"), env!("X"))"#
        ));
        assert!(!is_out_dir_include(
            r#"concat!(env!("SRC"), "/x.rs", env!("OUT_DIR"))"#
        ));
    }

    #[test]
    fn an_out_dir_include_reaching_back_is_unresolved() {
        let repo = tree(
            "outdir",
            &[(
                "c/src/lib.rs",
                "include!(concat!(env!(\"OUT_DIR\"), \"/../../../../src/x.rs\"));\ninclude!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));",
            )],
        );
        let mut cg = ClassGraph::default();
        scan_rs(&repo, "c/src/lib.rs", "c", true, &mut cg);
        assert_eq!(cg.unresolved.len(), 1, "{:?}", cg.unresolved);
    }

    // a byte or C raw string closes at its own quote: the include after it is real
    // rivet: verifies REQ-026
    #[test]
    fn a_prefixed_raw_string_does_not_hide_a_real_include() {
        for (name, text) in [
            ("br", "let b = br\"\\\"; include!(concat!(\"a\", \"b\"));\n"),
            (
                "cr",
                "let c = cr#\"\\\"#; include!(concat!(\"a\", \"b\"));\n",
            ),
            (
                "char-u",
                "let q = '\\u{22}'; let s = \"x\"; include!(concat!(\"a\", \"b\"));\n",
            ),
            (
                "char-mb",
                "let e = 'é'; let s = \"x\"; include!(concat!(\"a\", \"b\"));\n",
            ),
            (
                // the quote closing an unrecognised char must not pair with the next
                "char-pairing",
                "let a = ['é','\"']; include!(concat!(a, b)); let z = '\"';\n",
            ),
            (
                "unterminated",
                "let s = \"no end; include!(concat!(a, b));\n",
            ),
        ] {
            let repo = tree(&format!("prefixed-{name}"), &[("c/src/lib.rs", text)]);
            let mut cg = ClassGraph::default();
            scan_rs(&repo, "c/src/lib.rs", "c", true, &mut cg);
            assert_eq!(cg.unresolved.len(), 1, "{name}: {:?}", cg.unresolved);
        }
    }

    // sieve#71: gale's xtask scans for include macros by name
    // rivet: verifies REQ-026
    #[test]
    fn a_macro_name_inside_a_string_literal_is_not_a_call() {
        let repo = tree(
            "inliteral",
            &[(
                "c/src/lib.rs",
                concat!(
                    "for mac in [\"include!(\", \"include_str!(\", \"include_bytes!(\"] {}\n",
                    "let t = \"include!(\\\"../gen.rs\\\");\";\n",
                    "let r = r#\"include_dir!(x) #[path = \"y.rs\"]\"#;\n",
                    "include!(concat!(\"a\", \"b\"));\n",
                ),
            )],
        );
        let mut cg = ClassGraph::default();
        scan_rs(&repo, "c/src/lib.rs", "c", true, &mut cg);
        // only the real, non-literal include! call fails closed
        assert_eq!(cg.unresolved.len(), 1, "{:?}", cg.unresolved);
        assert!(
            format!("{:?}", cg.unresolved).contains("concat!(\\\"a\\\""),
            "{:?}",
            cg.unresolved
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_a_claim_claims_its_target() {
        let repo = tree(
            "symlink",
            &[("c/src/lib.rs", "mod x;"), ("other/x.rs", "pub fn x() {}")],
        );
        std::os::unix::fs::symlink("../../other/x.rs", repo.root.join("c/src/x.rs")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", repo.root.join("c/src/out.rs")).unwrap();
        let mut cg = ClassGraph::default();
        cg.add("c/".into(), "cargo");
        follow_symlinks(&repo, &mut cg);
        assert_eq!(
            cg.claims.get("other/x.rs"),
            Some(&"symlink"),
            "{:?}",
            cg.claims
        );
        assert_eq!(cg.unresolved.len(), 1, "{:?}", cg.unresolved);
    }

    #[test]
    fn top_level_path_skips_nested_braces() {
        let v = top_level_value(
            r#" world: "w", with: { "a:b/c": generate, path: "x" }, path: "../../wit/hal" "#,
            "path",
        );
        assert_eq!(v.map(str::trim), Some(r#""../../wit/hal""#));
    }
}
