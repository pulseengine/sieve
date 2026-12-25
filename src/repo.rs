//! The repository on disk. With `git = false` sieve reads no git data at all
//! (plant's `--paths-file` and `graph` without .git); with `git = true` it reads
//! the index in-process through gix, never through a `git` process.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct Repo {
    pub root: PathBuf,
    pub git: bool,
    /// The commit `root` was written from; then nothing else says which files
    /// there are.
    pub commit: Option<Rc<crate::snapshot::Tree>>,
    /// Set by the graph walk only: a name that is not there in this spelling
    /// is looked up in any case, as macOS and Windows do when the job runs.
    pub names: Option<Names>,
}

/// Every tracked file and folder (`d/`) under its name in small letters.
#[derive(Default)]
pub struct Names {
    by: BTreeMap<String, BTreeSet<String>>,
    /// The names together are too long to keep; some are missing.
    pub too_many: bool,
    /// Submodules without their files.
    pub unfetched: Vec<String>,
    since: Option<std::time::Instant>,
    late: std::cell::Cell<bool>,
    /// A folder that is there and cannot be listed: what it holds is unknown.
    pub unlisted: RefCell<Option<String>>,
    manifests: RefCell<BTreeMap<String, Option<Rc<toml::Value>>>>,
}

const MAX_NAMES: usize = 64 << 20;
const MAX_FILE: u64 = 128 << 20;
/// For one graph; a real repository takes about a second.
const MAX_TIME: std::time::Duration = std::time::Duration::from_secs(120);

impl Names {
    pub fn new(tracked: &[String]) -> Self {
        let mut n = Names {
            since: Some(std::time::Instant::now()),
            ..Names::default()
        };
        let mut size = 0;
        for p in tracked {
            let folders = p.rmatch_indices('/').map(|(i, _)| &p[..=i]);
            for x in std::iter::once(&p[..]).chain(folders) {
                if !n.by.entry(x.to_lowercase()).or_default().insert(x.into()) {
                    break; // and so is every folder above it
                }
                size += 2 * x.len();
            }
            if size > MAX_NAMES {
                n.too_many = true;
                break;
            }
        }
        n
    }

    /// A tracked path that is a folder on disk is a submodule.
    pub fn with_unfetched(mut self, root: &Path, tracked: &[String]) -> Self {
        let empty = |p: &&String| {
            let p = root.join(p);
            std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir())
                && std::fs::read_dir(&p).is_ok_and(|mut d| d.next().is_none())
        };
        self.unfetched = tracked.iter().filter(empty).cloned().collect();
        self
    }

    /// The time for the walk is over: from now on it finds nothing, and
    /// whoever started it must throw the result away.
    pub fn late(&self) -> bool {
        if !self.late.get() && self.since.is_some_and(|s| s.elapsed() > limit()) {
            self.late.set(true);
        }
        self.late.get()
    }

    /// Every spelling of `rel`, a file or a folder (`d/`).
    pub fn spellings(&self, rel: &str) -> impl Iterator<Item = &String> {
        let l = rel.trim_end_matches('/').to_lowercase();
        let (file, folder) = (self.by.get(&l), self.by.get(&format!("{l}/")));
        file.into_iter().chain(folder).flatten()
    }

    fn holds_files(&self, rel: &str) -> bool {
        self.by.contains_key(&format!("{}/", rel.to_lowercase()))
            || rel
                .match_indices('/')
                .any(|(i, _)| self.by.contains_key(&rel[..i].to_lowercase()))
    }
}

/// Lexically join `base` (repository-relative) and `p`. None if the result
/// leaves the repository. The repository root is "".
pub fn norm(base: &str, p: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let joined = if p.starts_with('/') {
        p.to_string()
    } else {
        format!("{base}/{p}")
    };
    if p.starts_with('/') {
        return None;
    }
    for c in joined.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            c => parts.push(c),
        }
    }
    Some(parts.join("/"))
}

/// A repository path as sieve writes it: `/` between components. Only
/// Windows separates with `\\`; anywhere else that is a character of the name.
pub fn slashed(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s.into_owned()
    }
}

/// Git's own directory: not repository content, and it can hold credentials.
fn in_dot_git(rel: &str) -> bool {
    rel.split('/')
        .next()
        .is_some_and(|c| c.eq_ignore_ascii_case(".git"))
}

/// The file `rel` really names, with every link in it followed by hand
/// (canonicalize is not available to the WASI component, which therefore
/// refuses every absolute link). A link that leaves the repository or enters
/// .git is refused: its target is not
/// part of the change set sieve judges, and may hold credentials.
pub fn resolve(root: &Path, rel: &str) -> std::io::Result<String> {
    let refuse = |why: &str| Error::new(ErrorKind::PermissionDenied, why.to_string());
    let mut todo: Vec<String> = rel.split('/').rev().map(str::to_string).collect();
    let mut at: Vec<String> = Vec::new();
    let mut links = 0;
    while let Some(c) = todo.pop() {
        match c.as_str() {
            "" | "." => continue,
            ".." => {
                at.pop()
                    .ok_or_else(|| refuse("a link leaves the repository"))?;
                continue;
            }
            c => at.push(c.to_string()),
        }
        if in_dot_git(&at[0]) {
            return Err(refuse("a link enters .git"));
        }
        let here = root.join(at.join("/"));
        if std::fs::symlink_metadata(&here)?.file_type().is_symlink() {
            links += 1;
            if links > 40 {
                return Err(refuse("too many links"));
            }
            let to = std::fs::read_link(&here)?;
            at.pop();
            let to = if to.is_absolute() {
                at.clear();
                root.canonicalize()
                    .ok()
                    .and_then(|r| to.strip_prefix(r).ok().map(Path::to_path_buf))
                    .ok_or_else(|| refuse("a link leaves the repository"))?
            } else {
                to
            };
            todo.extend(slashed(&to).split('/').rev().map(str::to_string));
        }
    }
    Ok(at.join("/"))
}

fn read_regular(p: &Path) -> std::io::Result<Vec<u8>> {
    // a device or pipe may never end
    let m = std::fs::metadata(p)?;
    if !m.is_file() {
        return Err(Error::new(ErrorKind::InvalidInput, "not a regular file"));
    }
    if m.len() > MAX_FILE {
        return Err(Error::new(ErrorKind::InvalidInput, "too large to read"));
    }
    std::fs::read(p)
}

/// Read a repository file. A link inside the repository is followed.
pub fn read_file(root: &Path, rel: &str) -> std::io::Result<Vec<u8>> {
    read_regular(&root.join(resolve(root, rel)?))
}

/// Read a file whose own path decides something (the config, the required
/// contexts, a workflow): no link anywhere below `root`. A path given
/// outside the root is the caller's, not the repository's, and only has to
/// be a regular file.
pub fn read_unlinked(root: &Path, path: &Path) -> std::io::Result<String> {
    if let Some(rel) = below(root, path) {
        let refuse = |why: &str| Err(Error::new(ErrorKind::PermissionDenied, why.to_string()));
        if in_dot_git(&rel) {
            return refuse("lies in .git");
        }
        let mut here = root.to_path_buf();
        for c in rel.split('/') {
            // On a file system that folds names (macOS, Windows) the opened
            // file may be spelled differently in the change set.
            let listed = std::fs::read_dir(&here)?
                .flatten()
                .any(|e| e.file_name().to_str() == Some(c));
            here.push(c);
            if !listed && std::fs::symlink_metadata(&here).is_ok() {
                return refuse("exists only under another spelling of its name");
            }
            if std::fs::symlink_metadata(&here)?.file_type().is_symlink() {
                return refuse(
                    "is a link, or lies in a linked directory; sieve does not follow it",
                );
            }
        }
    }
    String::from_utf8(read_regular(path)?)
        .map_err(|_| Error::new(ErrorKind::InvalidData, "is not UTF-8"))
}

/// `path` relative to `root`, lexically, when it lies below it. An absolute
/// path is also compared with the root's real name.
pub fn below(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok().map(Path::to_path_buf);
    let rel = rel.or_else(|| {
        let real = root.canonicalize().ok()?;
        // In the WASI component the root's real name is just `/` (it sees no
        // host path), and every absolute path would seem to lie below it.
        real.parent()?;
        let dir = path.parent()?;
        path.strip_prefix(&real)
            .map(Path::to_path_buf)
            .ok()
            .or_else(|| {
                let dir = dir.canonicalize().ok()?;
                Some(dir.strip_prefix(&real).ok()?.join(path.file_name()?))
            })
    })?;
    norm("", &slashed(&rel)).filter(|r| !r.is_empty())
}

pub fn dirname(p: &str) -> &str {
    p.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

pub fn basename(p: &str) -> &str {
    p.rsplit_once('/').map(|(_, b)| b).unwrap_or(p)
}

/// Test hook: SIEVE_FAULT=late makes every walk run out of time.
fn limit() -> std::time::Duration {
    match std::env::var("SIEVE_FAULT") {
        Ok(v) if v.split(',').any(|k| k == "late") => std::time::Duration::ZERO,
        _ => MAX_TIME,
    }
}

impl Repo {
    /// What the folder `rel` holds; nothing when there is no such folder.
    pub fn list(&self, rel: &str) -> Vec<std::fs::DirEntry> {
        let all = std::fs::read_dir(self.path(rel)).and_then(|d| d.collect::<Result<Vec<_>, _>>());
        match (all, &self.names) {
            (Ok(v), _) => return v,
            (Err(e), Some(n))
                if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                n.unlisted.borrow_mut().get_or_insert(rel.to_string());
            }
            _ => {}
        }
        vec![]
    }
    fn late(&self) -> bool {
        self.names.as_ref().is_some_and(Names::late)
    }
    /// `rel` as the repository spells it.
    fn spelled<'a>(&'a self, rel: &'a str) -> &'a str {
        match &self.names {
            Some(n) if std::fs::symlink_metadata(self.root.join(rel)).is_err() => n
                .spellings(rel)
                .next()
                .map_or(rel, |s| s.trim_end_matches('/')),
            _ => rel,
        }
    }
    /// A manifest, parsed once in a graph walk: every member asks for its root.
    pub fn manifest(&self, rel: &str) -> Option<Rc<toml::Value>> {
        let parse = || Some(Rc::new(toml::from_str(&self.read(rel).ok()?).ok()?));
        let Some(n) = &self.names else {
            return parse();
        };
        if let Some(known) = n.manifests.borrow().get(rel) {
            return known.clone();
        }
        let v = parse();
        n.manifests.borrow_mut().insert(rel.to_string(), v.clone());
        v
    }
    pub fn path(&self, rel: &str) -> PathBuf {
        let rel = self.spelled(rel);
        if rel.is_empty() {
            self.root.clone()
        } else {
            self.root.join(rel)
        }
    }
    pub fn is_dir(&self, rel: &str) -> bool {
        self.path(rel).is_dir()
    }
    pub fn is_file(&self, rel: &str) -> bool {
        self.path(rel).is_file()
    }
    pub fn exists(&self, rel: &str) -> bool {
        self.path(rel).exists()
    }
    pub fn bytes(&self, rel: &str) -> std::io::Result<Vec<u8>> {
        if self.late() {
            return Err(Error::new(ErrorKind::TimedOut, "the time is over"));
        }
        read_file(&self.root, self.spelled(rel))
    }
    pub fn read(&self, rel: &str) -> std::io::Result<String> {
        let b = self.bytes(rel)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }

    /// An existing directory is claimed as a prefix ("d/"), anything else exactly.
    pub fn claim_for(&self, rel: Option<String>) -> Option<String> {
        let rel = rel?;
        if rel.is_empty() {
            return None;
        }
        Some(if self.is_dir(&rel) {
            format!("{}/", rel.trim_end_matches('/'))
        } else {
            rel
        })
    }

    /// `rel` is a cargo build folder: it has the tag cargo writes there and no
    /// file git tracks. The name alone says nothing, `target` can be a source
    /// folder.
    fn is_build_dir(&self, rel: &str) -> bool {
        basename(rel) == "target"
            && self.is_file(&format!("{rel}/CACHEDIR.TAG"))
            && match &self.names {
                Some(n) => !n.holds_files(rel),
                None => self.untracked(rel),
            }
    }

    fn untracked(&self, rel: &str) -> bool {
        if let Some(c) = &self.commit {
            return !c.files.iter().any(|p| p.starts_with(&format!("{rel}/")));
        }
        !self.root.join(".git").exists()
            || crate::gitrepo::index_paths(&self.root)
                .is_ok_and(|all| !all.iter().any(|p| p.starts_with(&format!("{rel}/"))))
    }

    /// Files under `rel` (repository-relative), skipping .git and cargo's
    /// build folders.
    pub fn walk(&self, rel: &str) -> Vec<String> {
        let mut out = Vec::new();
        if rel.starts_with('/') {
            return out; // no folder of the repository
        }
        let mut todo = vec![rel.to_string()];
        while let Some(d) = todo.pop() {
            if self.late() {
                break;
            }
            let mut ents = self.list(&d);
            ents.sort_by_key(|e| e.file_name());
            for e in ents {
                let name = e.file_name().to_string_lossy().into_owned();
                let r = if d.is_empty() {
                    name.clone()
                } else {
                    format!("{d}/{name}")
                };
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    if name != ".git" && !self.is_build_dir(&r) {
                        todo.push(r);
                    }
                } else {
                    out.push(r);
                }
            }
        }
        out.sort();
        out
    }

    /// The repository's files. In git mode the index (an error is an error).
    /// Otherwise the index too when the tree is a git repository (read
    /// in-process, no git call), so untracked residue such as worktrees,
    /// build logs and bytecode is not read; a walk when there is no .git or
    /// its index cannot be read. The walk lists a superset, so the fallback
    /// can only widen what the docs rule counts as naming a file.
    pub fn tracked(&self) -> Result<Vec<String>, String> {
        if let Some(c) = &self.commit {
            return Ok(c.files.clone());
        }
        if self.git {
            return crate::gitrepo::index_paths(&self.root);
        }
        if self.root.join(".git").exists() {
            if let Ok(paths) = crate::gitrepo::index_paths(&self.root) {
                return Ok(paths);
            }
        }
        Ok(self.walk(""))
    }

    /// Glob a pattern of `*`/`?` components against the tree.
    pub fn glob(&self, pattern: &str) -> Vec<String> {
        let mut cur = vec![String::new()];
        let mut comps: Vec<&str> = pattern
            .split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .collect();
        comps.dedup_by(|a, b| *a == "**" && *b == "**");
        for comp in comps {
            let mut next = Vec::new();
            for base in &cur {
                if self.late() {
                    return vec![];
                }
                if comp == ".." {
                    if let Some(n) = norm(base, "..") {
                        next.push(n);
                    }
                } else if comp == "**" {
                    // this directory and every one below it
                    let mut todo = vec![base.clone()];
                    while let Some(d) = todo.pop() {
                        for e in self.list(&d) {
                            let name = e.file_name().to_string_lossy().into_owned();
                            let hidden = name.starts_with('.');
                            let r = if d.is_empty() {
                                name
                            } else {
                                format!("{d}/{name}")
                            };
                            if e.file_type().is_ok_and(|t| t.is_dir())
                                && !hidden
                                && !self.is_build_dir(&r)
                            {
                                todo.push(r);
                            }
                        }
                        next.push(d);
                    }
                } else if !comp.contains(['*', '?', '[']) {
                    let p = if base.is_empty() {
                        comp.to_string()
                    } else {
                        format!("{base}/{comp}")
                    };
                    if self.exists(&p) {
                        next.push(p);
                    }
                } else {
                    for e in self.list(base) {
                        let name = e.file_name().to_string_lossy().into_owned();
                        if !name.starts_with('.') && wildcard(comp, &name) {
                            next.push(if base.is_empty() {
                                name
                            } else {
                                format!("{base}/{name}")
                            });
                        }
                    }
                }
            }
            // `**` finds a directory once for each one above it
            next.sort();
            next.dedup();
            cur = next;
        }
        cur.sort();
        cur.dedup();
        cur.retain(|p| !p.is_empty());
        cur
    }
}

/// `*` and `?` wildcard match of one path component.
pub fn wildcard(pat: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (pat.chars().collect(), s.chars().collect());
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Lowercase hex of a digest (sha2 0.11 digests no longer format with `{:x}`).
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_resolves_and_refuses_escape() {
        assert_eq!(norm("ffi/src", "../../os/x.rs").as_deref(), Some("os/x.rs"));
        assert_eq!(norm("ffi", "/../a").as_deref(), None);
        assert_eq!(norm("", "..").as_deref(), None);
        assert_eq!(norm("a", "..").as_deref(), Some(""));
    }

    // rivet: verifies REQ-044
    #[cfg(unix)]
    #[test]
    fn a_link_is_read_only_inside_the_repository() {
        use std::os::unix::fs::symlink;
        let top = std::env::temp_dir().join(format!("sieve-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let root = top.join("r");
        for d in ["r/.git", "r/a/b", "r/c"] {
            std::fs::create_dir_all(top.join(d)).unwrap();
        }
        for f in ["out", "r/out", "r/.git/config", "r/a/b/f"] {
            std::fs::write(top.join(f), f).unwrap();
        }
        for (link, to) in [
            ("c/ok", "../a/b/f"),
            ("c/dir", "../a"),
            ("c/up", "../../out"),
            ("c/git", "../.git/config"),
            ("c/loop", "loop"),
            ("c/abs", "/etc/hosts"),
        ] {
            symlink(to, root.join(link)).unwrap();
        }
        let real = root.canonicalize().unwrap();
        symlink(real.join("a/b/f"), root.join("c/abs-in")).unwrap();
        symlink(real.join(".git/config"), root.join("c/abs-git")).unwrap();
        let ok = |p: &str| read_file(&root, p).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(ok("a/b/f").unwrap(), "r/a/b/f");
        assert_eq!(ok("c/ok").unwrap(), "r/a/b/f");
        assert_eq!(ok("c/dir/b/f").unwrap(), "r/a/b/f");
        assert_eq!(ok("c/abs-in").unwrap(), "r/a/b/f");
        for p in [
            "c/up",
            "c/git",
            "c/loop",
            "c/abs",
            "c/abs-git",
            ".git/config",
        ] {
            let e = read_file(&root, p).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::PermissionDenied, "{p}: {e}");
        }
        // a device or pipe in place of a file is refused before it is opened
        let e = read_regular(Path::new("/dev/null")).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "{e}");
        assert_eq!(
            read_file(&root, "nope").unwrap_err().kind(),
            ErrorKind::NotFound
        );
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn wildcards() {
        assert!(wildcard("*-thin", "wdg-thin"));
        assert!(!wildcard("*-thin", "wdg-thick"));
        assert!(wildcard("a?c", "abc"));
    }
}
