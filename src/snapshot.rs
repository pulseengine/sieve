//! The two commits of a change set, read from the object store alone (REQ-050).
//!
//! Whatever lets a class be skipped comes from here: the changed paths are what
//! differs between the trees of the two commits, and the config and every file
//! the build graph reads are the bytes of the head's objects, written into a new
//! folder. The working tree, the index, attributes, filters, replacement objects,
//! grafts, the environment's `GIT_*` variables and the user's git settings take
//! no part. Every object is checked against its own name.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The head's files on disk, removed when dropped.
pub struct Snapshot {
    pub root: PathBuf,
    pub tree: std::rc::Rc<Tree>,
    /// What differs between the two commits; a renamed file is two paths.
    pub changed: Vec<String>,
}

/// What a commit holds.
#[derive(Debug, Default)]
pub struct Tree {
    /// Every path, those in `odd` too.
    pub files: Vec<String>,
    /// Links, submodules and entries of an unknown kind. They are not written
    /// out: nobody can say what a job reads through them.
    pub odd: Vec<String>,
    /// A `.gitattributes` that sets a filter (Git LFS, encryption): a file of the
    /// commit is then not the text a job reads.
    pub filter: Option<String>,
}

type Entries = BTreeMap<String, (u16, gix::ObjectId)>;

/// All files of the head together.
const MAX_BYTES: u64 = 1 << 30;

impl Drop for Snapshot {
    fn drop(&mut self) {
        // the folder `take` made; nobody else writes there
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The head commit, before anything is written.
pub struct Head {
    store: Store,
    entries: Entries,
}

impl Head {
    pub fn open(root: &Path, spec: &str) -> Result<Self, String> {
        let store = Store::open(root)?;
        let entries = store.entries(spec)?;
        Ok(Head { store, entries })
    }

    /// The text of a plain file; `None` when there is no file of that name.
    pub fn text(&self, name: &str) -> Result<Option<String>, String> {
        let Some((mode, id)) = self.entries.get(name) else {
            return Ok(None);
        };
        if !plain(*mode) {
            return Err(format!("{name} is not a plain file"));
        }
        let data = self.store.data(*id, gix::objs::Kind::Blob)?;
        String::from_utf8(data)
            .map(Some)
            .map_err(|_| format!("{name} is not UTF-8"))
    }

    /// Writes the head's files into a new folder and compares with `base`.
    pub fn against(self, base: &str) -> Result<Snapshot, String> {
        let (new, old) = (&self.entries, self.store.entries(base)?);
        let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
        let changed = paths
            .into_iter()
            .filter(|p| old.get(*p) != new.get(*p))
            .cloned()
            .collect();
        twins(new.keys())?;
        let (odd, files): (Vec<_>, Vec<_>) = new.iter().partition(|(_, (m, _))| !plain(*m));
        let mut size = 0;
        for (_, (_, id)) in &files {
            size += self.store.size(*id)?;
            if size > MAX_BYTES {
                return Err(format!(
                    "the files of the head are more than {MAX_BYTES} bytes"
                ));
            }
        }
        // from here on the folder is removed whatever happens
        let mut filter = None;
        for (path, (_, id)) in &files {
            let name = path.rsplit('/').next().unwrap_or_default();
            if filter.is_none() && name.eq_ignore_ascii_case(".gitattributes") {
                let data = self.store.data(*id, gix::objs::Kind::Blob)?;
                let sets = data.windows(7).any(|w| w == b"filter=");
                filter = sets.then(|| path.to_string());
            }
        }
        let s = Snapshot {
            root: folder()?,
            tree: std::rc::Rc::new(Tree {
                files: new.keys().cloned().collect(),
                odd: odd.into_iter().map(|(p, _)| p.clone()).collect(),
                filter,
            }),
            changed,
        };
        for (path, (_, id)) in &files {
            let data = self.store.data(*id, gix::objs::Kind::Blob)?;
            write(&s.root.join(path), &data).map_err(|e| format!("write {path}: {e}"))?;
        }
        // a disk can change a name, or take two names for one
        let there = listing(&s.root).map_err(|e| format!("{}: {e}", s.root.display()))?;
        if !there.iter().eq(files.iter().map(|(p, _)| *p)) {
            return Err("the disk does not keep the names of the head's files apart".into());
        }
        Ok(s)
    }
}

/// Every file below `root`, by its path there.
fn listing(root: &Path) -> std::io::Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    let mut todo = vec![String::new()];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(root.join(&dir))? {
            let e = e?;
            let path = format!("{dir}{}", e.file_name().to_string_lossy());
            if e.file_type()?.is_dir() {
                todo.push(path + "/");
            } else {
                out.insert(path);
            }
        }
    }
    Ok(out)
}

fn plain(mode: u16) -> bool {
    [0o100644, 0o100755].contains(&mode)
}

/// Two names that differ only in upper and lower case are one file on some
/// disks and two on others.
fn twins<'a>(paths: impl Iterator<Item = &'a String>) -> Result<(), String> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for p in paths {
        let folders = p.rmatch_indices('/').map(|(i, _)| &p[..i]);
        for x in std::iter::once(&p[..]).chain(folders) {
            match seen.insert(x.to_lowercase(), x) {
                Some(y) if y != x => {
                    return Err(format!("{x} and {y} differ only in upper and lower case"))
                }
                // a folder seen before, and so is every folder above it
                Some(_) => break,
                None => {}
            }
        }
    }
    Ok(())
}

/// A new folder that only this user can enter.
fn folder() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    for n in 0..100 {
        let d = base.join(format!("sieve-head-{}-{n}", std::process::id()));
        match b.create(&d) {
            Ok(()) => {
                return d
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", d.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", d.display())),
        }
    }
    Err(format!("{}: no free name for a folder", base.display()))
}

/// Fails when the file is there already, under whatever spelling: then the disk
/// takes two names of the commit for one.
fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(data)
}

struct Store(gix::Repository);

impl Store {
    fn open(root: &Path) -> Result<Self, String> {
        // isolated: no GIT_* variable and no setting of the user
        let o = gix::open::Options::isolated().config_overrides(["core.useReplaceRefs=false"]);
        gix::open_opts(root, o)
            .map(Store)
            .map_err(|e| format!("open repository {}: {e}", root.display()))
    }

    fn size(&self, id: gix::ObjectId) -> Result<u64, String> {
        let h = self.0.find_header(id);
        h.map(|h| h.size()).map_err(|e| format!("read {id}: {e}"))
    }

    fn data(&self, id: gix::ObjectId, kind: gix::objs::Kind) -> Result<Vec<u8>, String> {
        let mut o = self
            .0
            .find_object(id)
            .map_err(|e| format!("read {id}: {e}"))?;
        if o.kind != kind {
            return Err(format!("{id} is a {}, not a {kind}", o.kind));
        }
        match gix::objs::compute_hash(id.kind(), kind, &o.data) {
            Ok(h) if h == id => Ok(std::mem::take(&mut o.data)),
            _ => Err(format!("read {id}: the object is damaged")),
        }
    }

    /// Every path of the commit `spec` with its mode and object.
    fn entries(&self, spec: &str) -> Result<Entries, String> {
        let mut id = self
            .0
            .rev_parse_single(spec)
            .map_err(|e| format!("resolve {spec}: {e}"))?
            .detach();
        // a tag names a commit
        for _ in 0..8 {
            let kind = self.0.find_header(id);
            let kind = kind.map_err(|e| format!("read {spec}: {e}"))?.kind();
            if kind != gix::objs::Kind::Tag {
                break;
            }
            let data = self.data(id, kind)?;
            id = gix::objs::TagRef::from_bytes(&data, id.kind())
                .map_err(|e| format!("read {spec}: {e}"))?
                .target();
        }
        let data = self.data(id, gix::objs::Kind::Commit)?;
        let top = gix::objs::CommitRef::from_bytes(&data, id.kind())
            .map_err(|e| format!("read {spec}: {e}"))?
            .tree();
        let mut out = Entries::new();
        let mut todo = vec![(String::new(), top)];
        while let Some((dir, id)) = todo.pop() {
            let data = self.data(id, gix::objs::Kind::Tree)?;
            let tree = gix::objs::TreeRef::from_bytes(&data, id.kind())
                .map_err(|e| format!("read {id}: {e}"))?;
            let mut names = BTreeSet::new();
            for e in &tree.entries {
                let name = std::str::from_utf8(e.filename)
                    .map_err(|_| format!("{dir}: a name that is not UTF-8"))?;
                let bad = ["", ".", ".."].contains(&name)
                    || name.contains(['/', '\\', '\0'])
                    || name.eq_ignore_ascii_case(".git")
                    || !names.insert(name);
                if bad {
                    return Err(format!("{dir}{name}: not a usable name"));
                }
                let (path, mode) = (format!("{dir}{name}"), e.mode.value());
                if mode == 0o040000 {
                    todo.push((format!("{path}/"), e.oid.to_owned()));
                } else {
                    out.insert(path, (mode, e.oid.to_owned()));
                }
            }
        }
        Ok(out)
    }
}
