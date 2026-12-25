//! REQ-041 (sieve#75): a merge_group run is classified from its base like a
//! pull request only when the config opts in, and every fail-open path stays.
//! DD-010: sieve.yaml is read with the same schema as sieve.toml, and wins
//! when both exist.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_sieve");

const TOML_OFF: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\"]\n[class.b]\nhand = [\"b/\"]\nnot_read = [\"a/\"]\n";
const TOML_ON: &str =
    "[merge_group]\nclassify = true\n[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\"]\n[class.b]\nhand = [\"b/\"]\nnot_read = [\"a/\"]\n";
const YAML_ON: &str =
    "merge_group:\n  classify: true\nclass:\n  a:\n    hand: [\"a/\"]\n    not_read: [\"b/\"]\n  b:\n    hand: [\"b/\"]\n    not_read: [\"a/\"]\n";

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
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A repo with `files` committed as the base, then one commit editing `edit`.
fn repo(name: &str, files: &[(&str, &str)], edit: &str) -> (PathBuf, String) {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("merge_group")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    let write = |p: &str, t: &str| {
        let f = d.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, t).unwrap();
    };
    write("a/x", "1");
    write("b/y", "1");
    for (p, t) in files {
        write(p, t);
    }
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-q", "-m", "root"]);
    let base = git(&d, &["rev-parse", "HEAD"]);
    write(edit, "2");
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-q", "-m", "edit"]);
    (d, base)
}

fn run(d: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("SIEVE_FAULT")
        .current_dir(d)
        .output()
        .unwrap()
}

fn classify(d: &Path, cfg: &str, event: &str, base: Option<&str>) -> (serde_json::Value, String) {
    let mut a = vec![
        "classify", "--config", cfg, "--event", event, "--format", "json",
    ];
    if let Some(b) = base {
        a.extend(["--base", b]);
    }
    let o = run(d, &a);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    (
        serde_json::from_slice(&o.stdout).unwrap(),
        String::from_utf8_lossy(&o.stderr).to_string(),
    )
}

fn narrowed_to_a(v: &serde_json::Value) {
    assert_eq!(v["report"]["run_all"], false, "{v}");
    assert_eq!(v["report"]["classes"]["a"], true, "{v}");
    assert_eq!(v["report"]["classes"]["b"], false, "{v}");
}

fn everything(v: &serde_json::Value, why: &str) {
    assert_eq!(v["report"]["run_all"], true, "{v}");
    assert!(
        v["report"]["classes"]
            .as_object()
            .unwrap()
            .values()
            .all(|b| b == true),
        "{v}"
    );
    assert!(
        v["report"]["reason"].as_str().unwrap_or("").contains(why),
        "want `{why}` in {v}"
    );
}

// rivet: verifies REQ-041
#[test]
fn merge_group_selects_everything_without_the_opt_in() {
    let (d, base) = repo("off", &[("sieve.toml", TOML_OFF)], "a/x");
    everything(
        &classify(&d, "sieve.toml", "merge_group", Some(&base)).0,
        "merge_group.classify is off",
    );
    // the same diff as a pull request narrows, so the diff itself is narrowable
    narrowed_to_a(&classify(&d, "sieve.toml", "pull_request", Some(&base)).0);
}

// rivet: verifies REQ-041
#[test]
fn merge_group_with_the_opt_in_classifies_like_a_pull_request() {
    let (d, base) = repo("on", &[("sieve.toml", TOML_ON)], "a/x");
    narrowed_to_a(&classify(&d, "sieve.toml", "merge_group", Some(&base)).0);
}

// rivet: verifies REQ-041
#[test]
fn every_fail_open_path_holds_with_the_opt_in() {
    let (d, base) = repo("guards", &[("sieve.toml", TOML_ON)], "a/x");
    let zero = "0".repeat(40);
    everything(
        &classify(&d, "sieve.toml", "merge_group", None).0,
        "no base",
    );
    everything(
        &classify(&d, "sieve.toml", "merge_group", Some("HEAD")).0,
        "empty diff",
    );
    everything(
        &classify(&d, "sieve.toml", "merge_group", Some(&zero)).0,
        "cannot compare",
    );
    // push to the default branch keeps running everything
    everything(
        &classify(&d, "sieve.toml", "push", Some(&base)).0,
        "event push",
    );
}

// rivet: verifies REQ-041
#[test]
fn check_graph_fail_open_control_covers_merge_group() {
    // without the opt-in, the control adds a real-diff merge_group case
    let (d, _) = repo("ctl-off", &[("sieve.toml", TOML_OFF)], "a/x");
    let o = run(
        &d,
        &[
            "check-graph",
            "--config",
            "sieve.toml",
            "--control",
            "fail-open",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    // with it, the no-base, zero-base and empty-diff merge_group cases still hold
    let (d, _) = repo("ctl-on", &[("sieve.toml", TOML_ON)], "a/x");
    let o = run(
        &d,
        &[
            "check-graph",
            "--config",
            "sieve.toml",
            "--control",
            "fail-open",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

// rivet: verifies REQ-041
#[test]
fn sieve_yaml_reads_the_same_schema() {
    let (d, base) = repo("yaml", &[("sieve.yaml", YAML_ON)], "a/x");
    narrowed_to_a(&classify(&d, "sieve.yaml", "merge_group", Some(&base)).0);
    narrowed_to_a(&classify(&d, "sieve.yaml", "pull_request", Some(&base)).0);
}

// rivet: verifies REQ-041
#[test]
fn sieve_yaml_wins_over_sieve_toml_and_says_so() {
    // the TOML form has no opt-in; the YAML form has it and must be the one read
    let (d, base) = repo(
        "both",
        &[("sieve.toml", TOML_OFF), ("sieve.yaml", YAML_ON)],
        "a/x",
    );
    let (v, err) = classify(&d, "sieve.toml", "merge_group", Some(&base));
    narrowed_to_a(&v);
    assert!(
        err.contains("reading sieve.yaml; sieve.toml is ignored"),
        "{err}"
    );
}

// rivet: verifies REQ-041
#[test]
fn a_change_to_either_config_format_selects_everything() {
    // sieve.yaml is read; an edit to the ignored sieve.toml still runs all
    let (d, base) = repo("cfg-edit-yaml", &[("sieve.yaml", YAML_ON)], "sieve.toml");
    let (v, _) = classify(&d, "sieve.yaml", "pull_request", Some(&base));
    everything(
        &v,
        "sieve.toml is CI, toolchain, build-system or sieve config",
    );
    // both exist, sieve.toml is named and loses; editing it still runs all
    let (d, base) = repo(
        "cfg-edit-both",
        &[("sieve.toml", TOML_ON), ("sieve.yaml", YAML_ON)],
        "sieve.toml",
    );
    let (v, _) = classify(&d, "sieve.toml", "pull_request", Some(&base));
    everything(
        &v,
        "sieve.toml is CI, toolchain, build-system or sieve config",
    );
    // a new sieve.yaml that does not parse wins and is a usage error (exit 2):
    // the classifier job goes red, and a red classifier runs everything
    let (d, base) = repo("cfg-new-yaml", &[("sieve.toml", TOML_ON)], "sieve.yaml");
    let o = run(
        &d,
        &[
            "classify",
            "--config",
            "sieve.toml",
            "--base",
            &base,
            "--event",
            "pull_request",
            "--format",
            "json",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

// rivet: verifies REQ-041
#[test]
fn sieve_yaml_is_strict() {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("merge_group")
        .join("strict");
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    for (name, text) in [
        (
            "unknown-key",
            "merge_group:\n  classify: true\n  narrow: true\nclass:\n  a:\n    hand: [\"a/\"]\n",
        ),
        (
            "duplicate-key",
            "class:\n  a:\n    hand: [\"a/\"]\n  a:\n    hand: [\"b/\"]\n",
        ),
        (
            "not-a-bool",
            "merge_group:\n  classify: \"yes\"\nclass:\n  a:\n    hand: [\"a/\"]\n",
        ),
        (
            "yaml-1.1-bool",
            "merge_group:\n  classify: yes\nclass:\n  a:\n    hand: [\"a/\"]\n",
        ),
    ] {
        fs::write(d.join("sieve.yaml"), text).unwrap();
        let o = run(
            &d,
            &[
                "classify",
                "--config",
                "sieve.yaml",
                "--paths",
                "a/x",
                "--format",
                "json",
            ],
        );
        assert_eq!(
            o.status.code(),
            Some(2),
            "{name}: {}",
            String::from_utf8_lossy(&o.stdout)
        );
    }
}
