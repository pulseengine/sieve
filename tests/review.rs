//! `sieve review` (REQ-039): a planted change per owner-review class must give
//! owner-review, routine changes merge-on-green, and every failure fails
//! closed. Each case is a real two-commit repository.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_sieve");

fn git(d: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(d)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

fn write(d: &Path, files: &[(&str, &str)]) {
    for (p, t) in files {
        let f = d.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, t).unwrap();
    }
}

/// A repository whose first commit holds `before` and whose second applies
/// `after` (an empty text deletes the file). Returns (dir, base, head).
fn repo(name: &str, before: &[(&str, &str)], after: &[(&str, &str)]) -> (PathBuf, String, String) {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("review")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q"]);
    write(&d, &[("README.md", "# r\n")]);
    write(&d, before);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "base"]);
    let base = git(&d, &["rev-parse", "HEAD"]);
    for (p, t) in after {
        if t.is_empty() {
            fs::remove_file(d.join(p)).unwrap();
        } else {
            write(&d, &[(p, t)]);
        }
    }
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "change", "--allow-empty"]);
    let head = git(&d, &["rev-parse", "HEAD"]);
    (d, base, head)
}

fn review(d: &Path, base: &str, head: &str) -> (Option<i32>, serde_json::Value) {
    let o = Command::new(BIN)
        .args(["review", "--base", base, "--head", head, "--format", "json"])
        .current_dir(d)
        .output()
        .unwrap();
    (
        o.status.code(),
        serde_json::from_slice(&o.stdout).unwrap_or_default(),
    )
}

fn rules(v: &serde_json::Value) -> Vec<String> {
    let mut r: Vec<String> = v["matches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["rule"].as_str().map(str::to_string))
        .collect();
    r.sort();
    r.dedup();
    r
}

/// The change must be owner-review, matched by `rule`.
fn owner(name: &str, before: &[(&str, &str)], after: &[(&str, &str)], rule: &str) {
    let (d, b, h) = repo(name, before, after);
    let (code, v) = review(&d, &b, &h);
    assert_eq!(code, Some(0), "{name}: {v}");
    assert_eq!(v["schema"], "sieve.review.v1", "{name}: {v}");
    assert_eq!(v["verdict"], "owner-review", "{name}: {v}");
    assert!(
        rules(&v).iter().any(|r| r == rule),
        "{name}: expected {rule} in {v}"
    );
}

fn green(name: &str, before: &[(&str, &str)], after: &[(&str, &str)]) {
    let (d, b, h) = repo(name, before, after);
    let (code, v) = review(&d, &b, &h);
    assert_eq!(code, Some(0), "{name}: {v}");
    assert_eq!(v["verdict"], "merge-on-green", "{name}: {v}");
    assert!(v["matches"].as_array().unwrap().is_empty(), "{name}: {v}");
}

// rivet: verifies REQ-039
#[test]
fn routine_changes_merge_on_green() {
    green(
        "docs",
        &[],
        &[("docs/plan.md", "x\n"), ("README.md", "# r2\n")],
    );
    green(
        "code",
        &[("src/lib.rs", "fn a() {}\n")],
        &[("src/lib.rs", "fn b() {}\n"), ("Cargo.lock", "# l\n")],
    );
    // prose may mention an ignore without being one
    green(
        "prose",
        &[],
        &[("docs/audit.md", "we ignore RUSTSEC-2020-0071 here\n")],
    );
    // a plain script that neither signs nor releases
    green(
        "script",
        &[],
        &[("scripts/lint.sh", "#!/bin/sh\ncargo fmt\n")],
    );
    // a test fixture naming an ignore is not an ignore
    green(
        "test-fixture",
        &[],
        &[("tests/x.rs", "// cargo audit --ignore RUSTSEC-2020-0071\n")],
    );
}

// rivet: verifies REQ-039
#[test]
fn r0_the_gate_and_its_rules() {
    owner(
        "r0-gate",
        &[],
        &[(".github/workflows/review-gate.yml", "on: x\n")],
        "R0",
    );
    owner("r0-rules", &[], &[("src/review-rules.toml", "# x\n")], "R0");
    owner(
        "r0-repo-file",
        &[],
        &[(".github/sieve-review.toml", "owner_paths = [\"x/\"]\n")],
        "R0",
    );
}

// rivet: verifies REQ-039
#[test]
fn r1_signing_and_release() {
    owner("r1-release", &[], &[("release.yml", "x\n")], "R1");
    owner(
        "r1-script",
        &[],
        &[("scripts/release-check.sh", "x\n")],
        "R1",
    );
    // a script that signs, by content
    owner(
        "r1-cosign",
        &[],
        &[("scripts/sign.sh", "cosign sign-blob x\n")],
        "R1",
    );
    // removing the signing step is caught through the base version
    owner(
        "r1-removed",
        &[("scripts/publish.sh", "cosign sign-blob x\necho done\n")],
        &[("scripts/publish.sh", "echo done\n")],
        "R1",
    );
}

// rivet: verifies REQ-039
#[test]
fn r2_protection() {
    owner(
        "r2-contexts",
        &[],
        &[(".github/required-contexts.txt", "Test\n")],
        "R2",
    );
    owner(
        "r2-codeowners",
        &[],
        &[(".github/CODEOWNERS", "* @x\n")],
        "R2",
    );
    owner(
        "r2-ruleset",
        &[],
        &[(".github/rulesets/main.json", "{}\n")],
        "R2",
    );
    owner(
        "r2-sieve",
        &[],
        &[("sieve.toml", "[class.a]\nhand = [\"a/\"]\n")],
        "R2",
    );
    for f in ["sieve.yaml", "sieve.yml"] {
        owner(
            &format!("r2-{f}"),
            &[],
            &[(f, "class:\n  a:\n    hand: [\"a/\"]\n")],
            "R2",
        );
    }
}

// rivet: verifies REQ-039
#[test]
fn r3_layer_pins() {
    owner("r3-varve", &[], &[("varve.toml", "x\n")], "R3");
    owner("r3-realms", &[], &[("varve-realms.toml", "x\n")], "R3");
    owner("r3-toolchain", &[], &[("rust-toolchain.toml", "x\n")], "R3");
}

// rivet: verifies REQ-039
#[test]
fn r6_any_workflow_edit() {
    owner(
        "r6-ci",
        &[],
        &[(".github/workflows/ci.yml", "on: pull_request\n")],
        "R6",
    );
    // composite actions steer workflows too
    owner(
        "r6-action-dir",
        &[],
        &[(".github/actions/setup/action.yml", "runs: x\n")],
        "R6",
    );
    owner("r6-action-root", &[], &[("action.yaml", "runs: x\n")], "R6");
    // markers match case-insensitively
    owner(
        "r1-case",
        &[],
        &[("scripts/pub.sh", "COSIGN sign-blob x\n")],
        "R1",
    );
}

// rivet: verifies REQ-039
#[test]
fn r7_advisory_ignores() {
    owner("r7-deny", &[], &[("deny.toml", "x\n")], "R7");
    owner("r7-audit", &[], &[(".cargo/audit.toml", "x\n")], "R7");
    owner(
        "r7-line",
        &[("scripts/audit.sh", "cargo audit\n")],
        &[(
            "scripts/audit.sh",
            "cargo audit --ignore RUSTSEC-2020-0071\n",
        )],
        "R7",
    );
    // the id on a continuation line, without the word "ignore"
    owner(
        "r7-continued",
        &[("scripts/audit.sh", "cargo audit\n")],
        &[(
            "scripts/audit.sh",
            "cargo audit --ignore \\\n  rustsec-2020-0071\n",
        )],
        "R7",
    );
    // an identical line already in the file cannot hide an added copy
    owner(
        "r7-duplicate",
        &[("Makefile", "# was: --ignore RUSTSEC-2020-0071\naudit:\n\tcargo audit\n")],
        &[(
            "Makefile",
            "# was: --ignore RUSTSEC-2020-0071\naudit:\n\tcargo audit\n# was: --ignore RUSTSEC-2020-0071\n",
        )],
        "R7",
    );
}

// rivet: verifies REQ-039
#[test]
fn a_repository_can_add_rules_but_not_remove_them() {
    let all = &[(".github/sieve-review.toml", "all = true\n")];
    // R4/R5: a whole-repo owner-review repository
    owner("repo-all", all, &[("README.md", "# changed\n")], "repo:all");
    // dropping `all` in the same change is still owner-review: the base version applies
    owner(
        "repo-all-dropped",
        all,
        &[
            (".github/sieve-review.toml", "all = false\n"),
            ("README.md", "# c\n"),
        ],
        "repo:all",
    );
    owner(
        "repo-paths",
        &[(".github/sieve-review.toml", "owner_paths = [\"keys/\"]\n")],
        &[("keys/a.pub", "k\n")],
        "repo:owner_paths",
    );
    // read at merge-base, head and base tip, the rule is still reported once
    let (d, b, h) = repo(
        "repo-paths-once",
        &[(".github/sieve-review.toml", "owner_paths = [\"keys/\"]\n")],
        &[("keys/a.pub", "k\n")],
    );
    let (_, v) = review(&d, &b, &h);
    assert_eq!(v["matches"].as_array().unwrap().len(), 1, "{v}");
}

// rivet: verifies REQ-039
#[test]
fn a_rule_the_target_branch_gained_after_branching_applies() {
    // main: A, then C adds `all = true`; the pull request B branched at A
    // and only edits the README. Neither merge-base nor head has the rule.
    let (d, a, _) = repo("base-tip", &[], &[]);
    git(&d, &["checkout", "-qb", "pr", &a]);
    write(&d, &[("README.md", "# pr\n")]);
    git(&d, &["commit", "-qam", "pr"]);
    let b = git(&d, &["rev-parse", "HEAD"]);
    git(&d, &["checkout", "-q", "main"]);
    write(&d, &[(".github/sieve-review.toml", "all = true\n")]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "all"]);
    let c = git(&d, &["rev-parse", "HEAD"]);
    let (code, v) = review(&d, &c, &b);
    assert_eq!(code, Some(0));
    assert_eq!(v["verdict"], "owner-review", "{v}");
    assert_eq!(rules(&v), ["repo:all"], "{v}");
}

// rivet: verifies REQ-039
#[test]
fn every_failure_gives_owner_review() {
    // an unknown key in the repository file
    let (d, b, h) = repo(
        "bad-repo-file",
        &[(".github/sieve-review.toml", "remove = [\"R1\"]\n")],
        &[("README.md", "# c\n")],
    );
    let (code, v) = review(&d, &b, &h);
    assert_eq!(code, Some(0));
    assert_eq!(v["verdict"], "owner-review", "{v}");
    assert!(v["error"].as_str().unwrap().contains("unknown key"), "{v}");
    // an unresolvable base
    let (code, v) = review(&d, "0000000000000000000000000000000000000000", &h);
    assert_eq!(code, Some(0));
    assert_eq!(v["verdict"], "owner-review", "{v}");
    assert!(v["error"].is_string(), "{v}");
    // no git repository at all
    let e = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("review-no-git");
    let _ = fs::remove_dir_all(&e);
    fs::create_dir_all(&e).unwrap();
    let (code, v) = review(&e, "HEAD~1", "HEAD");
    assert_eq!(code, Some(0));
    assert_eq!(v["verdict"], "owner-review", "{v}");
}

// rivet: verifies REQ-039
#[test]
fn sieve_reviews_changes_to_its_own_classifier() {
    // sieve's committed .github/sieve-review.toml, applied to a fixture
    let own = include_str!("../.github/sieve-review.toml");
    for p in [
        "src/review.rs",
        "src/gitrepo.rs",
        "src/repo.rs",
        "src/main.rs",
    ] {
        let name = format!("own-{}", p.replace('/', "-"));
        owner(
            &name,
            &[(".github/sieve-review.toml", own), (p, "// a\n")],
            &[(p, "// b\n")],
            "repo:owner_paths",
        );
    }
}

// rivet: verifies REQ-039
#[test]
fn a_non_utf8_path_fails_closed() {
    use std::os::unix::ffi::OsStrExt;
    let (d, _, _) = repo("non-utf8", &[], &[]);
    let base = git(&d, &["rev-parse", "HEAD"]);
    // Through the index, since some file systems (APFS) refuse the name.
    fs::write(d.join("blob"), "cosign sign-blob x\n").unwrap();
    let blob = git(&d, &["hash-object", "-w", "blob"]);
    fs::remove_file(d.join("blob")).unwrap();
    let mut info = std::ffi::OsString::from(format!("100644,{blob},"));
    info.push(std::ffi::OsStr::from_bytes(b"scripts/sign-\xff.sh"));
    let o = Command::new("git")
        .arg("update-index")
        .arg("--add")
        .arg("--cacheinfo")
        .arg(&info)
        .current_dir(&d)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    git(&d, &["commit", "-qm", "non-utf8"]);
    let head = git(&d, &["rev-parse", "HEAD"]);
    let (code, v) = review(&d, &base, &head);
    assert_eq!(code, Some(0));
    assert_eq!(v["verdict"], "owner-review", "{v}");
    assert!(
        v["error"].as_str().unwrap_or("").contains("not UTF-8"),
        "{v}"
    );
}

// rivet: verifies REQ-039
#[test]
fn usage_and_print_rules() {
    let o = Command::new(BIN).args(["review"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    let o = Command::new(BIN)
        .args(["review", "--base", "x", "--format", "yaml"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let o = Command::new(BIN)
        .args(["review", "--print-rules", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["schema"], "sieve.review-rules.v1");
    assert_eq!(v["rules_digest"].as_str().unwrap().len(), 64);
    assert!(v["rules"].as_str().unwrap().contains("id = \"R7\""));
}

// rivet: verifies REQ-042
#[test]
fn a_path_cannot_put_a_command_marker_into_the_review_log() {
    let p = ".github/workflows/##[error]x.yml";
    let (d, base, head) = repo("marker", &[("a", "a\n")], &[(p, "on: push\n")]);
    for format in ["text", "json"] {
        let o = Command::new(BIN)
            .args(["review", "--base", &base, "--head", &head])
            .args(["--format", format])
            .current_dir(&d)
            .output()
            .unwrap();
        let stdout = String::from_utf8(o.stdout).unwrap();
        assert!(stdout.contains("[error]x.yml"), "{stdout}");
        assert!(!stdout.contains("##["), "{format}: {stdout}");
        if format == "json" {
            let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            assert_eq!(v["matches"][0]["path"], p);
        }
    }
}
