//! In git mode a verdict rests on the two commits alone (REQ-050): whatever is
//! done to the working tree, the index, the settings or the environment, it
//! stays the same. The first seven cases are those of the eighth reader.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CFG: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\", \"docs/\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\", \"docs/\"]\n";
const PKG: &str = "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const READS: &str = "const X: &str = include_str!(\"../../docs/read.txt\");\n";
/// The same size, another file.
const OTHER: &str = "const X: &str = include_str!(\"../../docs/free.txt\");\n";

fn git(d: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "maintenance.auto=false"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(d)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

fn put(d: &Path, p: &str, text: &str) {
    fs::create_dir_all(d.join(p).parent().unwrap()).unwrap();
    fs::write(d.join(p), text).unwrap();
}

fn commit(d: &Path) {
    git(d, &["add", "-Af"]);
    git(d, &["commit", "-q", "--allow-empty", "-m", "x"]);
}

fn empty(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("commits")
        .join(name);
    if d.exists() {
        fs::remove_dir_all(&d).unwrap();
    }
    fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q", "-b", "main"]);
    d
}

/// Two commits; the second changes `docs/<changed>`. Class b reads docs/read.txt.
fn repo(name: &str, changed: &str) -> PathBuf {
    let d = empty(name);
    put(&d, "sieve.toml", CFG);
    put(&d, "a/x", "");
    put(&d, "b/Cargo.toml", PKG);
    put(&d, "b/src/lib.rs", READS);
    put(&d, "docs/read.txt", "1");
    put(&d, "docs/free.txt", "1");
    commit(&d);
    put(&d, &format!("docs/{changed}"), "2");
    commit(&d);
    d
}

fn run(d: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sieve"))
        .args(["classify", "--event", "pull_request"])
        .args(args)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("GITHUB_OUTPUT")
        .envs(env.iter().copied())
        .current_dir(d)
        .output()
        .unwrap()
}

const LAST: &[&str] = &["--config", "sieve.toml", "--base", "HEAD~1"];

fn verdict(o: &Output) -> serde_json::Value {
    assert!(o.status.success(), "{o:?}");
    serde_json::from_slice(&o.stdout).unwrap()
}

/// Whether b runs, and why everything does.
fn b(d: &Path, args: &[&str]) -> (bool, String) {
    let v = verdict(&run(d, args, &[]));
    (
        v["report"]["classes"]["b"] == true,
        v["report"]["reason"].to_string(),
    )
}

/// `spoil` changes nothing about the verdict, whether b runs or not.
fn same(name: &str, env: &[(&str, &str)], spoil: impl Fn(&Path)) {
    for (changed, on) in [("read.txt", true), ("free.txt", false)] {
        let d = repo(&format!("{name}-{on}"), changed);
        let clean = verdict(&run(&d, LAST, &[]));
        assert_eq!(
            clean["report"]["classes"]["b"], on,
            "{name}, control: {clean}"
        );
        assert_eq!(clean["compared"], "commits");
        spoil(&d);
        assert_eq!(verdict(&run(&d, LAST, env)), clean, "{name}");
    }
}

// rivet: verifies REQ-050
#[test]
fn the_working_folder_takes_no_part() {
    same("size-and-time", &[], |d| {
        let f = d.join("b/src/lib.rs");
        let time = fs::metadata(&f).unwrap().modified().unwrap();
        fs::write(&f, OTHER).unwrap();
        let f = fs::File::options().write(true).open(&f).unwrap();
        f.set_modified(time).unwrap();
    });
    same("line-ends", &[], |d| {
        git(d, &["config", "core.autocrlf", "true"]);
        put(d, ".git/info/attributes", "*.rs text eol=crlf\n");
        fs::remove_file(d.join("b/src/lib.rs")).unwrap();
        git(d, &["checkout", "b/src/lib.rs"]);
        assert!(fs::read_to_string(d.join("b/src/lib.rs"))
            .unwrap()
            .contains('\r'));
    });
    same("filter", &[], |d| {
        git(d, &["config", "filter.x.smudge", "sed s/read/free/"]);
        put(d, ".git/info/attributes", "*.rs filter=x\n");
        fs::remove_file(d.join("b/src/lib.rs")).unwrap();
        git(d, &["checkout", "b/src/lib.rs"]);
        assert_eq!(fs::read_to_string(d.join("b/src/lib.rs")).unwrap(), OTHER);
    });
    same("folder-name", &[], |d| {
        fs::rename(d.join("b"), d.join("b2")).unwrap();
        fs::rename(d.join("b2"), d.join("B")).unwrap();
    });
    same("untracked", &[], |d| {
        put(d, "Cargo.toml", "[workspace]\nmembers = []\n");
        put(d, "b/src/BUILD.bazel", "");
        put(d, "docs/BUILD.bazel", "");
        put(d, "b/.cargo/config.toml", "x = [");
    });
    same("index", &[], |d| {
        git(d, &["rm", "-qr", "--cached", "b", "docs"]);
    });
    same("nothing-left", &[], |d| {
        for f in ["a", "b", "docs"] {
            fs::remove_dir_all(d.join(f)).unwrap();
        }
    });
    same("other-config", &[], |d| {
        let all = CFG.replace("\"docs/\"]", "\"docs/\", \"sieve.toml\"]");
        put(
            d,
            "sieve.toml",
            &all.replace("cargo = [\"b/Cargo.toml\"]", "hand = [\"b/\"]"),
        );
    });
    same("other-config-yaml", &[], |d| {
        put(
            d,
            "sieve.yaml",
            "class:\n  b:\n    hand: [\"zz/\"]\n    not_read: [\"docs/\"]\n",
        );
    });
}

// rivet: verifies REQ-050
#[test]
fn settings_and_the_environment_take_no_part() {
    let other = repo("env-other", "free.txt");
    let git_dir = other.join(".git");
    let at = |p: &str| git_dir.join(p).to_str().unwrap().to_string();
    let (index, objects, top) = (at("index"), at("objects"), at(""));
    let tree = other.to_str().unwrap();
    for (i, env) in [
        &[("GIT_INDEX_FILE", index.as_str())][..],
        &[("GIT_DIR", &top)],
        &[("GIT_DIR", &top), ("GIT_WORK_TREE", tree)],
        &[("GIT_COMMON_DIR", &top)],
        &[("GIT_OBJECT_DIRECTORY", &objects)],
        &[("GIT_NAMESPACE", "x"), ("GIT_REPLACE_REF_BASE", "refs/x")],
        &[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "core.worktree"),
            ("GIT_CONFIG_VALUE_0", tree),
        ],
    ]
    .into_iter()
    .enumerate()
    {
        same(&format!("env-{i}"), env, |_| {});
    }
    // another object under the name of the source, the tree or the commit
    let blob = |d: &Path| {
        put(d, "../other.rs", OTHER);
        let new = git(d, &["hash-object", "-w", "../other.rs"]);
        git(d, &["replace", "HEAD:b/src/lib.rs", &new]);
    };
    same("replaced-file", &[], blob);
    same(
        "replaced-file-env",
        &[("GIT_NO_REPLACE_OBJECTS", "1")],
        blob,
    );
    for what in ["HEAD", "HEAD^{tree}"] {
        let name = format!("replaced-{}", what.len());
        same(&name, &[], |d| {
            let old = git(d, &["rev-parse", "HEAD"]);
            put(d, "b/src/lib.rs", OTHER);
            commit(d);
            let new = what.replace("HEAD", &git(d, &["rev-parse", "HEAD"]));
            let old_name = what.replace("HEAD", &old);
            git(d, &["reset", "-q", "--soft", &old]);
            let id = |n: &str| git(d, &["rev-parse", n]);
            git(d, &["replace", &id(&old_name), &id(&new)]);
        });
    }
    same("attributes", &[], |d| {
        put(
            d,
            ".git/info/attributes",
            "* export-ignore export-subst text eol=crlf working-tree-encoding=UTF-16\n",
        );
    });
}

// rivet: verifies REQ-050
#[test]
fn the_config_is_a_plain_file_of_the_head() {
    let d = repo("config", "free.txt");
    let base: &[&str] = &["--base", "HEAD~1", "--config"];
    let with = |c: &str| b(&d, &[base, &[c]].concat());
    assert!(!with("sieve.toml").0);
    assert!(!with("./sieve.toml").0);
    // the same file by a way that is not its path in the commit
    let full = d.join("sieve.toml");
    symlink(&d, d.join("../config-link")).unwrap_or(());
    for c in [
        full.to_str().unwrap(),
        "b/../sieve.toml",
        "../config/sieve.toml",
    ] {
        let o = run(&d, &[base, &[c]].concat(), &[]);
        // refused, or everything runs
        assert!(
            !o.status.success() || verdict(&o)["report"]["run_all"] == true,
            "{c}: {o:?}"
        );
    }
    // on disk alone
    put(&d, "mine.toml", CFG);
    let (on, why) = with("mine.toml");
    assert!(on && why.contains("mine.toml is not there"), "{why}");
    // a link in the commit
    fs::remove_file(d.join("mine.toml")).unwrap();
    symlink("sieve.toml", d.join("mine.toml")).unwrap();
    commit(&d);
    put(&d, "docs/free.txt", "3");
    commit(&d);
    fs::remove_file(d.join("mine.toml")).unwrap();
    put(&d, "mine.toml", CFG);
    let (on, why) = with("mine.toml");
    assert!(on && why.contains("not a plain file"), "{why}");
    // the classes are those of the commit, for every event and without a base
    let d = repo("config-classes", "free.txt");
    put(&d, "sieve.toml", "[class.a]\nhand = [\"a/\"]\n");
    for args in [
        &["--base", "HEAD~1"][..],
        &["--base", "HEAD"],
        &["--base", "0000000"],
        &[],
        &["--event", "push"],
    ] {
        let v = verdict(&run(&d, &[args, &["--config", "sieve.toml"]].concat(), &[]));
        assert!(v["report"]["classes"]["b"].is_boolean(), "{args:?}: {v}");
    }
}

// rivet: verifies REQ-050
#[test]
fn a_link_or_a_submodule_in_the_head_runs_every_class_with_a_graph() {
    // it need not be one that the graph names: a tool can look for it
    for (i, link) in ["other/l", ".cargo", "b/l"].iter().enumerate() {
        let d = repo(&format!("link-{i}"), "free.txt");
        fs::create_dir_all(d.join(link).parent().unwrap()).unwrap();
        symlink("docs", d.join(link)).unwrap();
        commit(&d);
        put(&d, "docs/free.txt", "3");
        commit(&d);
        assert!(b(&d, LAST).0, "{link}");
        // gone again: the next change can skip
        fs::remove_file(d.join(link)).unwrap();
        commit(&d);
        put(&d, "docs/free.txt", "4");
        commit(&d);
        assert!(!b(&d, LAST).0, "{link}, removed");
    }
    // a submodule in a submodule, not fetched, fetched, or not even listed
    let inner = empty("sub-inner");
    put(&inner, "gen.rs", READS);
    commit(&inner);
    let outer = empty("sub-outer");
    put(&outer, "src/lib.rs", "include!(\"../inner/gen.rs\");");
    git(&outer, &["submodule", "add", "-q", "../sub-inner", "inner"]);
    commit(&outer);
    let d = repo("sub", "free.txt");
    git(&d, &["submodule", "add", "-q", "../sub-outer", "vendor"]);
    commit(&d);
    put(&d, "docs/free.txt", "3");
    commit(&d);
    assert!(b(&d, LAST).0, "inner not fetched");
    git(&d, &["submodule", "update", "-q", "--init", "--recursive"]);
    assert!(b(&d, LAST).0, "fetched");
    // a class without a graph: when one of its entries touches the link
    let d = repo("link-hand", "free.txt");
    put(
        &d,
        "sieve.toml",
        &CFG.replace("cargo = [\"b/Cargo.toml\"]", "hand = [\"b/\"]"),
    );
    symlink("x", d.join("a/l")).unwrap();
    commit(&d);
    put(&d, "docs/free.txt", "3");
    commit(&d);
    let v = verdict(&run(&d, LAST, &[]));
    assert_eq!(
        (&v["report"]["classes"]["a"], &v["report"]["classes"]["b"]),
        (&true.into(), &false.into())
    );
}

// rivet: verifies REQ-050
#[test]
fn what_cannot_be_read_from_the_commits_runs_everything() {
    // names that one disk keeps apart and another does not
    for (i, name) in ["docs/FREE.txt", "DOCS/x"].iter().enumerate() {
        let d = repo(&format!("twins-{i}"), "free.txt");
        put(&d, "../twin", "");
        let id = git(&d, &["hash-object", "-w", "../twin"]);
        let entry = format!("100644,{id},{name}");
        git(&d, &["update-index", "--add", "--cacheinfo", &entry]);
        git(&d, &["commit", "-qm", "twin"]);
        let (on, why) = b(&d, LAST);
        assert!(on && why.contains("upper and lower case"), "{name}: {why}");
    }
    // an object that is not there: a file, a folder, the base
    for (i, what) in ["HEAD:docs/free.txt", "HEAD:a", "HEAD~1"]
        .iter()
        .enumerate()
    {
        let d = repo(&format!("missing-{i}"), "free.txt");
        let base = git(&d, &["rev-parse", "HEAD~1"]);
        let id = git(&d, &["rev-parse", what]);
        fs::remove_file(d.join(format!(".git/objects/{}/{}", &id[..2], &id[2..]))).unwrap();
        let (on, why) = b(&d, &["--config", "sieve.toml", "--base", &base]);
        assert!(on && why.contains("cannot "), "{what}: {why}");
    }
    // a shallow clone has both commits or runs everything
    let d = repo("shallow", "free.txt");
    let base = git(&d, &["rev-parse", "HEAD~1"]);
    let from = format!("file://{}", d.display());
    for (depth, on) in [("1", true), ("2", false)] {
        let c = d.with_file_name(format!("shallow-{depth}"));
        let _ = fs::remove_dir_all(&c);
        git(
            &d,
            &["clone", "-q", "--depth", depth, &from, c.to_str().unwrap()],
        );
        assert_eq!(b(&c, &["--config", "sieve.toml", "--base", &base]).0, on);
    }
    // the path list of the environment does not replace the commits
    let d = repo("probe", "read.txt");
    let list = d.with_file_name("probe-list");
    fs::write(&list, "docs/free.txt\n").unwrap();
    let o = run(&d, LAST, &[("GATE_PROBE_FILES", list.to_str().unwrap())]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
}

// rivet: verifies REQ-050
#[test]
fn another_head_than_the_one_on_disk_is_judged_by_its_own_files() {
    let d = repo("other-head", "free.txt");
    git(&d, &["checkout", "-qb", "pr"]);
    put(&d, "b/src/lib.rs", OTHER);
    commit(&d);
    put(&d, "docs/free.txt", "3");
    commit(&d);
    git(&d, &["checkout", "-q", "main"]);
    let of = |h: &str| {
        b(
            &d,
            &[LAST[0], LAST[1], "--base", &format!("{h}~1"), "--head", h],
        )
        .0
    };
    assert!(of("pr") && !of("main"));
    // what the base has and the head lacks is a difference too
    assert!(b(&d, &[LAST[0], LAST[1], "--base", "pr", "--head", "main"]).0);
    // the folder made for the head is gone afterwards
    let t = d.with_file_name("tmp");
    let _ = fs::remove_dir_all(&t);
    fs::create_dir_all(&t).unwrap();
    verdict(&run(&d, LAST, &[("TMPDIR", t.to_str().unwrap())]));
    assert_eq!(fs::read_dir(&t).unwrap().count(), 0);
    fs::remove_dir(&t).unwrap();
    let (on, why) = {
        let v = verdict(&run(&d, LAST, &[("TMPDIR", t.to_str().unwrap())]));
        (
            v["report"]["classes"]["b"] == true,
            v["report"]["reason"].to_string(),
        )
    };
    assert!(on, "no place for the files: {why}");
}

// rivet: verifies REQ-050
#[test]
fn a_file_that_runs_everything_does_so_in_any_spelling() {
    for f in [
        "docs/cargo.lock",
        "docs/.Cargo/config.toml",
        "docs/x.BZL",
        ".GitHub/x",
    ] {
        let d = repo("run-all-case", "free.txt");
        put(
            &d,
            "sieve.toml",
            &CFG.replace("\"docs/\"]", "\"docs/\", \".GitHub/\"]"),
        );
        put(&d, f, "");
        commit(&d);
        put(&d, f, "x");
        commit(&d);
        let (on, why) = b(&d, LAST);
        assert!(on && why.contains("run-all path"), "{f}: {why}");
    }
}

// rivet: verifies REQ-050
#[test]
fn what_the_commit_does_not_show_runs_the_class() {
    // Git LFS: the commit holds a pointer in place of the source
    let pointer = "version https://git-lfs.github.com/spec/v1\nsize 50\n";
    // an absolute path, and one that leaves the repository and comes back
    let away = "const X: &str = include_str!(\"../../../lfs-1/docs/free.txt\");\n";
    let full = "const X: &str = include_str!(\"/work/docs/free.txt\");\n";
    for (i, (attributes, lib, on)) in [
        ("*.rs filter=lfs diff=lfs -text\n", pointer, true),
        ("", away, true),
        ("", full, true),
        ("*.rs text eol=lf\n", READS, false),
    ]
    .into_iter()
    .enumerate()
    {
        let d = repo(&format!("lfs-{i}"), "free.txt");
        put(&d, "a/.gitattributes", attributes);
        put(&d, "b/src/lib.rs", lib);
        commit(&d);
        put(&d, "docs/free.txt", "3");
        commit(&d);
        assert_eq!(b(&d, LAST).0, on, "{lib}");
    }
}
