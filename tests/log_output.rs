//! Every line sieve prints goes through src/log.rs (REQ-042): the error path
//! of each subcommand, crash messages, and no print that bypasses the filter.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MARK: &str = "x##[error]y";

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("log_output")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("sieve.toml"), "[class.b]\nhand = [\"b/\"]\n").unwrap();
    d
}

fn sieve(d: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_sieve"));
    c.current_dir(d)
        .env_remove("GATE_PROBE_FILES")
        .env_remove("GITHUB_OUTPUT")
        .env_remove("SIEVE_FAULT");
    c
}

/// The marker's text was printed, but not as a marker.
fn assert_filtered(what: &str, o: &Output) {
    for (stream, bytes) in [("stdout", &o.stdout), ("stderr", &o.stderr)] {
        let s = String::from_utf8_lossy(bytes);
        assert!(!s.contains("##["), "{what} {stream}: {s}");
    }
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("[error]y"), "{what}: not printed: {err}");
}

// rivet: verifies REQ-042
#[test]
fn an_error_of_every_subcommand_is_filtered() {
    let d = dir("errors");
    let cfg = ["--config", "sieve.toml"];
    let old = ["--config", "sieve.toml", "--old", "true"];
    let none: [&str; 0] = [];
    for (cmd, args) in [
        ("classify", &cfg[..]),
        ("graph", &cfg[..]),
        ("check-graph", &cfg[..]),
        ("check-workflows", &cfg[..]),
        ("equivalence", &old[..]),
        ("observe", &cfg[..]),
        ("review", &none[..]),
        ("review-gate", &none[..]),
    ] {
        let o = sieve(&d)
            .arg(cmd)
            .args(args)
            .args(["--format", MARK])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{cmd}");
        assert_filtered(cmd, &o);
    }
    assert_filtered("unknown command", &sieve(&d).arg(MARK).output().unwrap());
}

// rivet: verifies REQ-042
#[test]
fn a_crash_message_is_filtered() {
    let d = dir("crash");
    for cmd in ["classify", "graph", "check-graph"] {
        let mut c = sieve(&d);
        c.args([cmd, "--config", "sieve.toml"])
            .env("SIEVE_FAULT", format!("panic,{MARK}"));
        if cmd == "classify" {
            // The reason also goes into sieve's own ::warning:: line.
            c.args(["--format", "github-output", "--paths", "b/x"]);
        }
        let o = c.output().unwrap();
        assert_filtered(cmd, &o);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains("sieve: crashed: "), "{cmd}: {err}");
        if cmd == "classify" {
            let out = String::from_utf8_lossy(&o.stdout);
            assert!(out.contains("::warning title=sieve::internal:"), "{out}");
            assert!(out.contains("[error]y"), "{out}");
        }
    }
}

// rivet: verifies REQ-042
#[cfg(unix)]
#[test]
fn an_argument_that_is_not_utf8_is_a_filtered_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let d = dir("utf8");
    let o = sieve(&d)
        .args(["classify", "--config", "sieve.toml", "--paths"])
        .arg(std::ffi::OsStr::from_bytes(b"a/x##[error]y\xff.rs"))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.is_empty());
    assert_filtered("argument", &o);
}

// rivet: verifies REQ-042
#[cfg(unix)]
#[test]
fn a_record_written_to_stdout_is_escaped_and_parses_to_the_exact_path() {
    let d = dir("record");
    let path = "b/x##[error]y 100% \u{e9}";
    let o = sieve(&d)
        .args([
            "classify",
            "--config",
            "sieve.toml",
            "--format",
            "github-output",
        ])
        .args(["--record", "/dev/stdout", "--paths", path])
        .env("GITHUB_OUTPUT", d.join("out"))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(!text.contains("##["), "{text}");
    // Only the record is on stdout; the outputs went to the file.
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["explain"]["b"][0]["path"], path);
}

// rivet: verifies REQ-042
#[test]
fn a_class_name_is_an_output_name() {
    // The class=true|false lines are printed as they are when GITHUB_OUTPUT is unset.
    let d = dir("class");
    for name in [MARK, "a b", "a=b", "a\\n::error::[error]y"] {
        fs::write(
            d.join("sieve.toml"),
            format!("[class.\"{name}\"]\nhand = [\"b/\"]\n"),
        )
        .unwrap();
        let o = sieve(&d)
            .args(["classify", "--config", "sieve.toml", "--paths", "b/x"])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{name}");
        assert!(o.stdout.is_empty(), "{name}");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains("not a valid output name"), "{name}: {err}");
        assert!(!err.contains("##["), "{name}: {err}");
    }
}

// rivet: verifies REQ-042
#[cfg(unix)]
#[test]
fn a_closed_stderr_does_not_abort_the_crash_path() {
    use std::os::unix::process::ExitStatusExt;
    let d = dir("closed");
    // The reader of the pipe is gone before sieve starts.
    let (r, w) = std::io::pipe().unwrap();
    drop(r);
    let s = sieve(&d)
        .args(["graph", "--config", "sieve.toml"])
        .env("SIEVE_FAULT", "panic")
        .stderr(w)
        .status()
        .unwrap();
    assert_eq!((s.signal(), s.code()), (None, Some(101)));
}

/// Every print and process call outside src/log.rs, whole and per file. JSON
/// goes through its escape and the rest is fixed text, except {w} (the
/// ::warning:: line, a_crash_message_is_filtered) and {body} (class names,
/// a_class_name_is_an_output_name). A child process may only be captured.
const DIRECT: &[(&str, &str)] = &[
    ("run.rs", ".output()"),
    ("run.rs", ".spawn()"),
    ("check.rs", "println!(\"{}\", crate::log::json(&out))"),
    ("equivalence.rs", "println!(\"{}\", crate::log::json(&out))"),
    ("gate.rs", "println!(\"{}\", crate::log::json(&out))"),
    (
        "main.rs",
        "eprintln!(\"sieve: {}\\n\\n{USAGE}\", log::text(msg))",
    ),
    ("main.rs", "eprintln!(\"{w}\")"),
    ("main.rs", "print!(\"{USAGE}\")"),
    ("main.rs", "print!(\"{body}\")"),
    ("main.rs", "println!(\"{w}\")"),
    ("main.rs", "println!(\"{}\", log::json(&out))"),
    (
        "main.rs",
        "println!(\"{}\", log::json(&verdict_json(v, explain)))",
    ),
    ("main.rs", "println!(\"{}\", version())"),
    ("main.rs", "stdout()"), // the flush before the WASI exit
    ("observe.rs", "println!(\"{}\", crate::log::json(&out))"),
    ("review.rs", "print!(\"{RULES}\")"),
    ("review.rs", "println!(\"{}\", crate::log::json(&out))"),
    ("review.rs", "println!(\"{}\", crate::log::json(&out))"),
    ("workflows.rs", "println!()"),
    ("workflows.rs", "println!(\"{UNGUARDED}\")"),
    ("workflows.rs", "println!(\"{}\", crate::log::json(&out))"),
];

/// From the macro's name to its closing parenthesis, whitespace collapsed.
fn whole_call(src: &str) -> String {
    let (mut depth, mut string, mut escaped) = (0, false, false);
    let mut end = src.len();
    for (i, c) in src.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if string => escaped = true,
            '"' => string = !string,
            '(' if !string => depth += 1,
            ')' if !string => {
                depth -= 1;
                if depth == 0 {
                    end = i + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    src[..end].split_whitespace().collect::<Vec<_>>().join(" ")
}

fn scan(dir: &Path, found: &mut Vec<(String, String)>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            scan(&p, found);
            continue;
        }
        let file = p.file_name().unwrap().to_string_lossy().into_owned();
        if p.extension().is_none_or(|x| x != "rs") || file == "log.rs" {
            continue;
        }
        let text = fs::read_to_string(&p).unwrap();
        for call in ["print!", "println!", "dbg!"] {
            for (i, _) in text.match_indices(call) {
                // `eprint` ends in `print`: start at the macro's own name.
                let i = if text[..i].ends_with('e') { i - 1 } else { i };
                found.push((file.clone(), whole_call(&text[i..])));
            }
        }
        for call in [
            "stdout()",
            "stderr()",
            "env::args()",
            "set_hook",
            ".output()",
            ".status()",
            ".spawn()",
            "inherit()",
        ] {
            for _ in text.matches(call) {
                found.push((file.clone(), call.to_string()));
            }
        }
    }
}

// rivet: verifies REQ-042
#[test]
fn nothing_prints_past_the_filter() {
    let mut found = Vec::new();
    scan(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    let mut want: Vec<(String, String)> = DIRECT
        .iter()
        .map(|(f, c)| (f.to_string(), c.to_string()))
        .collect();
    want.push(("main.rs".into(), "set_hook".into()));
    found.sort();
    want.sort();
    assert_eq!(found, want, "print with crate::log::out!, err! or json()");
}
