//! CLI contract tests beyond the corpus: the crash path, exit codes, --version.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_sieve");

fn tree(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("a/src")).unwrap();
    fs::write(
        d.join("a/Cargo.toml"),
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(d.join("a/src/lib.rs"), "pub fn a() {}\n").unwrap();
    fs::write(d.join("README.md"), "# r\n").unwrap();
    fs::write(
        d.join("sieve.toml"),
        "[class.a]\ncargo = [\"a/Cargo.toml\"]\nnot_read = [\"b/\", \"README.md\"]\n[class.b]\nhand = [\"b/\"]\nnot_read = [\"a/\", \"README.md\"]\n",
    )
    .unwrap();
    d
}

fn classify(
    dir: &PathBuf,
    paths: &[&str],
    env: &[(&str, &str)],
) -> (Option<i32>, serde_json::Value, String) {
    let mut c = Command::new(BIN);
    c.args(["classify", "--config", "sieve.toml", "--paths"])
        .args(paths)
        .current_dir(dir);
    c.env_remove("GATE_PROBE_FILES").env_remove("SIEVE_FAULT");
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().unwrap();
    let v = serde_json::from_slice(&o.stdout).unwrap_or(serde_json::Value::Null);
    (
        o.status.code(),
        v,
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

// rivet: verifies REQ-001
// rivet: verifies REQ-008
#[test]
fn a_classified_change_selects_only_its_class() {
    let d = tree("plain");
    let (code, v, _) = classify(&d, &["a/src/lib.rs"], &[]);
    assert_eq!(code, Some(0));
    assert_eq!(v["report"]["run_all"], false);
    assert_eq!(v["report"]["classes"]["a"], true);
    assert_eq!(v["report"]["classes"]["b"], false);
    assert!(v["inputs_hash"].as_str().is_some_and(|h| h.len() == 64));
}

// rivet: verifies REQ-051
#[test]
fn no_output_ever_says_skip() {
    let d = tree("no-skip");
    let (_, v, _) = classify(&d, &["a/src/lib.rs"], &[]);
    // the classifier itself would skip b, and only the report says so
    assert_eq!(v["report"]["classes"]["b"], false, "control: {v}");
    assert_eq!(v["run_all"], true, "{v}");
    assert_eq!(v["reason"], "this version of sieve skips nothing");
    assert_eq!(v["classes"], serde_json::json!({"a": true, "b": true}));
    let out = d.join("gh_out");
    let (code, err) = classify_gh(&d, &["a/src/lib.rs"], &["--explain"], &out);
    assert_eq!(code, Some(0), "{err}");
    let body = fs::read_to_string(&out).unwrap();
    assert_eq!(body, "run_all=true\ncompared=paths\na=true\nb=true\n");
}

// rivet: verifies REQ-003
#[test]
fn a_panic_selects_everything_with_an_internal_reason_and_a_warning() {
    let d = tree("panic");
    let (code, v, stderr) = classify(&d, &["a/src/lib.rs"], &[("SIEVE_FAULT", "panic")]);
    assert_eq!(code, Some(0));
    assert_eq!(v["report"]["run_all"], true);
    assert_eq!(v["report"]["classes"]["a"], true);
    assert_eq!(v["report"]["classes"]["b"], true);
    assert!(
        v["report"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("internal:"),
        "{}",
        v["report"]["reason"]
    );
    assert!(stderr.contains("::warning"), "{stderr}");
}

// rivet: verifies REQ-005
#[test]
fn a_github_path_is_a_path_reason_not_internal() {
    let d = tree("github");
    let (_, v, stderr) = classify(&d, &[".github/workflows/ci.yml"], &[]);
    assert_eq!(v["report"]["run_all"], true);
    let r = v["report"]["reason"].as_str().unwrap();
    assert!(
        r.starts_with("run-all path:") && !r.starts_with("internal:"),
        "{r}"
    );
    assert!(!stderr.contains("::warning"));
}

// rivet: verifies REQ-005
#[test]
fn the_config_file_itself_runs_everything() {
    let d = tree("selfconfig");
    let (_, v, _) = classify(&d, &["sieve.toml"], &[]);
    assert_eq!(v["report"]["run_all"], true);
}

// rivet: verifies REQ-005
#[test]
fn nested_cargo_dir_runs_everything() {
    let d = tree("dotcargo");
    let (_, v, _) = classify(&d, &["a/.cargo/config.toml"], &[]);
    assert_eq!(v["report"]["run_all"], true);
}

// rivet: verifies REQ-003
#[test]
fn an_invalid_config_exits_2() {
    let d = tree("badcfg");
    fs::write(d.join("sieve.toml"), "[class.a]\nsrcs = []\n").unwrap();
    let (code, v, _) = classify(&d, &["a/src/lib.rs"], &[]);
    assert_eq!(code, Some(2));
    assert!(v.is_null(), "no verdict may be printed on a usage error");
}

// rivet: verifies REQ-011
#[test]
fn version_names_the_schemas() {
    let o = Command::new(BIN).arg("--version").output().unwrap();
    let s = String::from_utf8_lossy(&o.stdout);
    for schema in [
        "sieve.classify.v1",
        "sieve.graph.v1",
        "sieve.check.v1",
        "sieve.config.v1",
    ] {
        assert!(s.contains(schema), "{s}");
    }
}

// rivet: verifies REQ-009
#[test]
fn graph_reports_sources() {
    let d = tree("graph");
    let o = Command::new(BIN)
        .args(["graph", "--config", "sieve.toml"])
        .current_dir(&d)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["schema"], "sieve.graph.v1");
    assert_eq!(v["classes"]["a"]["sources"]["a/"], "cargo");
    assert_eq!(v["classes"]["b"]["sources"]["b/"], "hand");
}

// rivet: verifies REQ-004
#[test]
fn a_path_with_a_control_character_runs_everything_and_cannot_forge_a_command() {
    let d = tree("ctrl");
    let p = "a/x\r::error::forged.rs";
    let (_, v, stderr) = classify(&d, &[p], &[]);
    assert_eq!(v["report"]["run_all"], true);
    assert!(!stderr.contains("\r"), "raw CR reached the log: {stderr:?}");
    assert!(
        !stderr.lines().any(|l| l.starts_with("::error")),
        "{stderr:?}"
    );
}

// rivet: verifies REQ-023
#[test]
fn toolchain_pins_dep_info_cannot_see_run_everything() {
    let d = tree("pins");
    // b/ is claimed by class b, so without the rule each pin would select b only.
    for p in [
        "b/flake.nix",
        "b/flake.lock",
        "b/lean-toolchain",
        "b/rust-toolchain.toml",
        "b/Cargo.lock",
    ] {
        let (_, v, _) = classify(&d, &[p], &[]);
        assert_eq!(v["report"]["run_all"], true, "{p} must select everything");
    }
}

// rivet: verifies FEAT-004
// rivet: verifies REQ-021
#[test]
fn an_unresolved_input_is_in_the_json_with_a_code() {
    let d = tree("unresolved-json");
    fs::write(
        d.join("a/src/lib.rs"),
        "include!(concat!(env!(\"SOMEWHERE\"), \"/x.rs\"));\n",
    )
    .unwrap();
    let (code, v, _) = classify(&d, &["README.md"], &[]);
    assert_eq!(code, Some(0));
    assert_eq!(
        v["report"]["classes"]["a"], true,
        "an unresolved class always runs"
    );
    let u = &v["unresolved"]["a"][0];
    assert_eq!(u["code"], "include-unresolved", "{v}");
    assert!(u["input"].as_str().unwrap().contains("a/src/lib.rs"), "{u}");
    assert!(v.get("explain").is_none(), "explain only with --explain");
}

// rivet: verifies REQ-020
#[test]
fn explain_names_the_path_the_claim_and_the_edge() {
    let d = tree("explain");
    let o = Command::new(BIN)
        .args([
            "classify",
            "--config",
            "sieve.toml",
            "--explain",
            "--paths",
            "a/src/lib.rs",
        ])
        .current_dir(&d)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("SIEVE_FAULT")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let e = &v["explain"]["a"][0];
    assert_eq!(e["path"], "a/src/lib.rs", "{v}");
    assert_eq!(e["claim"], "a/");
    assert_eq!(e["via"], "cargo");
    assert!(
        v["explain"].get("b").is_none(),
        "class b was not selected: {v}"
    );
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(
        stderr.contains("explain a: a/src/lib.rs via cargo (claim a/)"),
        "{stderr}"
    );
}

// rivet: verifies REQ-009
#[test]
fn an_unreadable_index_refuses_check_graph_instead_of_checking_nothing() {
    let d = tree("bad-index");
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&d)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "x"]);
    fs::write(d.join(".git/index"), "garbage").unwrap();
    let o = Command::new(BIN)
        .args([
            "check-graph",
            "--config",
            "sieve.toml",
            "--control",
            "graph-inputs",
            "--format",
            "json",
        ])
        .current_dir(&d)
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["refused"][0]["control"], "graph-inputs", "{v}");
}

// rivet: verifies REQ-010
// rivet: verifies REQ-018
#[test]
fn paths_mode_reads_the_index_when_there_is_one_and_walks_only_without_git() {
    let d = tree("index-first");
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&d)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "x"]);
    // Untracked residue that names the doc (an agent log, bytecode, ...).
    fs::write(d.join("untracked-notes.txt"), "see README.md").unwrap();
    let (_, v, _) = classify(&d, &["README.md"], &[]);
    assert_eq!(
        v["report"]["run_all"], false,
        "with a repository, untracked files are not read: {v}"
    );
    fs::remove_dir_all(d.join(".git")).unwrap();
    let (_, v, _) = classify(&d, &["README.md"], &[]);
    assert_eq!(
        v["report"]["run_all"], true,
        "without .git the walk reads it and the doc is not docs-only: {v}"
    );
}

fn classify_gh(
    dir: &PathBuf,
    paths: &[&str],
    extra: &[&str],
    out: &PathBuf,
) -> (Option<i32>, String) {
    let o = Command::new(BIN)
        .args([
            "classify",
            "--config",
            "sieve.toml",
            "--format",
            "github-output",
        ])
        .args(extra)
        .arg("--paths")
        .args(paths)
        .current_dir(dir)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("SIEVE_FAULT")
        .env("GITHUB_OUTPUT", out)
        .output()
        .unwrap();
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

// rivet: verifies REQ-033
#[test]
fn record_writes_the_json_verdict_in_the_same_call_as_the_outputs() {
    let d = tree("record");
    let out = d.join("gh_out");
    let rec = d.join("verdict.json");
    let (code, err) = classify_gh(&d, &["a/src/lib.rs"], &["--record", "verdict.json"], &out);
    assert_eq!(code, Some(0), "{err}");
    let body = fs::read_to_string(&out).unwrap();
    assert!(
        body == "run_all=true\ncompared=paths\na=true\nb=true\n",
        "{body}"
    );
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&rec).unwrap()).unwrap();
    assert_eq!(v["schema"], "sieve.classify.v1");
    assert_eq!(v["report"]["run_all"], false);
    assert_eq!(v["report"]["classes"]["a"], true);
    assert_eq!(v["report"]["classes"]["b"], false);
    assert!(v["explain"]["a"].is_array(), "{v}");
    assert!(v.get("unresolved").is_some(), "{v}");
}

// rivet: verifies REQ-033
#[test]
fn a_record_that_cannot_be_written_writes_no_output_and_exits_2() {
    let d = tree("record-fail");
    // into GITHUB_OUTPUT itself: refused before anything is written
    let out = d.join("gh_out");
    let (code, err) = classify_gh(&d, &["a/src/lib.rs"], &["--record", "gh_out"], &out);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("runner command file"), "{err}");
    assert!(!out.exists() || fs::read_to_string(&out).unwrap().is_empty());
    // into a directory that does not exist
    let (code, err) = classify_gh(
        &d,
        &["a/src/lib.rs"],
        &["--record", "no/such/dir/v.json"],
        &out,
    );
    assert_eq!(code, Some(2), "{err}");
    assert!(!out.exists() || fs::read_to_string(&out).unwrap().is_empty());
}

// rivet: verifies REQ-034
#[test]
fn check_graph_fails_a_hand_entry_that_matches_no_tracked_file() {
    let d = tree("dead-hand");
    // class b's hand = ["b/"] has no b/ in the tree; class c mixes a live and a dead entry
    fs::write(
        d.join("sieve.toml"),
        "[class.a]\ncargo = [\"a/Cargo.toml\"]\nnot_read = [\"b/\", \"README.md\"]\n[class.b]\nhand = [\"b/\"]\nnot_read = [\"a/\", \"README.md\"]\n[class.c]\nhand = [\"README.md\", \"gone/\"]\n",
    )
    .unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"][..],
        &["commit", "-q", "-m", "x"][..],
    ] {
        let o = Command::new("git")
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&d)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
    }
    let o = Command::new(BIN)
        .args([
            "check-graph",
            "--config",
            "sieve.toml",
            "--control",
            "graph-inputs",
            "--format",
            "json",
        ])
        .current_dir(&d)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(
        out.contains("b: hand entry `b/` matches no tracked file"),
        "{out}"
    );
    assert!(
        out.contains("c: hand entry `gone/` matches no tracked file"),
        "{out}"
    );
    assert!(!out.contains("`README.md` matches no"), "{out}");
}

fn git_in(d: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(d)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}");
}

// rivet: verifies REQ-037
#[test]
fn moving_a_claimed_directory_turns_the_scheduled_check_graph_red() {
    // the sieve#24 kill criterion: a directory moves, sieve.toml is not updated
    let check = |d: &Path| {
        let o = Command::new(BIN)
            .args([
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "graph-inputs",
                "--format",
                "json",
            ])
            .current_dir(d)
            .output()
            .unwrap();
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
        )
    };
    for (name, cfg, from, to, want) in [
        (
            "drift-hand",
            "[class.a]\ncargo = [\"a/Cargo.toml\"]\n[class.docs]\nhand = [\"docs/\"]\n",
            "docs",
            "handbook",
            "docs: hand entry `docs/` matches no tracked file",
        ),
        (
            "drift-crate",
            "[class.a]\ncargo = [\"a/Cargo.toml\"]\n[class.docs]\nhand = [\"docs/\"]\n",
            "a",
            "crates/a",
            "the build graph cannot be derived: a/Cargo.toml",
        ),
    ] {
        let d = tree(name);
        fs::create_dir_all(d.join("docs")).unwrap();
        fs::write(d.join("docs/guide.md"), "g\n").unwrap();
        fs::write(d.join("sieve.toml"), cfg).unwrap();
        git_in(&d, &["init", "-q"]);
        git_in(&d, &["add", "-A"]);
        git_in(&d, &["commit", "-q", "-m", "x"]);
        let (code, out) = check(&d);
        assert_eq!(code, Some(0), "{name} before the move: {out}");
        if let Some(parent) = Path::new(to).parent() {
            fs::create_dir_all(d.join(parent)).unwrap();
        }
        git_in(&d, &["mv", from, to]);
        git_in(&d, &["commit", "-q", "-m", "move"]);
        let (code, out) = check(&d);
        assert_eq!(code, Some(1), "{name} after the move: {out}");
        assert!(out.contains(want), "{name}: {out}");
    }
}

/// Run classify on one changed path and return (stdout, stderr).
fn classify_log(dir: &Path, path: &str, format: &str) -> (String, String) {
    let o = Command::new(BIN)
        .args(["classify", "--config", "sieve.toml", "--explain"])
        .args(["--format", format, "--paths", path])
        .current_dir(dir)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("SIEVE_FAULT")
        .env_remove("GITHUB_OUTPUT")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    (
        String::from_utf8(o.stdout).unwrap(),
        String::from_utf8(o.stderr).unwrap(),
    )
}

// rivet: verifies REQ-042
#[test]
fn a_path_cannot_put_a_command_marker_into_the_log() {
    let d = tree("marker");
    // Claimed by class a: the explain line. Claimed by nothing: the reason,
    // the note and the unknown-path line.
    for p in ["a/##[error]x.rs", "zz/##[error]x.rs"] {
        for format in ["json", "github-output"] {
            let (stdout, stderr) = classify_log(&d, p, format);
            assert!(stderr.contains("[error]x.rs"), "path not logged: {stderr}");
            assert!(!stderr.contains("##["), "{format}: {stderr}");
            assert!(!stdout.contains("##["), "{format}: {stdout}");
        }
    }
}

// rivet: verifies REQ-042
#[test]
fn the_json_verdict_still_carries_the_exact_path() {
    let d = tree("marker-json");
    let p = "a/##[error]100% é.rs";
    let (stdout, stderr) = classify_log(&d, p, "json");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["explain"]["a"][0]["path"], p);
    assert!(
        stderr.contains("explain a: a/??[error]100? ?.rs via"),
        "{stderr}"
    );
}

// sieve#87
// rivet: verifies REQ-052
#[test]
fn a_last_line_without_an_end_in_the_output_file_stays_its_own_line() {
    let d = tree("line-end");
    let out = d.join("gh_out");
    let outputs = "run_all=true\ncompared=paths\na=true\nb=true\n";
    for (before, want) in [
        ("version=1.2", format!("version=1.2\n{outputs}")),
        ("version=1.2\n", format!("version=1.2\n{outputs}")),
        ("version=1.2\r\n", format!("version=1.2\r\n{outputs}")),
        ("", outputs.to_string()),
    ] {
        fs::write(&out, before).unwrap();
        let (code, err) = classify_gh(&d, &["a/src/lib.rs"], &[], &out);
        assert_eq!(code, Some(0), "{before:?}: {err}");
        assert_eq!(fs::read_to_string(&out).unwrap(), want, "{before:?}");
    }
}

// sieve#87: the end of the file cannot be read, but the file can be written
// rivet: verifies REQ-052
#[cfg(unix)]
#[test]
fn an_output_file_that_can_only_be_written_still_gets_every_output() {
    use std::os::unix::fs::PermissionsExt;
    let d = tree("write-only");
    let out = d.join("gh_out");
    fs::write(&out, "version=1.2").unwrap();
    let mode = |m| fs::set_permissions(&out, fs::Permissions::from_mode(m)).unwrap();
    mode(0o200);
    let (code, err) = classify_gh(&d, &["a/src/lib.rs"], &[], &out);
    mode(0o600);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "version=1.2\nrun_all=true\ncompared=paths\na=true\nb=true\n"
    );
}

// sieve#88: a file system may refuse such a name (macOS does); then sieve must
// say so and fail, never print the outputs instead
// rivet: verifies REQ-052
#[cfg(unix)]
#[test]
fn an_output_path_that_is_not_utf8_is_written_or_an_error() {
    use std::os::unix::ffi::OsStrExt;
    let d = tree("not-utf8");
    let out = d.join(std::ffi::OsStr::from_bytes(b"out\xff"));
    let o = Command::new(BIN)
        .args(["classify", "--config", "sieve.toml"])
        .args(["--format", "github-output", "--paths", "a/src/lib.rs"])
        .current_dir(&d)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("SIEVE_FAULT")
        .env("GITHUB_OUTPUT", &out)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout);
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(!stdout.contains("run_all="), "outputs on stdout: {stdout}");
    // whether this file system takes the name, found out without sieve
    let probe = d.join(std::ffi::OsStr::from_bytes(b"probe\xff"));
    if fs::write(&probe, "").is_ok() {
        assert_eq!(o.status.code(), Some(0), "{stderr}");
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            "run_all=true\ncompared=paths\na=true\nb=true\n"
        );
    } else {
        assert_eq!(o.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains("cannot write GITHUB_OUTPUT"), "{stderr}");
    }
}
