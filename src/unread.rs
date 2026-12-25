//! `sieve unread`: the files a job claims not to read, and a copy without them.
//!
//! A class skips a change because its `not_read` list (or `[inert]`) names the
//! file. The list is written by hand, so it can be wrong. A run of the job in a
//! copy without these files shows it: a job that needs one fails. sieve makes
//! that copy itself and never removes a file anywhere else.

use crate::classify;
use crate::config::Config;
use crate::gitrepo::{self, Kind};
use crate::graph::{self, Graph};
use crate::repo::Repo;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The tracked files whose change alone skips a job that reads the outputs
/// `classes`. classify itself is asked, so the two cannot differ.
fn unread(
    repo: &Repo,
    cfg: &Config,
    g: &Graph,
    classes: &[String],
    tracked: &[String],
) -> Result<Vec<String>, String> {
    let mut out = vec![];
    for f in tracked {
        let v = classify::classify(repo, cfg, std::slice::from_ref(f), g)?;
        if classes.iter().all(|c| v.classes.get(c) == Some(&false)) {
            out.push(f.clone());
        }
    }
    Ok(out)
}

/// The working file at `path` is what HEAD has.
fn unchanged(path: &Path, kind: Kind, data: &[u8]) -> bool {
    let Ok(m) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if kind == Kind::Link {
        return std::fs::read_link(path).is_ok_and(|t| t.to_str().map(str::as_bytes) == Some(data));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (m.permissions().mode() & 0o100 != 0) != (kind == Kind::Program) {
            return false;
        }
    }
    m.is_file() && std::fs::read(path).is_ok_and(|b| b == data)
}

/// Creates `path` below `copy` (a real name), never through a link that leaves it.
fn write(copy: &Path, path: &Path, kind: Kind, data: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    if let Some(dir) = path.parent() {
        if !real(dir).is_some_and(|r| r.starts_with(copy)) {
            return Err(Error::other("a link leads out of the copy"));
        }
        std::fs::create_dir_all(dir)?;
    }
    if kind == Kind::Link {
        let to = std::str::from_utf8(data).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, path);
        #[cfg(not(unix))]
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!("a link to {to}"),
        ));
    }
    let mut o = std::fs::OpenOptions::new();
    // never through or over something that is there
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(if kind == Kind::Program { 0o755 } else { 0o644 });
    }
    o.open(path)?.write_all(data)
}

/// The files of HEAD in a new folder `copy`, without `leave_out`. Every byte
/// comes from the object database; nothing outside the folder made here is
/// written, and nothing is ever removed.
fn copy_without(repo: &Repo, copy: &Path, leave_out: &[String]) -> Result<(), String> {
    let full = |p: &Path| {
        p.canonicalize()
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    let parent = match copy.parent() {
        Some(p) if !p.as_os_str().is_empty() => full(p)?,
        _ => full(Path::new("."))?,
    };
    let name = copy
        .file_name()
        .ok_or(format!("{} names no new folder", copy.display()))?;
    let copy = parent.join(name);
    // this one, the main folder of a linked worktree, or any other
    let inside = |d: &Path| {
        std::fs::symlink_metadata(d.join(".git")).is_ok()
            || ["HEAD", "objects", "refs"]
                .iter()
                .all(|f| d.join(f).exists())
    };
    if let Some(d) = parent.ancestors().find(|d| inside(d)) {
        return Err(format!(
            "{} is inside the repository {}",
            copy.display(),
            d.display()
        ));
    }
    let uncommitted = |what: &str| format!("uncommitted changes ({what}), the copy is of HEAD");
    let head = gitrepo::head(&repo.root)?;
    if !head.files.iter().map(|f| &f.0).eq(repo.tracked()?.iter()) {
        return Err(uncommitted("another list of files"));
    }
    for (path, kind, id) in head.files.iter().filter(|f| f.1 != Kind::Submodule) {
        if !unchanged(&repo.path(path), *kind, &head.data(*id)?) {
            return Err(uncommitted(path));
        }
    }
    // fails when anything is there already, an empty folder or a link included
    std::fs::create_dir(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
    // links last, so that no file is written through one
    for links in [false, true] {
        for (path, kind, id) in &head.files {
            if (*kind == Kind::Link) != links || leave_out.contains(path) {
                continue;
            }
            if *kind == Kind::Submodule {
                std::fs::create_dir_all(copy.join(path)).map_err(|e| format!("{path}: {e}"))?;
                continue;
            }
            write(&copy, &copy.join(path), *kind, &head.data(*id)?)
                .map_err(|e| format!("{path}: {e}; the copy is incomplete"))?;
        }
    }
    let bad = |what: String| format!("{what}; don't use the copy");
    // a disk that ignores case, or a link, can still show a file left out
    for path in leave_out {
        if std::fs::symlink_metadata(copy.join(path)).is_ok() {
            return Err(bad(format!(
                "{path} is still in the copy under another name"
            )));
        }
    }
    let source = full(&repo.root)?;
    for (path, _, _) in head.files.iter().filter(|f| f.1 == Kind::Link) {
        match copy.join(path).canonicalize() {
            Ok(to) if to.starts_with(&source) || source.starts_with(&to) => {
                return Err(bad(format!("the link {path} leads back to the full tree")));
            }
            Ok(to) if !to.starts_with(&copy) => crate::log::err!(
                "sieve unread: WARNING: the link {path} leads out of the copy, to {}",
                to.display()
            ),
            _ => {}
        }
    }
    Ok(())
}

/// The build folders outside the copy that cargo uses for a job run in it.
/// When the full tree is built there too, before or after, cargo can take
/// those programs, and the run says nothing about the copy.
fn outside_build_folders(copy: &Path) -> Vec<PathBuf> {
    let Ok(copy) = copy.canonicalize() else {
        return vec![];
    };
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cargo")));
    let tree = Repo {
        root: copy.clone(),
        git: false,
        commit: None,
        names: None,
    };
    // the copy's own config files count for a job that runs in their folder
    let own = tree.walk("").into_iter().map(|f| copy.join(f));
    let own = own.filter(|f| {
        f.parent().is_some_and(|d| d.ends_with(".cargo"))
            && f.file_stem().is_some_and(|s| s == "config")
    });
    let above = copy.ancestors().skip(1).map(|d| d.join(".cargo"));
    let above = above
        .chain(home)
        .flat_map(|d| [d.join("config"), d.join("config.toml")]);
    let mut todo: Vec<PathBuf> = own.chain(above).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut set: Vec<(&str, PathBuf)> = vec![];
    while let Some(f) = todo.pop() {
        if !seen.insert(f.clone()) {
            continue;
        }
        let Some(doc) = std::fs::read_to_string(&f)
            .ok()
            .and_then(|t| t.parse::<toml::Table>().ok())
            .map(toml::Value::Table)
        else {
            continue;
        };
        let dir = f.parent().unwrap_or(Path::new(""));
        todo.extend(
            graph::config_includes(&doc)
                .into_iter()
                .flatten()
                .map(|i| dir.join(i)),
        );
        for key in ["target-dir", "build-dir"] {
            let to = doc.get("build").and_then(|b| b.get(key));
            if let (Some(to), Some(top)) = (to.and_then(toml::Value::as_str), dir.parent()) {
                let to = to.replace("{workspace-root}", &copy.to_string_lossy());
                set.push((key, top.join(to)));
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    for (key, vars) in [
        (
            "target-dir",
            &["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"][..],
        ),
        ("build-dir", &["CARGO_BUILD_BUILD_DIR"][..]),
    ] {
        // the environment wins; a relative path in it starts where cargo runs
        let env = vars
            .iter()
            .find_map(|v| std::env::var_os(v).filter(|d| !d.is_empty()));
        match env {
            Some(d) => {
                out.insert(copy.join(d));
            }
            None => out.extend(
                set.iter()
                    .filter(|(k, _)| *k == key)
                    .map(|(_, d)| d.clone()),
            ),
        }
    }
    out.into_iter()
        // cargo puts a hash of the workspace's path there
        .filter(|d| !d.to_string_lossy().contains("{workspace-path-hash}"))
        .filter(|d| {
            // any other placeholder names a folder only cargo knows
            d.to_string_lossy().contains('{')
                || !lexical(d).starts_with(&copy)
                || real(d).is_some_and(|r| !r.starts_with(&copy))
        })
        .collect()
}

/// `p` without `.` and `..`, whether it exists or not.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// The real name of `p`, or of the nearest folder above it that exists.
fn real(p: &Path) -> Option<PathBuf> {
    p.ancestors().find_map(|d| d.canonicalize().ok())
}

pub fn cmd(root: PathBuf, cfg: &Config, classes: &[String], copy: Option<&Path>) -> ExitCode {
    if classes.is_empty() {
        return crate::usage_error("unread needs --class <name>, once per output the job reads");
    }
    if let Some(c) = classes
        .iter()
        .find(|c| !cfg.classes.iter().any(|k| &k.name == *c))
    {
        return crate::usage_error(&format!("--class {c}: no such class in the config"));
    }
    let repo = Repo {
        root,
        git: true,
        commit: None,
        names: None,
    };
    let refuse = |e: String| {
        crate::log::err!("sieve unread: refused: {e}");
        ExitCode::from(3)
    };
    let g = match graph::derive(&repo, cfg) {
        Ok(g) => g,
        Err(e) => return refuse(format!("build graph unreadable: {}", e.message)),
    };
    let tracked = match repo.tracked() {
        Ok(t) => t,
        Err(e) => return refuse(e),
    };
    // a submodule is a directory here, and what is gone is gone
    let files = match unread(&repo, cfg, &g, classes, &tracked) {
        Ok(f) => f,
        Err(e) => return refuse(e),
    };
    let files: Vec<String> = files
        .into_iter()
        .filter(|f| repo.path(f).is_symlink() || repo.is_file(f))
        .collect();
    if let Some(copy) = copy {
        if let Err(e) = copy_without(&repo, copy, &files) {
            return refuse(e);
        }
    }
    for f in &files {
        crate::log::out!("{f}");
    }
    for d in copy.into_iter().flat_map(outside_build_folders) {
        crate::log::err!(
            "sieve unread: WARNING: for a job in the copy cargo uses the build folder {}, outside \
             the copy. If the full tree is built there too, cargo can run those programs, and the \
             result says nothing about the copy. Give the copy a build folder nothing else uses",
            d.display()
        );
    }
    crate::log::err!(
        "sieve unread: {} file(s) {}",
        files.len(),
        if copy.is_some() {
            "left out of the copy"
        } else {
            "listed"
        }
    );
    ExitCode::SUCCESS
}
