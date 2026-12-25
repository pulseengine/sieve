//! Checks that passed when they should have refused, found by an independent
//! reader before v0.6.0. Each table row changes one thing in a setup that
//! passes; the row must not.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_sieve");

fn dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("false-passes")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    for (p, text) in files {
        let f = d.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, text).unwrap();
    }
    fs::create_dir_all(&d).unwrap();
    d
}

fn git(d: &Path, args: &[&str]) {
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

const WF: &str = r#"on:
  pull_request:
  merge_group:
jobs:
  classify:
    runs-on: u
    outputs:
      a: ${{ steps.s.outputs.a }}
    steps:
      - run: echo ready
      - id: s
        run: sieve classify --config sieve.toml --base "$BASE_SHA" --event "$EVENT_NAME" --format github-output
        env:
          EVENT_NAME: ${{ github.event_name }}
          BASE_SHA: ${{ github.event.pull_request.base.sha }}
  build:
    name: Build
    needs: classify
    if: ${{ !cancelled() && (needs.classify.result != 'success' || needs.classify.outputs.a != 'false') }}
    runs-on: u
    strategy:
      matrix:
        o: [linux]
    steps:
      - if: env.MODE == 'fast'
        env:
          MODE: fast
        run: cargo test -p a
  guard:
    runs-on: u
    steps:
      - run: make guard
"#;

fn check(name: &str, wf: &str, contexts: &str) -> Output {
    let d = dir(
        name,
        &[
            (
                "sieve.toml",
                "[class.a]\nnot_read = [\"b/\"]\ncargo = [\"a/Cargo.toml\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\n\
                 [workflows]\nnever_skip_jobs = [\"guard\"]\n[workflows.job_outputs]\nBuild = [\"a\"]\n",
            ),
            ("a/Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\n"),
            ("a/src/lib.rs", ""),
            ("b/Cargo.toml", "[package]\nname = \"b\"\nversion = \"0.1.0\"\n"),
            ("b/src/lib.rs", ""),
            (".github/required-contexts.txt", contexts),
            (".github/workflows/ci.yml", wf),
        ],
    );
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "x"]);
    sieve(&d, &["check-workflows", "--config", "sieve.toml"])
}

// rivet: verifies REQ-014
// rivet: verifies REQ-046
// rivet: verifies REQ-026
// rivet: verifies REQ-046
// rivet: verifies REQ-028
// rivet: verifies REQ-046
#[test]
fn check_workflows_refuses_what_it_used_to_pass() {
    let o = check("control", WF, "Build (linux)\n");
    assert_eq!(o.status.code(), Some(0), "control: {}", text(&o));

    let test_a = "cargo test -p a";
    // (name, replace, with, what the report must say)
    let rows: &[(&str, &str, &str, &str)] = &[
        // (d) a job that builds b, gated on a's class
        ("d-plain", test_a, "cargo test -p b", "cross-class-build"),
        (
            "d-flag-first",
            test_a,
            "cargo --locked test -p b",
            "cross-class-build",
        ),
        ("d-short", test_a, "cargo t -p b", "cross-class-build"),
        ("d-joined", test_a, "cargo test -pb", "cross-class-build"),
        (
            "d-toolchain",
            test_a,
            "cargo +nightly test -p b",
            "cross-class-build",
        ),
        ("d-cd", test_a, "cd b && cargo test", "cross-class-build"),
        (
            "d-subshell",
            test_a,
            "(cd a; ls); cd b; cargo test",
            "cross-class-build",
        ),
        (
            "d-cd-src",
            test_a,
            "cd $GITHUB_WORKSPACE/b/src && cargo test",
            "cross-class-build",
        ),
        (
            "d-cd-quote",
            test_a,
            "cd \"b\"/src && cargo test",
            "cross-class-build",
        ),
        (
            "d-cd-half",
            test_a,
            "cd ./\"b\" && cargo test",
            "cross-class-build",
        ),
        (
            "d-cd-dashes",
            test_a,
            "cd -- b && cargo test",
            "cross-class-build",
        ),
        (
            "d-cd-option",
            test_a,
            "cd -P b && cargo test",
            "cross-class-build",
        ),
        (
            "d-pushd",
            test_a,
            "pushd b && cargo test",
            "cross-class-build",
        ),
        ("d-popd", "run: cargo test -p a", "working-directory: b\n        run: pushd ../a && true && popd && cargo test", "cross-class-build"),
        ("d-popd-lines", "run: cargo test -p a", "working-directory: b\n        run: |\n          pushd ../a\n          popd\n          cargo test", "cross-class-build"),
        (
            "d-cd-absolute",
            test_a,
            "cd /work/b && cargo test",
            "cross-class-not-literal",
        ),
        (
            "d-cd-outside",
            test_a,
            "cd ../../b && cargo test",
            "cross-class-not-literal",
        ),
        (
            "d-cd-missing",
            test_a,
            "cd nowhere && cargo test",
            "cross-class-not-literal",
        ),
        (
            "d-wd-absolute",
            "run: cargo test -p a",
            "working-directory: /work/b\n        run: cargo test",
            "cross-class-not-literal",
        ),
        (
            "d-cd-var",
            test_a,
            "cd $DIR && cargo test",
            "cross-class-not-literal",
        ),
        (
            "d-wd",
            "run: cargo test -p a",
            "working-directory: b\n        run: cargo test",
            "cross-class-build",
        ),
        (
            "d-continued",
            "run: cargo test -p a",
            "run: |\n          cargo test --locked \\\n            -p b",
            "cross-class-build",
        ),
        // (b) skipped by something other than the classifier
        (
            "b-env",
            "MODE: fast",
            "MODE: ${{ needs.classify.outputs.a }}",
            "step-if-output",
        ),
        ("b-env-unset", "MODE: fast", "OTHER: fast", "step-if-output"),
        (
            "b-env-all",
            "if: env.MODE == 'fast'",
            "if: contains(env.*, 'fast')",
            "step-if-output",
        ),
        (
            "b-env-json",
            "if: env.MODE == 'fast'",
            "if: contains(toJSON(env), 'fast')",
            "step-if-output",
        ),
        // an earlier step can replace a job's value through $GITHUB_ENV
        (
            "b-env-job",
            "        env:\n          MODE: fast\n        run: cargo",
            "        run: cargo",
            "step-if-output",
        ),
        (
            "b-env-index",
            "if: env.MODE ==",
            "if: env['GONE'] ==",
            "step-if-output",
        ),
        (
            "b-shell",
            "- id: s\n",
            "- id: s\n        shell: bash -c true {0}\n",
            "classifier-wiring",
        ),
        (
            "b-cwd",
            "- id: s\n",
            "- id: s\n        working-directory: a\n",
            "classifier-wiring",
        ),
        (
            "b-defaults",
            "  classify:\n    runs-on: u\n",
            "  classify:\n    runs-on: u\n    defaults: {run: {working-directory: a}}\n",
            "classifier-wiring",
        ),
        (
            "b-probe",
            "- run: echo ready",
            "- run: echo GATE_PROBE_FILES=e >> $GITHUB_ENV",
            "classifier-wiring",
        ),
        // (a) and guard jobs
        (
            "a-not-main",
            "pull_request:\n",
            "pull_request: {branches: [main, '!main']}\n",
            "branch-mismatch",
        ),
        (
            "a-not-glob",
            "pull_request:\n",
            "pull_request: {branches: [main, '!m*']}\n",
            "branch-mismatch",
        ),
        (
            "guard-step",
            "- run: make guard",
            "- run: make guard\n        continue-on-error: true",
            "never-skip-continue-on-error",
        ),
    ];
    let mut bad = vec![];
    for (name, from, to, want) in rows {
        let wf = WF.replacen(from, to, 1);
        // a missing `replace` target would test nothing
        assert!(wf != WF || *name == "d-plain", "{name}: no change");
        let wf = if *name == "d-plain" {
            WF.replace(from, to)
        } else {
            wf
        };
        let o = check(name, &wf, "Build (linux)\n");
        if o.status.code() != Some(1) || !text(&o).contains(want) {
            bad.push(format!("{name}: {:?}", o.status.code()));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");

    // a context no matrix row produces
    let o = check("no-row", WF, "Build (windows)\n");
    assert_eq!(o.status.code(), Some(1), "no-row: {}", text(&o));
    let one = WF.replace("    strategy:\n      matrix:\n        o: [linux]\n", "");
    let o = check("no-matrix", &one, "Build (windows)\n");
    assert_eq!(o.status.code(), Some(1), "no-matrix: {}", text(&o));
    // an exclusion before `main` does not remove it
    let ok = WF.replacen(
        "pull_request:\n",
        "pull_request: {branches: ['!x', main]}\n",
        1,
    );
    let o = check("not-then-main", &ok, "Build (linux)\n");
    assert_eq!(o.status.code(), Some(0), "not-then-main: {}", text(&o));
    for (name, run) in [
        ("cd-own", "cd a && cargo test"),
        ("cd-back", "(cd b && ls) && cargo test"),
        ("popd-back", "pushd b && ls && popd && cargo test"),
        ("cd-other-tool", "cd b && cargo fmt --check"),
    ] {
        let o = check(name, &WF.replace(test_a, run), "Build (linux)\n");
        assert_eq!(o.status.code(), Some(0), "{name}: {}", text(&o));
    }
    // the matrix row in the job's own name
    let named = WF
        .replace("name: Build", "name: Build (${{ matrix.o }})")
        .replace(test_a, "cargo test -p b");
    let o = check("d-matrix-name", &named, "Build (linux)\n");
    assert_eq!(o.status.code(), Some(1), "d-matrix-name: {}", text(&o));
}

// rivet: verifies REQ-014
// rivet: verifies REQ-046
#[test]
fn a_matrix_larger_than_github_allows_does_not_fill_the_memory() {
    let axes: String = (0..12)
        .map(|i| format!("        k{i}: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]\n"))
        .collect();
    let wf = format!(
        "on:\n  pull_request:\n  merge_group:\njobs:\n  x:\n    name: X ${{{{ matrix.k0 }}}}\n    runs-on: u\n    strategy:\n      matrix:\n{axes}    steps:\n      - run: echo\n  guard:\n    runs-on: u\n    steps:\n      - run: make guard\n"
    );
    let o = check("matrix-big", &wf, "X 1\n");
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
}

// rivet: verifies REQ-013
// rivet: verifies REQ-046
#[cfg(unix)]
#[test]
fn equivalence_reads_the_old_detectors_value_or_fails_the_commit() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir(
        "equivalence",
        &[
            (
                "sieve.toml",
                "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\"]\n[class.b]\nhand = [\"b/\"]\n",
            ),
            ("b/x", "1"),
        ],
    );
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "base"]);
    fs::write(d.join("b/x"), "2").unwrap();
    git(&d, &["commit", "-qam", "b"]);
    for (value, code) in [
        ("b=true\\na=true", 1),
        ("b=true\\na=True", 1),
        ("b=true\\na='true'", 1),
        ("b=true\\na=\\\"true\\\"", 1),
        ("b=true\\na<<E\\ntrue\\nE", 1),
        ("b=true\\na=yes", 3),
        ("b=true\\na=", 3),
        ("b=true\\na=false", 0),
        ("b=true\\na=False", 0),
        ("b=true\\nnote=yes\\na=false", 0),
    ] {
        let old = d.join("old.sh");
        fs::write(
            &old,
            format!("#!/bin/sh\nprintf \"{value}\\n\" >> \"$GITHUB_OUTPUT\"\n"),
        )
        .unwrap();
        fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
        let o = sieve(
            &d,
            &[
                "equivalence",
                "--config",
                "sieve.toml",
                "--old",
                old.to_str().unwrap(),
                "--ref",
                "HEAD",
                "--commits",
                "1",
            ],
        );
        assert_eq!(o.status.code(), Some(code), "{value}: {}", text(&o));
    }
}

// rivet: verifies REQ-009
// rivet: verifies REQ-046
#[test]
fn a_dep_info_file_that_names_nothing_here_is_refused() {
    let d = dir(
        "depinfo",
        &[
            (
                "sieve.toml",
                "[class.a]\nnot_read = [\"b/\"]\ncargo = [\"a/Cargo.toml\"]\n",
            ),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            ("a/src/lib.rs", ""),
            ("ok.d", "x: a/src/lib.rs\n"),
            ("empty.d", ""),
            ("other.d", "x: /github/workspace/a/src/lib.rs\n"),
        ],
    );
    for (f, code) in [("ok.d", 0), ("empty.d", 3), ("other.d", 3)] {
        let o = sieve(
            &d,
            &[
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "depinfo",
                "--depinfo",
                &format!("a={f}"),
            ],
        );
        assert_eq!(o.status.code(), Some(code), "{f}: {}", text(&o));
    }
}

// rivet: verifies REQ-019
// rivet: verifies REQ-046
#[test]
fn observe_refuses_a_verdict_that_does_not_name_the_jobs_classes() {
    let jobs = r#"[{"name": "Build", "conclusion": "failure"}]"#;
    for (name, verdict) in [
        (
            "none",
            r#"{"schema": "sieve.classify.v1", "run_all": false}"#,
        ),
        (
            "other",
            r#"{"schema": "sieve.classify.v1", "run_all": false, "classes": {"b": false}}"#,
        ),
        (
            "no-run-all",
            r#"{"schema": "sieve.classify.v1", "classes": {"a": false}}"#,
        ),
    ] {
        let d = dir(
            &format!("observe-{name}"),
            &[
                (
                    "sieve.toml",
                    "[class.a]\nhand = [\"a/\"]\n[workflows.job_outputs]\nBuild = [\"a\"]\n",
                ),
                ("v.json", verdict),
                ("j.json", jobs),
            ],
        );
        let o = sieve(
            &d,
            &[
                "observe",
                "--config",
                "sieve.toml",
                "--verdict",
                "v.json",
                "--results",
                "j.json",
            ],
        );
        assert_eq!(o.status.code(), Some(3), "{name}: {}", text(&o));
    }
}

// rivet: verifies REQ-039
// rivet: verifies REQ-046
#[cfg(unix)]
#[test]
fn review_sees_signing_and_settings_under_every_usual_name() {
    let sign = "run:\n\tcosign sign x\n";
    let mk = |name: &str, change: &dyn Fn(&Path)| -> serde_json::Value {
        let d = dir(&format!("review-{name}"), &[("README.md", "x")]);
        git(&d, &["init", "-q"]);
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "base"]);
        change(&d);
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "change"]);
        let o = sieve(&d, &["review", "--base", "HEAD~1", "--format", "json"]);
        serde_json::from_slice(&o.stdout).unwrap()
    };
    for (name, path, body) in [
        ("just", "Justfile", sign),
        ("dotjust", ".justfile", sign),
        ("gnumake", "GNUmakefile", sign),
        ("lowermake", "makefile", sign),
        ("mk", "build/sign.mk", sign),
        ("shebang", "ci/sign", "#!/bin/sh\ncosign sign x\n"),
        ("blanks", "ci/x.sh", "id-token:  write\n"),
        ("quoted", "ci/x.sh", "\"id-token\" : \"write\"\n"),
        ("settings", ".github/settings.yaml", "x: 1\n"),
        ("dotdeny", ".deny.toml", "x = 1\n"),
    ] {
        let v = mk(name, &|d| {
            let f = d.join(path);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, body).unwrap();
        });
        assert_eq!(v["verdict"], "owner-review", "{name}: {v}");
    }
    for (name, link) in [
        ("link", "ci/sign.sh"),
        ("rules", ".github/sieve-review.toml"),
    ] {
        let v = mk(&format!("symlink-{name}"), &|d| {
            let f = d.join(link);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("../README.md", f).unwrap();
        });
        assert_eq!(v["verdict"], "owner-review", "{name}: {v}");
    }
    let v = mk("plain", &|d| {
        fs::write(d.join("notes"), "cosign\n").unwrap()
    });
    assert_eq!(v["verdict"], "merge-on-green", "control: {v}");
}
