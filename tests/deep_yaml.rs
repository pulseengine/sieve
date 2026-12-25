//! REQ-043: a YAML file nested too deep is an error like any other unreadable
//! file. The parser recurses per level, so without the check it overflows the
//! stack, which aborts sieve with no verdict.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Deep enough to abort an unchecked debug or release build.
const DEEP: usize = 20_000;

fn dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("deep_yaml")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    for (p, t) in files {
        let f = d.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, t).unwrap();
    }
    d
}

fn sieve(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sieve"))
        .args(args)
        .current_dir(d)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("GITHUB_OUTPUT")
        .env_remove("SIEVE_FAULT")
        .output()
        .unwrap()
}

/// One `x:` entry per way the parser recurses.
fn shapes(n: usize) -> Vec<(&'static str, String)> {
    // A few anchors, each harmless on its own, that add up through aliases.
    let mut alias = String::from("a0: &a0 [x]\n");
    for i in 1..=100 {
        alias += &format!(
            "a{i}: &a{i} {}*a{}{}\n",
            "[".repeat(200),
            i - 1,
            "]".repeat(200)
        );
    }
    let block: String = (1..=2000)
        .map(|i| format!("{}a:\n", " ".repeat(i)))
        .collect();
    vec![
        (
            "flow list",
            format!("x: {}{}\n", "[".repeat(n), "]".repeat(n)),
        ),
        (
            "flow map",
            format!("x: {}1{}\n", "{a: ".repeat(n), "}".repeat(n)),
        ),
        // `}` does not close a list, so it must not lower the count.
        ("mismatched", format!("x: {}\n", "[}".repeat(n))),
        ("dashes", format!("x:\n  {}y\n", "- ".repeat(n))),
        ("lone CR", format!("x:\n {}\n", "a:\r".repeat(n))),
        ("block", format!("x:\n{block}")),
        ("aliases", alias),
    ]
}

// rivet: verifies REQ-043
#[test]
fn a_deeply_nested_config_is_a_config_error() {
    for (what, text) in shapes(DEEP) {
        let cfg = format!("{text}class:\n  b:\n    hand: [\"b/\"]\n");
        let d = dir("config", &[("sieve.yaml", &cfg), ("b/x", "1")]);
        let o = sieve(
            &d,
            &["classify", "--config", "sieve.yaml", "--paths", "b/x"],
        );
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(o.status.code(), Some(2), "{what}: {:.300}", err);
        assert!(
            err.contains("sieve.yaml: nested too deep"),
            "{what}: {err:.300}"
        );
    }
}

// rivet: verifies REQ-043
#[test]
fn a_deeply_nested_workflow_fails_check_workflows() {
    for (what, text) in shapes(DEEP) {
        let wf =
            format!("on: push\njobs:\n  a:\n    runs-on: x\n    steps:\n      - run: echo\n{text}");
        let d = dir(
            "workflow",
            &[
                ("sieve.toml", "[class.b]\nhand = [\"b/\"]\n"),
                (".github/required-contexts.txt", "a\n"),
                (".github/workflows/w.yml", &wf),
            ],
        );
        let o = sieve(&d, &["check-workflows", "--config", "sieve.toml"]);
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        assert_eq!(o.status.code(), Some(1), "{what}: {out:.300}");
        assert!(
            out.contains("unparseable (nested too deep"),
            "{what}: {out:.300}"
        );
    }
}

// rivet: verifies REQ-043
#[test]
fn the_deepest_accepted_file_does_not_overflow() {
    // A list and a map per column, up to the column limit, then the most
    // brackets. The parser may still refuse it with its own limit.
    let mut text = String::from("x:\n");
    for i in (1..=497).step_by(2) {
        let pad = " ".repeat(i);
        text += &format!("{pad}- a:\n");
    }
    text += &format!(
        "{}- {}{}\n",
        " ".repeat(499),
        "[".repeat(500),
        "]".repeat(500)
    );
    let d = dir("deepest", &[("sieve.yaml", &text), ("b/x", "1")]);
    let o = sieve(
        &d,
        &["classify", "--config", "sieve.yaml", "--paths", "b/x"],
    );
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(2), "{err:.300}");
    assert!(!err.contains("nested too deep"), "{err:.300}");
}

// rivet: verifies REQ-043
#[test]
fn every_yaml_read_goes_through_the_check() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = 0;
    for e in fs::read_dir(src).unwrap() {
        let p = e.unwrap().path();
        assert!(p.is_file(), "{} is not scanned", p.display());
        files += 1;
        let direct = fs::read_to_string(&p)
            .unwrap()
            .contains("rivet_yaml::from_");
        assert_eq!(direct, p.ends_with("yaml.rs"), "{}", p.display());
    }
    assert!(files > 10);
}
