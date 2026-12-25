//! In-process git access through gix: no `git` subprocess (REQ-024). Every
//! failure is an `Err`, which the callers turn into run_all.

use std::path::Path;

fn open(root: &Path) -> Result<gix::Repository, String> {
    gix::open(root).map_err(|e| format!("open repository {}: {e}", root.display()))
}

/// Paths changed between merge-base(base, head) and head, as
/// `git diff --name-only --no-renames base...head` reports them: a rename is
/// a deletion plus an addition, directories are not listed, a submodule
/// (gitlink) bump is listed as its path.
pub fn diff_names(root: &Path, base: &str, head: &str) -> Result<Vec<String>, String> {
    let repo = open(root)?;
    let commit = |spec: &str| -> Result<gix::Commit<'_>, String> {
        repo.rev_parse_single(spec)
            .map_err(|e| format!("resolve {spec}: {e}"))?
            .object()
            .map_err(|e| format!("read {spec}: {e}"))?
            .peel_to_commit()
            .map_err(|e| format!("{spec} is not a commit: {e}"))
    };
    let base_c = commit(base)?;
    let head_c = commit(head)?;
    let mb = repo
        .merge_base(base_c.id, head_c.id)
        .map_err(|e| format!("merge-base {base} {head}: {e}"))?
        .ok_or_else(|| format!("{base} and {head} have no merge base"))?;
    let old_tree = repo
        .find_commit(mb)
        .map_err(|e| format!("read merge base: {e}"))?
        .tree()
        .map_err(|e| format!("merge-base tree: {e}"))?;
    let new_tree = head_c.tree().map_err(|e| format!("{head} tree: {e}"))?;
    // Default options: full paths, no rewrite tracking.
    let changes = repo
        .diff_tree_to_tree(&old_tree, &new_tree, gix::diff::Options::default())
        .map_err(|e| format!("tree diff: {e}"))?;
    let mut out: Vec<String> = changes
        .iter()
        .filter(|c| !c.entry_mode().is_tree())
        .map(|c| c.location().to_string())
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// The paths in the repository index, as `git ls-files` lists them.
pub fn index_paths(root: &Path) -> Result<Vec<String>, String> {
    let repo = open(root)?;
    let index = repo.open_index().map_err(|e| format!("read index: {e}"))?;
    let mut out: Vec<String> = index
        .entries()
        .iter()
        .map(|e| e.path(&index).to_string())
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// The last `n` first-parent commits reachable from `refspec`, newest first,
/// each with its first parent. A root commit (no parent) is left out.
pub fn first_parent_commits(
    root: &Path,
    refspec: &str,
    n: usize,
) -> Result<Vec<(String, String)>, String> {
    let repo = open(root)?;
    let tip = repo
        .rev_parse_single(refspec)
        .map_err(|e| format!("resolve {refspec}: {e}"))?
        .object()
        .map_err(|e| format!("read {refspec}: {e}"))?
        .peel_to_commit()
        .map_err(|e| format!("{refspec} is not a commit: {e}"))?
        .id;
    let walk = repo
        .rev_walk([tip])
        .first_parent_only()
        .all()
        .map_err(|e| format!("walk {refspec}: {e}"))?;
    let mut out = Vec::new();
    for info in walk {
        let info = info.map_err(|e| format!("walk {refspec}: {e}"))?;
        if let Some(parent) = info.parent_ids().next() {
            out.push((info.id.to_string(), parent.to_string()));
        }
        if out.len() >= n {
            break;
        }
    }
    Ok(out)
}

/// The clone lacks a part of the history.
pub fn is_shallow(root: &Path) -> Result<bool, String> {
    open(root)?.is_shallow().map_err(|e| e.to_string())
}

/// The text of `path` at merge-base(base, head) and at head, `None` where the
/// path is absent or not a regular file there (REQ-030 reads a workflow's two
/// versions). Bytes that are not UTF-8 read as U+FFFD.
pub fn blob_pair(root: &Path, base: &str, head: &str, path: &str) -> Result<Texts, String> {
    with_pairs(root, base, head, |pair, _| pair(path))
}

/// A file's text at the merge base and at head.
pub type Texts = (Option<String>, Option<String>);

/// [`blob_pair`] for many files, with the links of head (path, target).
pub fn with_pairs<T>(
    root: &Path,
    base: &str,
    head: &str,
    f: impl FnOnce(
        &mut dyn FnMut(&str) -> Result<Texts, String>,
        &dyn Fn() -> Result<Vec<(String, String)>, String>,
    ) -> Result<T, String>,
) -> Result<T, String> {
    let repo = open(root)?;
    let commit = |spec: &str| -> Result<gix::Commit<'_>, String> {
        repo.rev_parse_single(spec)
            .map_err(|e| format!("resolve {spec}: {e}"))?
            .object()
            .map_err(|e| format!("read {spec}: {e}"))?
            .peel_to_commit()
            .map_err(|e| format!("{spec} is not a commit: {e}"))
    };
    let base_c = commit(base)?;
    let head_c = commit(head)?;
    let mb = repo
        .merge_base(base_c.id, head_c.id)
        .map_err(|e| format!("merge-base {base} {head}: {e}"))?
        .ok_or_else(|| format!("{base} and {head} have no merge base"))?;
    let old_tree = repo
        .find_commit(mb)
        .map_err(|e| format!("read merge base: {e}"))?
        .tree()
        .map_err(|e| format!("merge-base tree: {e}"))?;
    let new_tree = head_c.tree().map_err(|e| format!("{head} tree: {e}"))?;
    let read = |tree: &gix::Tree<'_>, path: &str, which: &str| -> Result<Option<String>, String> {
        let Some(entry) = tree
            .lookup_entry_by_path(path)
            .map_err(|e| format!("{path} at {which}: {e}"))?
        else {
            return Ok(None);
        };
        // the text of a link is not the text of the file it names
        if entry.mode().is_link() {
            return Err(format!("{path} at {which} is a link"));
        }
        if !entry.mode().is_blob() {
            return Ok(None);
        }
        let obj = entry
            .object()
            .map_err(|e| format!("{path} at {which}: {e}"))?;
        Ok(Some(String::from_utf8_lossy(&obj.data).into_owned()))
    };
    let links = || {
        let mut out = vec![];
        let mut todo = vec![(String::new(), new_tree.id)];
        while let Some((dir, id)) = todo.pop() {
            let tree = repo.find_tree(id).map_err(|e| format!("read {id}: {e}"))?;
            for e in tree.iter() {
                let e = e.map_err(|e| format!("read {id}: {e}"))?;
                let path = format!("{dir}{}", e.filename());
                if e.mode().is_tree() {
                    todo.push((format!("{path}/"), e.object_id()));
                } else if e.mode().is_link() {
                    let to = e.object().map_err(|e| format!("{path}: {e}"))?;
                    out.push((path, String::from_utf8_lossy(&to.data).into_owned()));
                }
            }
        }
        Ok(out)
    };
    let mut pair = |p: &str| Ok((read(&old_tree, p, "merge base")?, read(&new_tree, p, head)?));
    f(&mut pair, &links)
}

/// What the tree of a commit holds at a path.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    File,
    Program,
    Link,
    Submodule,
}

/// The files of HEAD, read from the object database alone: no program, filter
/// or setting of the repository takes part.
pub struct Head {
    repo: gix::Repository,
    pub files: Vec<(String, Kind, gix::ObjectId)>,
}

impl Head {
    pub fn data(&self, id: gix::ObjectId) -> Result<Vec<u8>, String> {
        let mut o = self
            .repo
            .find_object(id)
            .map_err(|e| format!("read {id}: {e}"))?;
        // git checks this too; a damaged object is not what HEAD names
        match gix::objs::compute_hash(id.kind(), o.kind, &o.data) {
            Ok(h) if h == id => Ok(std::mem::take(&mut o.data)),
            _ => Err(format!("read {id}: the object is damaged")),
        }
    }
}

/// HEAD of the repository whose top folder is `root`. An index that differs
/// from it (staged changes) is an error.
pub fn head(root: &Path) -> Result<Head, String> {
    at(root, "HEAD")
}

fn at(root: &Path, spec: &str) -> Result<Head, String> {
    // neither the environment nor the user's settings point elsewhere
    let repo = gix::open_opts(root, gix::open::Options::isolated())
        .map_err(|e| format!("open repository {}: {e}", root.display()))?;
    if repo.workdir().is_none() {
        return Err("a bare repository has no files to compare".into());
    }
    let tree = repo
        .rev_parse_single(spec)
        .map_err(|e| format!("{spec}: {e}"))?
        .object()
        .map_err(|e| format!("{spec}: {e}"))?
        .peel_to_commit()
        .map_err(|e| format!("{spec}: {e}"))?
        .tree_id()
        .map_err(|e| format!("{spec}: {e}"))?
        .detach();
    let mut files = vec![];
    let mut todo = vec![(String::new(), tree)];
    while let Some((dir, id)) = todo.pop() {
        let tree = repo.find_tree(id).map_err(|e| format!("read {id}: {e}"))?;
        for e in tree.iter() {
            let e = e.map_err(|e| format!("read {id}: {e}"))?;
            let name = std::str::from_utf8(e.filename())
                .map_err(|_| format!("{dir}: a name that is not UTF-8"))?;
            let bad = ["", ".", ".."].contains(&name)
                || name.contains(['/', '\\'])
                || name.eq_ignore_ascii_case(".git");
            if bad {
                return Err(format!("{dir}{name}: not a usable name"));
            }
            let (path, m) = (format!("{dir}{name}"), e.mode());
            let kind = if m.is_tree() {
                todo.push((format!("{path}/"), e.object_id()));
                continue;
            } else if m.is_link() {
                Kind::Link
            } else if m.is_commit() {
                Kind::Submodule
            } else if m.is_executable() {
                Kind::Program
            } else {
                Kind::File
            };
            files.push((path, kind, e.object_id()));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let index = repo.open_index().map_err(|e| format!("read index: {e}"))?;
    let mut staged: Vec<(String, gix::ObjectId)> = index
        .entries()
        .iter()
        .map(|e| (e.path(&index).to_string(), e.id))
        .collect();
    staged.sort();
    if !staged
        .iter()
        .map(|(p, i)| (p, i))
        .eq(files.iter().map(|(p, _, i)| (p, i)))
    {
        return Err(match spec {
            "HEAD" => "staged changes".into(),
            _ => format!("the index is not that of {spec}"),
        });
    }
    Ok(Head { repo, files })
}
