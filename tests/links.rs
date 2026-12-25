//! REQ-044: sieve does not follow a link out of the repository, and does not
//! follow one at all where the link itself would decide the verdict: the
//! config, the required-contexts file, a workflow file.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_sieve");
const CFG: &str = "[class.a]\nhand = [\"a/\"]\n[class.proofs]\nhand = [\"proofs/\"]\n";
/// Keeps the class names and claims nothing that changed.
const EVIL: &str = "[class.a]\nhand = [\"no/\"]\n[class.proofs]\nhand = [\"no/\"]\n\
                    [inert]\nfiles = [\"sieve.toml\", 'z\\s.toml']\nprefixes = [\"a/\", \"proofs/\", \"notes/\"]\n";
const SECRET: &str = "PATH=/bin API_TOKEN=s3cret-value HOME=/root\n";

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("links")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn put(d: &Path, p: &str, text: &str) {
    let f = d.join(p);
    fs::create_dir_all(f.parent().unwrap()).unwrap();
    fs::write(f, text).unwrap();
}

fn git(d: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(d)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn sieve(d: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("GITHUB_OUTPUT")
        .current_dir(d)
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// A repository on `CFG`; `change` makes the pull request's commit.
fn pull_request(name: &str, change: impl Fn(&Path)) -> Output {
    let d = dir(name);
    put(&d, "sieve.toml", CFG);
    put(&d, "a/x", "1");
    put(&d, "proofs/p.v", "1");
    put(&d, "notes/old.toml", EVIL);
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "base"]);
    let base = git(&d, &["rev-parse", "HEAD"]);
    put(&d, "a/x", "2");
    put(&d, "proofs/p.v", "2");
    change(&d);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "change"]);
    sieve(
        &d,
        &[
            "classify",
            "--config",
            "sieve.toml",
            "--event",
            "pull_request",
            "--base",
            &base,
            "--format",
            "json",
        ],
    )
}

/// The verdict must select everything, or there must be none and a non-zero
/// exit: both make every gated job run.
fn runs_everything(what: &str, o: &Output) {
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    if o.status.success() {
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let mut on = v["report"]["classes"].as_object().unwrap().values();
        assert!(on.all(|c| c == true), "{what}: {}", text(o));
        assert_eq!(v["report"]["run_all"], true, "{what}: {}", text(o));
    } else {
        assert_eq!(o.status.code(), Some(2), "{what}: {}", text(o));
        assert!(out.is_empty(), "{what}: {out}");
    }
}

// rivet: verifies REQ-044
#[test]
fn a_config_replaced_by_a_link_never_skips_a_job() {
    let relink = |d: &Path, to: &str| {
        fs::remove_file(d.join("sieve.toml")).unwrap();
        symlink(to, d.join("sieve.toml")).unwrap();
    };
    let o = pull_request("backslash", |d| {
        put(d, r"z\s.toml", EVIL);
        relink(d, r"z\s.toml");
    });
    runs_everything("a new file with a backslash", &o);
    let o = pull_request("on-main", |d| relink(d, "notes/old.toml"));
    runs_everything("a file already on main", &o);
    let o = pull_request("yaml", |d| {
        put(
            d,
            "notes/n.yaml",
            "class: {a: {hand: [no/]}, proofs: {hand: [no/]}}\ninert: {files: [sieve.yaml], prefixes: [a/, proofs/, notes/]}\n",
        );
        symlink("notes/n.yaml", d.join("sieve.yaml")).unwrap();
    });
    runs_everything("sieve.yaml beside the named file", &o);
}

// rivet: verifies REQ-044
#[test]
fn a_config_in_a_linked_directory_is_refused() {
    let d = dir("linked-dir");
    put(&d, "real/sieve.toml", CFG);
    put(&d, "a/x", "1");
    symlink("real", d.join("ci")).unwrap();
    let args = |c: &'static str| ["classify", "--config", c, "--paths", "a/x"];
    let o = sieve(&d, &args("ci/sieve.toml"));
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    // the same file under its own name is read
    let o = sieve(&d, &args("real/sieve.toml"));
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
}

// rivet: verifies REQ-044
#[test]
fn a_link_out_of_the_repository_prints_nothing_of_its_target() {
    let outside = dir("outside");
    put(&outside, "env", SECRET);
    let env = outside.join("env");
    let ci = "on: pull_request\njobs:\n  a:\n    runs-on: x\n    steps:\n      - run: echo\n";

    let check = |what: &str, o: &Output| {
        let t = text(o);
        assert!(!t.contains("s3cret"), "{what} printed the file: {t}");
        assert!(!o.status.success(), "{what} passed: {t}");
    };
    let d = dir("cfg-out");
    symlink(&env, d.join("sieve.toml")).unwrap();
    check(
        "config",
        &sieve(&d, &["classify", "--config", "sieve.toml", "--paths", "a"]),
    );

    for (name, link) in [
        ("required", ".github/required-contexts.txt"),
        ("workflow", ".github/workflows/w.yml"),
    ] {
        let d = dir(name);
        put(&d, "sieve.toml", CFG);
        put(&d, "a/x", "1");
        put(&d, ".github/required-contexts.txt", "a\n");
        put(&d, ".github/workflows/ci.yml", ci);
        let _ = fs::remove_file(d.join(link));
        symlink(&env, d.join(link)).unwrap();
        check(
            name,
            &sieve(&d, &["check-workflows", "--config", "sieve.toml"]),
        );
    }

    // .git holds the checkout's credentials: inside the root, not in the repository
    let d = dir("dot-git");
    put(&d, "sieve.toml", CFG);
    put(&d, "a/x", "1");
    put(&d, ".github/workflows/ci.yml", ci);
    git(&d, &["init", "-q"]);
    put(
        &d,
        ".git/config",
        "[core]\nbare = false\nextraheader = s3cret\n",
    );
    symlink("../.git/config", d.join(".github/required-contexts.txt")).unwrap();
    check(
        "git config",
        &sieve(&d, &["check-workflows", "--config", "sieve.toml"]),
    );
}

// rivet: verifies REQ-044
#[test]
fn a_manifest_or_source_linked_outside_makes_its_class_run() {
    let outside = dir("outside-src");
    put(&outside, "Cargo.toml", SECRET);
    put(&outside, "lib.rs", "pub fn x() {}\n");
    let d = dir("manifest");
    put(
        &d,
        "sieve.toml",
        "[class.a]\ncargo = [\"a/Cargo.toml\"]\n[class.b]\nhand = [\"b/\"]\n",
    );
    put(&d, "a/src/lib.rs", "");
    put(&d, "b/x", "1");
    symlink(outside.join("Cargo.toml"), d.join("a/Cargo.toml")).unwrap();
    let o = sieve(
        &d,
        &["classify", "--config", "sieve.toml", "--paths", "b/x"],
    );
    assert!(!text(&o).contains("s3cret"), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["classes"]["a"], true, "{v}");
}

// rivet: verifies REQ-044
#[test]
fn a_link_to_a_pipe_does_not_hang_the_docs_rule() {
    // a pipe nobody writes to: reading it never returns
    let outside = dir("outside-pipe");
    let pipe = outside.join("p");
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    let d = dir("pipe");
    put(&d, "sieve.toml", CFG);
    put(&d, "NOTES.md", "x");
    symlink(&pipe, d.join("endless")).unwrap();
    let mut child = Command::new(BIN)
        .args(["classify", "--config", "sieve.toml", "--paths", "NOTES.md"])
        .env_remove("GATE_PROBE_FILES")
        .current_dir(&d)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..1500 {
        if child.try_wait().unwrap().is_some() {
            let o = child.wait_with_output().unwrap();
            let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
            assert_eq!(v["report"]["run_all"], true, "{v}");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    panic!("sieve waits for a pipe outside the repository");
}

// rivet: verifies REQ-044
#[test]
fn the_config_name_counts_in_any_case() {
    let d = dir("case");
    put(
        &d,
        "sieve.toml",
        "[class.a]\nhand = [\"a/\"]\n[inert]\nfiles = [\"Sieve.yaml\"]\n",
    );
    put(&d, "a/x", "1");
    let o = sieve(
        &d,
        &[
            "classify",
            "--config",
            "sieve.toml",
            "--paths",
            "Sieve.yaml",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["run_all"], true, "{v}");
}

// rivet: verifies REQ-044
#[test]
fn the_config_cannot_point_check_workflows_into_dot_git() {
    let d = dir("dot-git-named");
    put(
        &d,
        "sieve.toml",
        "[class.a]\nhand = [\"a/\"]\n[workflows]\nrequired_contexts = \".git/config\"\n",
    );
    put(&d, ".github/workflows/ci.yml", "on: push\njobs: {}\n");
    git(&d, &["init", "-q"]);
    put(&d, ".git/config", "extraheader = s3cret\n");
    let o = sieve(&d, &["check-workflows", "--config", "sieve.toml"]);
    assert!(!text(&o).contains("s3cret"), "{}", text(&o));
    assert_eq!(o.status.code(), Some(3), "{}", text(&o));
}

// rivet: verifies REQ-044
#[test]
fn a_source_sieve_refuses_to_read_makes_its_class_run() {
    // an absolute link back into the repository: the compiler follows it
    let d = dir("absolute-inside");
    put(
        &d,
        "sieve.toml",
        "[class.a]\ncargo = [\"a/Cargo.toml\"]\n[class.b]\nhand = [\"b/\"]\n",
    );
    put(
        &d,
        "a/Cargo.toml",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
    );
    put(&d, "b/real.rs", "include!(\"../../b/x\");\n");
    put(&d, "b/x", "1");
    fs::create_dir_all(d.join("a/src")).unwrap();
    symlink(d.join("b/real.rs"), d.join("a/src/lib.rs")).unwrap();
    let o = sieve(
        &d,
        &["classify", "--config", "sieve.toml", "--paths", "b/x"],
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["classes"]["a"], true, "{v}");
}

// rivet: verifies REQ-044
#[test]
fn a_config_found_only_under_another_spelling_is_refused() {
    let d = dir("spelling");
    put(&d, "Sieve.toml", CFG);
    if fs::symlink_metadata(d.join("sieve.toml")).is_err() {
        return; // this file system tells the names apart: nothing to refuse
    }
    let o = sieve(
        &d,
        &["classify", "--config", "sieve.toml", "--paths", "a/x"],
    );
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
}

// rivet: verifies REQ-044
#[test]
fn a_path_keeps_its_blanks() {
    let d = dir("blanks");
    put(
        &d,
        "sieve.toml",
        "[class.a]\nhand = [\" docs/\"]\n[inert]\nprefixes = [\"docs/\"]\n",
    );
    put(&d, " docs/gen.rs", "1");
    let o = sieve(
        &d,
        &[
            "classify",
            "--config",
            "sieve.toml",
            "--paths",
            " docs/gen.rs",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["classes"]["a"], true, "{v}");
}
