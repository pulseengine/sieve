//! Inputs the graph walk used to miss without saying so, found by an
//! independent reader before v0.6.0. In each row class `b` compiles or reads
//! `changed`, which class `a` (or `v`) claims, so a miss skips b's jobs.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_sieve");
const PKG: &str = "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const CFG: &str =
    "[class.a]\nhand = [\"a/\", \"vendor/\", \"crates/\"]\n[class.b]\nnot_read = [\"a/\", \"vendor/\", \"crates/\", \"c/\", \"b/unrelated\"]\ncargo = [\"b/Cargo.toml\"]\n";
const ROOT: &str =
    "[class.a]\nhand = [\"a/\", \"vendor/\", \"crates/\"]\n[class.b]\nnot_read = [\"a/\", \"vendor/\", \"crates/\", \"c/\", \"b/unrelated\"]\ncargo = [\"Cargo.toml\"]\n";
const BAZEL: &str =
    "[class.a]\nhand = [\"a/\", \"c/\"]\n[class.b]\nnot_read = [\"a/\", \"vendor/\", \"crates/\", \"c/\", \"b/unrelated\"]\nbazel_build = [\"b/BUILD.bazel\"]\n";
const ZEPHYR: &str = "[class.a]\nhand = [\"a/\"]\n[class.b]\nnot_read = [\"a/\", \"vendor/\", \"crates/\", \"c/\", \"b/unrelated\"]\nzephyr = [\"zephyr/module.yml\"]\n";

fn tree(name: &str, cfg: &str, files: &[(&str, &str)]) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("missed-inputs")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    let mut all = vec![("sieve.toml", cfg), ("a/unrelated.txt", "x")];
    all.extend(files);
    for (p, text) in all {
        let f = d.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, text).unwrap();
    }
    d
}

/// Whether class b runs when `path` changes.
fn runs(d: &PathBuf, path: &str) -> bool {
    let o = Command::new(BIN)
        .args(["classify", "--config", "sieve.toml", "--paths", path])
        .env_remove("GATE_PROBE_FILES")
        .env_remove("GITHUB_OUTPUT")
        .current_dir(d)
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)));
    v["report"]["classes"]["b"].as_bool().unwrap()
}

type Row<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)], &'a str);

/// Named exactly: the input runs b, an unrelated file of a does not.
fn named(rows: &[Row]) {
    let mut bad = vec![];
    for (name, cfg, files, changed) in rows {
        let d = tree(name, cfg, files);
        if !runs(&d, changed) {
            bad.push(format!("{name}: {changed} missed"));
        }
        if runs(&d, "a/unrelated.txt") {
            bad.push(format!("{name}: too wide"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

// rivet: verifies REQ-045
#[test]
fn a_format_string_does_not_reach_below_its_directories() {
    let files: &[(&str, &str)] = &[
        ("b/Cargo.toml", PKG),
        ("a/data/k/x1.txt", ""),
        ("a/data/k/deep/x1.txt", ""),
        (
            "b/tests/t.rs",
            "fn t() { format!(\"../a/data/{a}{b}/{c}{d}.txt\"); }",
        ),
    ];
    let d = tree("format-depth", CFG, files);
    assert!(!runs(&d, "a/data/k/deep/x1.txt"));
}

/// Not nameable: b must always run.
fn unnameable(rows: &[Row]) {
    let mut bad = vec![];
    for (name, cfg, files, changed) in rows {
        if !runs(&tree(name, cfg, files), changed) {
            bad.push(format!("{name}: {changed} missed"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

// rivet: verifies REQ-045
#[test]
fn cargo_replacements_are_followed() {
    let dep = format!("{PKG}[dependencies]\nfoo = \"0.1\"\n");
    let ws = "[workspace]\nmembers = [\"b\"]\n[patch.crates-io]\nfoo = { path = \"vendor/foo\" }\n";
    let rep =
        "[workspace]\nmembers = [\"b\"]\n[replace]\n\"foo:0.1.0\" = { path = \"vendor/foo\" }\n";
    let cfg_patch = "[patch.crates-io]\nfoo = { path = \"vendor/foo\" }\n";
    let foo: (&str, &str) = ("vendor/foo/Cargo.toml", PKG);
    let lib = ("vendor/foo/src/lib.rs", "");
    let b: (&str, &str) = ("b/Cargo.toml", &dep);
    let c = "vendor/foo/src/lib.rs";
    named(&[
        ("patch-member", CFG, &[("Cargo.toml", ws), b, foo, lib], c),
        (
            "replace-member",
            CFG,
            &[("Cargo.toml", rep), b, foo, lib],
            c,
        ),
        (
            "patch-config",
            CFG,
            &[(".cargo/config.toml", cfg_patch), b, foo, lib],
            c,
        ),
        (
            "patch-config-old-name",
            CFG,
            &[(".cargo/config", cfg_patch), b, foo, lib],
            c,
        ),
        (
            "paths-config",
            CFG,
            &[
                (".cargo/config.toml", "paths = [\"vendor/foo\"]\n"),
                b,
                foo,
                lib,
            ],
            c,
        ),
        (
            "members-star-star",
            ROOT,
            &[
                ("Cargo.toml", "[workspace]\nmembers = [\"crates/**/pkg\"]\n"),
                ("crates/x/y/pkg/Cargo.toml", PKG),
                ("crates/x/y/pkg/src/lib.rs", ""),
            ],
            "crates/x/y/pkg/src/lib.rs",
        ),
    ]);
    unnameable(&[(
        "patch-gone",
        CFG,
        &[("Cargo.toml", ws), b],
        "vendor/foo/src/lib.rs",
    )]);
}

// rivet: verifies REQ-045
#[test]
fn every_form_of_a_source_include_is_followed() {
    let b: (&str, &str) = ("b/Cargo.toml", PKG);
    let txt = ("a/d.txt", "x");
    let x = ("a/src/x.rs", "mod y;\n");
    let y = ("a/src/y.rs", "");
    let lib = "b/src/lib.rs";
    named(&[
        (
            "read-format-twice",
            CFG,
            &[
                b,
                ("a/data/k/x1.txt", ""),
                ("a/data/k/deep/x1.txt", ""),
                ("b/tests/t.rs", "fn t() { format!(\"../a/data/{a}{b}/{c}{d}.txt\"); }"),
            ],
            "a/data/k/x1.txt",
        ),
        ("path-on-inline", CFG, &[b, txt, (lib, "#[path = \"x\"] mod t { fn f() {} } const X: &str = include_str!(\"../../a/d.txt\");")], "a/d.txt"),
        ("inc-paren", CFG, &[b, txt, (lib, "const X: &str = include_str!(\"../../a/d.txt\");")], "a/d.txt"),
        ("inc-brace", CFG, &[b, txt, (lib, "const X: &str = include_str!{\"../../a/d.txt\"};")], "a/d.txt"),
        ("inc-bracket", CFG, &[b, txt, (lib, "const X: &str = include_str![\"../../a/d.txt\"];")], "a/d.txt"),
        ("inc-blank", CFG, &[b, txt, (lib, "const X: &str = include_str !(\"../../a/d.txt\");")], "a/d.txt"),
        ("inc-comma", CFG, &[b, txt, (lib, "const X: &str = include_str!(\"../../a/d.txt\",);")], "a/d.txt"),
        ("inc-raw", CFG, &[b, txt, (lib, "const X: &str = include_str!(r#\"../../a/d.txt\"#);")], "a/d.txt"),
        ("inc-unicode", CFG, &[b, txt, (lib, "const X: &str = include_str!(\"../../a/d\\u{2e}txt\");")], "a/d.txt"),
        ("inc-hex", CFG, &[b, txt, (lib, "const X: &str = include_str!(\"../../a/d\\x2etxt\");")], "a/d.txt"),
        ("inc-continued", CFG, &[b, txt, (lib, "const X: &str = include_str!(\"../../a/\\\n    d.txt\");")], "a/d.txt"),
        ("path-raw", CFG, &[b, x, y, (lib, "#[path = r\"../../a/src/x.rs\"] mod x;")], "a/src/x.rs"),
        ("path-nested-mod", CFG, &[b, x, y, (lib, "#[path = \"../../a/src/x.rs\"] mod x;")], "a/src/y.rs"),
        (
            "path-gone",
            CFG,
            &[b, (lib, "#[path = \"../../a/src/x.rs\"] mod x;")],
            "a/src/x.rs",
        ),
        (
            "path-inline",
            CFG,
            &[b, x, y, (lib, "mod inl { #[path = \"../../../a/src/x.rs\"] pub mod x; }")],
            "a/src/x.rs",
        ),
        (
            "inc-nested",
            CFG,
            &[
                b,
                ("a/src/d.txt", ""),
                ("a/src/gen.rs", "const D: &str = include_str!(\"d.txt\");"),
                (lib, "include!(\"../../a/src/gen.rs\");"),
            ],
            "a/src/d.txt",
        ),
        (
            "mod-raw-ident",
            ROOT,
            &[
                ("Cargo.toml", PKG),
                txt,
                ("src/lib.rs", "mod r#try;"),
                ("src/try.rs", "const X: &str = include_str!(\"../a/d.txt\");"),
            ],
            "a/d.txt",
        ),
        (
            "build-script-mod",
            CFG,
            &[
                ("b/Cargo.toml", &format!("{PKG}build = \"../a/build/b.rs\"\n")),
                ("a/build/b.rs", "mod helper; fn main() {}"),
                ("a/build/helper.rs", ""),
            ],
            "a/build/helper.rs",
        ),
        (
            "read-blank",
            CFG,
            &[b, ("a/my file.txt", ""), ("b/tests/t.rs", "#[test] fn t() { std::fs::read(\"../a/my file.txt\").unwrap(); }")],
            "a/my file.txt",
        ),
        (
            "read-format",
            CFG,
            &[
                b,
                ("a/data/x.txt", ""),
                ("b/tests/t.rs", "#[test] fn t() { let n = \"x\"; std::fs::read(format!(\"../a/data/{n}.txt\")).unwrap(); }"),
            ],
            "a/data/x.txt",
        ),
        (
            "c-header",
            CFG,
            &[
                b,
                ("a/x.h", "#include \"y.h\"\n"),
                ("a/y.h", ""),
                ("b/build.rs", "fn main() { cc::Build::new().file(\"c/x.c\").compile(\"x\"); }"),
                ("b/c/x.c", " # include \"../../a/x.h\"\n"),
            ],
            "a/y.h",
        ),
    ]);
    unnameable(&[
        (
            "path-moves-inline",
            CFG,
            &[b, x, y, (lib, "#[path = \"../../a/src\"] mod t { mod x; }")],
            "a/src/x.rs",
        ),
        (
            "inc-alias",
            CFG,
            &[
                b,
                txt,
                (
                    lib,
                    "use std::include_str as inc; const X: &str = inc!(\"../../a/d.txt\");",
                ),
            ],
            "a/d.txt",
        ),
    ]);
}

// rivet: verifies REQ-045
#[test]
fn a_bazel_label_of_a_rule_leads_to_the_rules_files() {
    let x = ("a/x.cc", "");
    let lib = ("a/BUILD.bazel", "cc_library(name=\"x\", srcs=[\"x.cc\"])\n");
    named(&[
        ("bz-single-quote", BAZEL, &[x, lib, ("b/BUILD.bazel", "cc_binary(name='b', srcs=['m.cc'], tools=['//a:x'])\n")], "a/x.cc"),
        ("bz-triple-quote", BAZEL, &[x, lib, ("b/BUILD.bazel", "\"\"\"doc \" # x\"\"\"\ncc_binary(name=\"b\", srcs=[\"m.cc\"], tools=[r\"//a:x\"])\n")], "a/x.cc"),
        ("bz-main-repo", BAZEL, &[x, lib, ("b/BUILD.bazel", "cc_binary(name=\"b\", srcs=[\"m.cc\"], tools=[\"@//a:x\"])\n")], "a/x.cc"),
        ("bz-main-repo-2", BAZEL, &[x, lib, ("b/BUILD.bazel", "cc_binary(name=\"b\", srcs=[\"@@//a:x\"])\n")], "a/x.cc"),
        // files the change deleted
        ("bz-gone-data", BAZEL, &[lib, ("b/BUILD.bazel", "cc_test(name=\"b\", srcs=[\"m.cc\"], data=[\"//a:gone.txt\"])\n")], "a/gone.txt"),
        ("bz-gone-other", BAZEL, &[lib, ("b/BUILD.bazel", "cc_test(name=\"b\", srcs=[\"m.cc\"], compile_data=[\"//a:gone.txt\"])\n")], "a/gone.txt"),
        ("bz-deps", BAZEL, &[x, lib, ("b/BUILD.bazel", "cc_binary(name=\"b\", srcs=[\"m.cc\"], deps=[\"//a:x\"])\n")], "a/x.cc"),
        (
            "bz-gen",
            BAZEL,
            &[
                x,
                ("a/BUILD.bazel", "genrule(name=\"gen\", srcs=[\"x.cc\"], outs=[\"g.cc\"], cmd=\"cp $< $@\")\n"),
                ("b/BUILD.bazel", "cc_binary(name=\"b\", srcs=[\"m.cc\", \"//a:gen\"])\n"),
            ],
            "a/x.cc",
        ),
        ("bz-data", BAZEL, &[x, lib, ("b/BUILD.bazel", "cc_test(name=\"b\", srcs=[\"m.cc\"], data=[\"//a:x\"])\n")], "a/x.cc"),
        ("bz-tools", BAZEL, &[x, lib, ("b/BUILD.bazel", "genrule(name=\"b\", srcs=[\"m.cc\"], tools=[\"//a:x\"], outs=[\"o\"], cmd=\"\")\n")], "a/x.cc"),
        ("bz-short", BAZEL, &[("a/BUILD.bazel", "cc_library(name=\"a\", srcs=[\"x.cc\"])\n"), x, ("b/BUILD.bazel", "genrule(name=\"b\", srcs=[], tools=[\"//a\"], outs=[\"o\"], cmd=\"\")\n")], "a/x.cc"),
        (
            "bz-alias",
            BAZEL,
            &[x, lib, ("c/BUILD.bazel", "alias(name=\"al\", actual=\"//a:x\")\n"), ("b/BUILD.bazel", "cc_binary(name=\"b\", srcs=[\"m.cc\"], deps=[\"//c:al\"])\n")],
            "a/x.cc",
        ),
        ("bz-compile-data", BAZEL, &[x, ("a/BUILD.bazel", "exports_files([\"x.cc\"])\n"), ("b/BUILD.bazel", "rust_library(name=\"b\", srcs=[\"m.rs\"], compile_data=[\"//a:x.cc\"])\n")], "a/x.cc"),
        (
            "bz-visibility",
            BAZEL,
            &[lib, ("b/x.txt", ""), ("b/BUILD.bazel", "load(\"//a:defs.bzl\", \"r\")\npackage(default_visibility=[\"//a:__pkg__\"])\nr(name=\"b\", srcs=[\"m.cc\"], extra=[\"x.txt\"], visibility=[\"//a:__subpackages__\", \"//visibility:public\"])\n")],
            "b/x.txt",
        ),
    ]);
    unnameable(&[(
        "bz-other-glob",
        BAZEL,
        &[(
            "b/BUILD.bazel",
            "rust_library(name=\"b\", srcs=[\"m.rs\"], compile_data=glob([\"d/*\"]))\n",
        )],
        "a/unrelated.txt",
    )]);
}

// rivet: verifies REQ-045
#[test]
fn cmake_paths_are_followed_in_every_usual_form() {
    let m = ("zephyr/module.yml", "build:\n  cmake: zephyr\n");
    let x = ("a/x.c", "");
    let cm = "zephyr/CMakeLists.txt";
    named(&[
        (
            "z-bracket",
            ZEPHYR,
            &[m, x, (cm, "message([[a \" quote # and a hash]])\nmessage([=[ ]] # ]=])\nzephyr_library_sources(../a/x.c)\n")],
            "a/x.c",
        ),
        (
            "z-claimed-dir",
            "[class.a]\nhand = [\"a/\"]\n[class.b]\nnot_read = [\"a/\", \"vendor/\", \"crates/\", \"c/\", \"b/unrelated\"]\ncargo = [\"drv/Cargo.toml\"]\nzephyr = [\"zephyr/module.yml\"]\n",
            &[
                m,
                x,
                ("drv/Cargo.toml", PKG),
                ("drv/sub/CMakeLists.txt", "zephyr_library_sources(../../a/x.c)\n"),
                (cm, "add_subdirectory(../drv/sub)\n"),
            ],
            "a/x.c",
        ),
        // `a` here is a word or a comment, not the directory
        (
            "z-word",
            ZEPHYR,
            &[
                ("zephyr/module.yml", "build:\n  cmake: .\n"),
                ("a/x.c", ""),
                ("CMakeLists.txt", "# see a for more, or a/unrelated.txt\n#[[ a/unrelated.txt ]]\nproject(a)\nzephyr_library_sources(a/x.c)\n"),
            ],
            "a/x.c",
        ),
        (
            "z-bare",
            ZEPHYR,
            &[m, x, (cm, "zephyr_library_sources(../a/x.c)\n")],
            "a/x.c",
        ),
        (
            "z-cur",
            ZEPHYR,
            &[
                m,
                x,
                (
                    cm,
                    "zephyr_library_sources(${CMAKE_CURRENT_SOURCE_DIR}/../a/x.c)\n",
                ),
            ],
            "a/x.c",
        ),
        (
            "z-list",
            ZEPHYR,
            &[
                m,
                x,
                (
                    cm,
                    "zephyr_library_sources(${CMAKE_CURRENT_LIST_DIR}/../a/x.c)\n",
                ),
            ],
            "a/x.c",
        ),
        (
            "z-quote",
            ZEPHYR,
            &[m, x, (cm, "zephyr_library_sources(\"../a/x.c\")\n")],
            "a/x.c",
        ),
        (
            "z-quote-cur",
            ZEPHYR,
            &[
                m,
                x,
                (
                    cm,
                    "zephyr_library_sources(\"${CMAKE_CURRENT_SOURCE_DIR}/../a/x.c\")\n",
                ),
            ],
            "a/x.c",
        ),
        (
            "z-dot",
            ZEPHYR,
            &[
                (
                    "zephyr/module.yml",
                    "build:\n  cmake: .\n  kconfig: zephyr/Kconfig\n",
                ),
                x,
                ("CMakeLists.txt", "zephyr_library_sources(a/x.c)\n"),
            ],
            "a/x.c",
        ),
        (
            "z-dot-sub",
            ZEPHYR,
            &[
                ("zephyr/module.yml", "build:\n  cmake: .\n"),
                x,
                ("CMakeLists.txt", "add_subdirectory(drv)\n"),
                ("drv/CMakeLists.txt", "zephyr_library_sources(../a/x.c)\n"),
            ],
            "a/x.c",
        ),
    ]);
    // a directory with a slash, as a glob writes it: all of it is an input
    unnameable(&[(
        "z-glob",
        ZEPHYR,
        &[
            ("zephyr/module.yml", "build:\n  cmake: .\n"),
            x,
            ("CMakeLists.txt", "file(GLOB s a/*.c)\n"),
        ],
        "a/x.c",
    )]);
}

// rivet: verifies REQ-045
#[test]
fn long_chains_and_repeated_macros_end() {
    // 5,000 packages in a row: one stack frame each was too many
    let n = 5_000;
    let mut files: Vec<(String, String)> = vec![(
        "b/BUILD.bazel".into(),
        "x(name=\"b\", deps=[\"//p0:p0\"])\n".into(),
    )];
    for i in 0..n {
        let next = if i + 1 < n {
            format!("deps=[\"//p{}:x\"]", i + 1)
        } else {
            "srcs=[\"end\"]".into()
        };
        files.push((
            format!("p{i}/BUILD.bazel"),
            format!("x(name=\"x\", {next})\n"),
        ));
    }
    let f: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert!(runs(
        &tree("chain-bazel", BAZEL, &f),
        &format!("p{}/end", n - 1)
    ));
    let mut files: Vec<(String, String)> = vec![(
        "b/Cargo.toml".into(),
        format!("{PKG}[dependencies]\nx = {{ path = \"../p0\" }}\n"),
    )];
    for i in 0..n {
        let next = if i + 1 < n {
            format!("[dependencies]\nx = {{ path = \"../p{}\" }}\n", i + 1)
        } else {
            String::new()
        };
        files.push((format!("p{i}/Cargo.toml"), format!("{PKG}{next}")));
    }
    let f: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert!(runs(
        &tree("chain-cargo", CFG, &f),
        &format!("p{}/src/lib.rs", n - 1)
    ));
    // each `**` of a member pattern must not multiply the directories
    let mut files: Vec<(String, String)> = vec![
        (
            "Cargo.toml".into(),
            format!("[workspace]\nmembers = [\"{}x\"]\n", "**/".repeat(12)),
        ),
        ("b/x".into(), String::new()),
    ];
    files.push((format!("crates/{}x/f", "d/".repeat(24)), String::new()));
    let f: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let start = std::time::Instant::now();
    runs(&tree("star-star-star", ROOT, &f), "a/unrelated.txt");
    assert!(start.elapsed().as_secs() < 20, "star-star-star");
    // a megabyte of openings without an end, and a text cut inside a raw string
    let many = "generate!(".repeat(100_000);
    let inc = "include!(".repeat(100_000);
    for (name, src) in [
        ("many-gen", many.as_str()),
        ("many-inc", inc.as_str()),
        ("cut-raw", "r\"é"),
    ] {
        let start = std::time::Instant::now();
        runs(
            &tree(name, CFG, &[("b/Cargo.toml", PKG), ("b/src/lib.rs", src)]),
            "a/unrelated.txt",
        );
        assert!(start.elapsed().as_secs() < 60, "{name}");
    }
}
