//! Cases a second independent reader found before v0.6.0. Inputs that class
//! `b` reads and sieve missed, checks that passed or refused wrongly, and
//! small inputs that cost much time or memory.

use sha2::Digest;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

const BIN: &str = env!("CARGO_BIN_EXE_sieve");
const PKG: &str = "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const B: &str = "[class.a]\nhand = [\"a/\"]\n[class.b]\nnot_read = [\"a/unrelated.txt\"]\ncargo = [\"b/Cargo.toml\"]\n";
const ROOT: &str =
    "[class.a]\nhand = [\"a/\", \"src/k.rs\", \"src/inl/\"]\n[class.b]\nnot_read = [\"a/unrelated.txt\"]\ncargo = [\"Cargo.toml\"]\n";
const BZ: &str = "[class.a]\nhand = [\"a/\"]\n[class.b]\nnot_read = [\"a/unrelated.txt\"]\nbazel_build = [\"b/BUILD.bazel\"]\n";
const Z: &str = "[class.a]\nhand = [\"a/\", \"boards/\", \"dts/\"]\n[class.b]\nnot_read = [\"a/unrelated.txt\"]\nzephyr = [\"zephyr/module.yml\"]\n";

fn dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    write(base.join("second-reader").join(name), files)
}

/// Outside this repository, where `target/` usually is: `unread --copy` refuses
/// a folder inside any repository. The test removes the parent folder.
fn outside(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let base = std::env::temp_dir().canonicalize().unwrap();
    let own = format!("sieve-{name}-{}", std::process::id());
    write(base.join(own).join(name), files)
}

fn write(d: PathBuf, files: &[(&str, &str)]) -> PathBuf {
    if let Err(e) = fs::remove_dir_all(&d) {
        assert!(!d.exists(), "{}: {e}", d.display());
    }
    for (p, text) in files {
        let f = d.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, text).unwrap();
    }
    fs::create_dir_all(&d).unwrap();
    d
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

fn said(o: &Output) -> String {
    text(o)
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .current_dir(d)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
}

/// (class b runs, everything runs)
fn runs(d: &Path, path: &str) -> (bool, bool) {
    let o = sieve(d, &["classify", "--config", "sieve.toml", "--paths", path]);
    let v: serde_json::Value =
        serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&o)));
    (
        v["report"]["classes"]["b"].as_bool().unwrap(),
        v["report"]["run_all"].as_bool().unwrap(),
    )
}

type Row<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)], &'a str);

/// `exact`: an unrelated file of class a must not run b.
fn table(rows: &[Row], exact: bool) {
    let mut bad = vec![];
    for (name, cfg, files, changed) in rows {
        let mut all = vec![("sieve.toml", *cfg), ("a/unrelated.txt", "x")];
        all.extend(*files);
        let d = dir(name, &all);
        if !runs(&d, changed).0 {
            bad.push(format!("{name}: {changed} missed"));
        }
        if exact && runs(&d, "a/unrelated.txt").0 {
            bad.push(format!("{name}: too wide"));
        }
        if runs(&d, "a/unrelated.txt").1 {
            bad.push(format!("{name}: runs every class"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

// rivet: verifies REQ-045
#[test]
fn rust_and_cargo_inputs() {
    let b: (&str, &str) = ("b/Cargo.toml", PKG);
    let txt = ("a/d.txt", "");
    let x = ("a/src/x.rs", "");
    let lib = "b/src/lib.rs";
    let t = "b/tests/t.rs";
    let inc = "const X: &str = include_str!(\"../a/d.txt\");";
    let root_test = format!("{PKG}autotests = false\n[[test]]\nname = \"it\"\n");
    let root_bin = format!("{PKG}autobins = false\n[[bin]]\nname = \"it\"\n");
    let dep = format!("{PKG}[dependencies]\nfoo = \"0.1\"\n");
    let ws_dep = format!("{PKG}[dependencies]\nfoo.workspace = true\n");
    let foo: (&str, &str) = ("a/foo/Cargo.toml", PKG);
    let foo_lib = ("a/foo/src/lib.rs", "");
    table(
        &[
            ("test-no-path", ROOT, &[("Cargo.toml", &root_test), txt, ("tests/it.rs", inc)], "a/d.txt"),
            ("bin-no-path", ROOT, &[("Cargo.toml", &root_bin), txt, ("src/bin/it.rs", "const X: &str = include_str!(\"../../a/d.txt\");")], "a/d.txt"),
            ("members-class", ROOT, &[("Cargo.toml", "[workspace]\nmembers = [\"a/[bx]*\"]\n"), ("a/b/Cargo.toml", PKG), ("a/b/src/lib.rs", "")], "a/b/src/lib.rs"),
            ("members-hidden", ROOT, &[("Cargo.toml", "[workspace]\nmembers = [\"a/*\"]\n"), ("a/.b/Cargo.toml", PKG), ("a/.b/src/lib.rs", "")], "a/.b/src/lib.rs"),
            (
                "ws-dep-nested",
                "[class.a]\nhand = [\"a/\"]\n[class.b]\nnot_read = [\"a/unrelated.txt\"]\ncargo = [\"n/b/Cargo.toml\"]\n",
                &[
                    ("Cargo.toml", "[workspace]\nmembers = [\"n/b\"]\n[workspace.dependencies]\nfoo = { path = \"a/foo\" }\n"),
                    ("n/Cargo.toml", "[workspace]\nexclude = [\"b\"]\n"),
                    ("n/b/Cargo.toml", &ws_dep),
                    foo,
                    foo_lib,
                ],
                "a/foo/src/lib.rs",
            ),
            ("config-source", B, &[("b/Cargo.toml", &dep), (".cargo/config.toml", "[source.crates-io]\nreplace-with = \"v\"\n[source.v]\ndirectory = \"a/v\"\n"), ("a/v/foo/Cargo.toml", PKG), ("a/v/foo/src/lib.rs", "")], "a/v/foo/src/lib.rs"),
            ("config-runner", B, &[b, (".cargo/config.toml", "[target.'cfg(all())']\nrunner = \"a/run.sh -v\"\n"), ("a/run.sh", "")], "a/run.sh"),
            ("config-linker-script", B, &[b, (".cargo/config.toml", "[build]\nrustflags = [\"-C\", \"link-arg=-Ta/link.x\"]\n"), ("a/link.x", "")], "a/link.x"),
            ("path-inline-test", B, &[b, x, ("b/tests/it.rs", "mod inl { #[path = \"../../../a/src/x.rs\"] pub mod x; }")], "a/src/x.rs"),
            ("path-inline-bin", B, &[b, x, ("b/src/bin/it.rs", "mod inl { #[path = \"../../../../a/src/x.rs\"] pub mod x; }")], "a/src/x.rs"),
            ("format-width", B, &[b, ("a/data/x01.txt", ""), (t, "fn t() { format!(\"../a/data/x{:02}.txt\", 1); }")], "a/data/x01.txt"),
            ("format-dir", B, &[b, txt, (t, "fn t() { format!(\"../{c}/d.txt\"); }")], "a/d.txt"),
            ("format-dir-target", B, &[b, ("a/data/k/1", ""), (t, "fn t() { read_dir(format!(\"../a/data/{}\", \"k\")); }")], "a/data/k/1"),
            ("glob-literal", B, &[b, ("a/data/x.txt", ""), (t, "fn t() { glob(\"../a/data/*.txt\"); }")], "a/data/x.txt"),
            ("char-brace", B, &[b, x, (lib, "mod inl { pub const A: char = '}'; #[path = \"../../../a/src/x.rs\"] pub mod x; }")], "a/src/x.rs"),
            ("char-brace-root", ROOT, &[("Cargo.toml", PKG), ("src/main.rs", "const A: char = '{'; mod k;"), ("src/k.rs", "")], "src/k.rs"),
            ("char-quote-root", ROOT, &[("Cargo.toml", PKG), ("src/main.rs", "const A: char = '\"'; mod k;"), ("src/k.rs", "")], "src/k.rs"),
            ("shebang", B, &[b, txt, (lib, "#!/*\nconst X: &str = include_str!(\"../../a/d.txt\");")], "a/d.txt"),
            ("mod-comment-root", ROOT, &[("Cargo.toml", PKG), ("src/main.rs", "mod/**/k;"), ("src/k.rs", "")], "src/k.rs"),
            ("raw-path-attr", B, &[b, x, (lib, "#[r#path = \"../../a/src/x.rs\"] mod x;")], "a/src/x.rs"),
            ("cfg-attr-bracket", B, &[b, x, (lib, "#[cfg_attr(all(), doc = \"]\", cfg_attr(all(), path = \"../../a/src/x.rs\"))] mod x;")], "a/src/x.rs"),
            ("build-arg", B, &[b, ("a/x.ld", ""), ("b/build.rs", "fn main() { println!(\"cargo:rustc-link-arg=-T../a/x.ld\"); }")], "a/x.ld"),
            ("build-blank", B, &[b, ("a/my f.txt", ""), ("b/build.rs", "fn main() { println!(\"cargo:rerun-if-changed=../a/my f.txt\"); }")], "a/my f.txt"),
            ("asm-incbin", B, &[b, ("a/x.bin", ""), ("b/build.rs", "fn main() {}"), ("b/c/x.S", "  .incbin \"../a/x.bin\"\n")], "a/x.bin"),
            ("c-embed", B, &[b, ("a/x.bin", ""), ("b/c/x.c", "char d[] = {\n#embed \"../../a/x.bin\"\n};\n")], "a/x.bin"),
            ("c-continued", B, &[b, ("a/x.h", ""), ("b/c/x.c", "/* */ #include /* x */ \\\n \"../../a/x.h\"\n")], "a/x.h"),
            ("c-angle", B, &[b, ("a/x.h", ""), ("b/c/x.tcc", "#include <../../a/x.h>\n")], "a/x.h"),
        ],
        true,
    );
    table(
        &[
            (
                "mod-macro-root",
                ROOT,
                &[
                    ("Cargo.toml", PKG),
                    (
                        "src/main.rs",
                        "macro_rules! m { ($($n:ident)*) => { $(mod $n;)* } } m!(k);",
                    ),
                    ("src/k.rs", ""),
                ],
                "src/k.rs",
            ),
            (
                "config-include",
                B,
                &[
                    ("b/Cargo.toml", &dep),
                    (".cargo/config.toml", "include = [\"../a/more.toml\"]\n"),
                    (
                        "a/more.toml",
                        "[patch.crates-io]\nfoo = { path = \"a/foo\" }\n",
                    ),
                    foo,
                    foo_lib,
                ],
                "a/foo/src/lib.rs",
            ),
            (
                "alias-comment",
                B,
                &[
                    b,
                    txt,
                    (
                        lib,
                        "use std::include_str as/**/inc; const X: &str = inc!(\"../../a/d.txt\");",
                    ),
                ],
                "a/d.txt",
            ),
            (
                "inner-path",
                B,
                &[
                    b,
                    x,
                    (lib, "mod inl { #![path = \"../../a/src\"] pub mod x; }"),
                ],
                "a/src/x.rs",
            ),
        ],
        false,
    );
}

// rivet: verifies REQ-045
#[test]
fn bazel_and_cmake_inputs() {
    let xcc = ("a/x.cc", "");
    let lib = ("a/BUILD.bazel", "cc_library(name=\"x\", srcs=[\"x.cc\"])\n");
    let bb = "b/BUILD.bazel";
    let m = ("zephyr/module.yml", "build:\n  cmake: zephyr\n");
    let cm = "zephyr/CMakeLists.txt";
    let xc = ("a/x.c", "");
    table(
        &[
            (
                "bz-same-name",
                BZ,
                &[
                    xcc,
                    ("a/x", ""),
                    lib,
                    (
                        bb,
                        "cc_binary(name=\"b\", srcs=[\"m.cc\"], deps=[\"//a:x\"])\n",
                    ),
                ],
                "a/x.cc",
            ),
            (
                "bz-data-dir",
                BZ,
                &[
                    ("a/data/z.txt", ""),
                    ("a/BUILD.bazel", ""),
                    (
                        bb,
                        "cc_test(name=\"b\", srcs=[\"m.cc\"], data=[\"//a:data\"])\n",
                    ),
                ],
                "a/data/z.txt",
            ),
            (
                "bz-load-text",
                BZ,
                &[
                    xcc,
                    lib,
                    (bb, "x(cmd=\"load (\", tools=[\"//a:x\"], q=\")\")\n"),
                ],
                "a/x.cc",
            ),
            (
                "z-glob-prefix",
                Z,
                &[m, ("a/drv_1.c", ""), (cm, "file(GLOB s ../a/drv_*.c)\n")],
                "a/drv_1.c",
            ),
            (
                "z-yaml-comment",
                Z,
                &[
                    (
                        "zephyr/module.yml",
                        "build:\n  kconfig: k\n  cmake: zephyr # sources\n",
                    ),
                    xc,
                    (cm, "zephyr_library_sources(../a/x.c)\n"),
                ],
                "a/x.c",
            ),
            (
                "z-default",
                Z,
                &[
                    ("zephyr/module.yml", "build:\n  kconfig: k\n"),
                    xc,
                    (cm, "zephyr_library_sources(../a/x.c)\n"),
                ],
                "a/x.c",
            ),
            (
                "z-board-root",
                Z,
                &[
                    (
                        "zephyr/module.yml",
                        "build:\n  cmake: zephyr\n  settings:\n    board_root: .\n",
                    ),
                    ("boards/x.dts", ""),
                    (cm, ""),
                ],
                "boards/x.dts",
            ),
            (
                "z-semicolon",
                Z,
                &[m, xc, (cm, "zephyr_library_sources(\"m.c;../a/x.c\")\n")],
                "a/x.c",
            ),
        ],
        true,
    );
    table(
        &[
            ("bz-local-override", BZ, &[xcc, lib, ("MODULE.bazel", "local_path_override(module_name=\"amod\", path=\"a\")\n"), (bb, "cc_binary(name=\"b\", srcs=[\"m.cc\"], deps=[\"@amod//:x\"])\n")], "a/x.cc"),
            // a glob in a package reached through another: only this class runs
            ("bz-glob-reached", BZ, &[xcc, ("a/BUILD.bazel", "filegroup(name=\"g\", srcs=glob([\"*.cc\"]))\n"), (bb, "genrule(name=\"b\", srcs=[\"m.cc\"], tools=[\"//a:g\"], outs=[\"o\"], cmd=\"\")\n")], "a/x.cc"),
        ],
        false,
    );
}

// rivet: verifies REQ-045
#[test]
fn a_markdown_file_is_not_harmless_by_its_name() {
    // the tool reads every file below docs/; no file names guide.md
    let tool = "fn main() { for f in std::fs::read_dir(std::env::args().nth(1).unwrap()).unwrap() { check(f); } }";
    let d = dir(
        "docs-walk",
        &[
            ("sieve.toml", B),
            ("a/unrelated.txt", ""),
            ("docs/guide.md", ""),
            ("b/Cargo.toml", PKG),
            ("b/src/main.rs", tool),
        ],
    );
    assert!(runs(&d, "docs/guide.md").0);
    assert!(runs(&d, "docs/new.md").0);
    // both classes say that they do not read docs/
    let listed = B
        .replace("[class.a]\n", "[class.a]\nnot_read = [\"docs/\"]\n")
        .replace("not_read = [\"a/", "not_read = [\"docs/\", \"a/");
    fs::write(d.join("sieve.toml"), listed).unwrap();
    assert!(!runs(&d, "docs/guide.md").0);
    assert!(
        runs(&d, "docs/any.txt").0,
        "gone, so nothing shows who read it"
    );
    fs::write(d.join("docs/any.txt"), "").unwrap();
    assert!(!runs(&d, "docs/any.txt").0);
    // the search for the name still adds: another file names the document
    fs::write(d.join("b/tool.sh"), "cat docs/guide.md").unwrap();
    assert!(runs(&d, "docs/guide.md").0);
}

// rivet: verifies REQ-045
// rivet: verifies REQ-047
#[cfg(unix)]
#[test]
fn a_parent_path_in_a_linked_folder_starts_at_the_real_folder() {
    let d = dir(
        "linked-folder",
        &[
            ("sieve.toml", B),
            ("a/unrelated.txt", ""),
            ("a/d.txt", ""),
            ("a/shared/mod.rs", "pub mod y;"),
            (
                "a/shared/y.rs",
                "const X: &str = include_str!(\"../d.txt\");",
            ),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", "pub mod shared;"),
        ],
    );
    std::os::unix::fs::symlink("../../a/shared", d.join("b/src/shared")).unwrap();
    assert!(runs(&d, "a/d.txt").0);
    assert!(!runs(&d, "a/unrelated.txt").0);
}

const WF: &str = r#"on:
  pull_request:
  merge_group:
jobs:
  classify:
    runs-on: u
    outputs:
      a: ${{ steps.s.outputs.a }}
      b: ${{ steps.s.outputs.b }}
    steps:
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
    steps:
      - run: cargo test -p a
  guard:
    runs-on: u
    steps:
      - run: make guard
"#;

fn check(name: &str, wf: &str, contexts: &str, map: &str) -> Output {
    let cfg = format!(
        "[class.a]\nnot_read = [\"b/\"]\ncargo = [\"a/Cargo.toml\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\n[workflows]\nnever_skip_jobs = [\"guard\"]\n[workflows.job_outputs]\nBuild = {map}\n"
    );
    let d = dir(
        name,
        &[
            ("sieve.toml", &cfg),
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
            ("a/Cargo.toml", &PKG.replace("\"p\"", "\"a\"")),
            ("a/src/lib.rs", ""),
            ("b/Cargo.toml", &PKG.replace("\"p\"", "\"b\"")),
            ("b/src/lib.rs", ""),
            (".github/required-contexts.txt", contexts),
            (".github/workflows/ci.yml", wf),
            (".cargo/config.toml", "[alias]\nt = \"test --workspace\"\n"),
            (".github/actions/cond/action.yml", "runs:\n  using: composite\n  steps:\n    - run: cargo test -p a\n      shell: bash\n      if: steps.x.outputs.go\n"),
            (".github/actions/here/action.yml", "runs:\n  using: composite\n  steps:\n    - run: cargo test\n      shell: bash\n"),
            (".github/actions/t/action.yml", "runs:\n  using: composite\n  steps:\n    - run: cargo test -p b\n      shell: bash\n"),
        ],
    );
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "x"]);
    sieve(&d, &["check-workflows", "--config", "sieve.toml"])
}

// rivet: verifies REQ-046
// rivet: verifies REQ-028
#[test]
fn check_workflows_compares_with_what_the_job_reads() {
    let t = "cargo test -p a";
    let build = "cargo test -p b";
    let one = "[\"a\"]";
    let mut bad = vec![];
    let mut want = |name: &str, o: Output, code: i32, say: &str| {
        if o.status.code() != Some(code) || !text(&o).contains(say) {
            bad.push(format!(
                "{name}: exit {:?}, wanted {code} {say}",
                o.status.code()
            ));
        }
    };
    want("control", check("control", WF, "Build\n", one), 0, "");
    // the map allows b, but the job reads only a
    let wf = WF.replace(t, build);
    want(
        "map-wider",
        check("map-wider", &wf, "Build\n", "[\"a\", \"b\"]"),
        1,
        "cross-class-build",
    );
    for (name, run) in [
        ("d-expr", "cargo test ${{ matrix.args }}"),
        ("d-var", "cargo test $ARGS"),
        ("d-more-args", "cargo test -p a $ARGS"),
        ("d-more-expr", "cargo test -p a ${{ matrix.args }}"),
        ("d-install", "cargo install --path b"),
        ("d-var", "$CARGO test -p b"),
        ("d-var-default", "${CARGO:-cargo} test -p b"),
        ("d-var-any", "c=cargo; $c test -p b"),
        ("d-expr", "${{ matrix.cmd }}"),
        ("d-exe", "cargo.exe test -p b"),
        (
            "d-config",
            "cargo --config 'patch.crates-io.x.path=\"b\"' test -p a",
        ),
        ("d-alias", "cargo t -p a"),
        ("d-alias-flag", "cargo --locked t -p a"),
        ("d-assign", "X=1 $c test -p b"),
        ("d-then", "if true; then $c test -p b; fi"),
        ("d-case", "cd a; case $X in y) cd ../b;; esac; cargo test"),
        ("d-wasm-pack", "wasm-pack test --node b"),
        ("d-rustc", "rustc --test b/src/lib.rs"),
        ("d-quoted-cd", "cd a; bash -c 'cd ../b && cargo test'"),
        ("d-if-cd", "cd a; if cd ../b; then cargo test; fi"),
        (
            "d-loop-cd",
            "cd a; for i in 1 2; do cargo test; cd ../b; done",
        ),
        ("d-env-c", "cd a; env -C ../b cargo test"),
        ("d-features", "cargo test --features 'a #' -p b"),
        ("d-joined-flags", "cargo test -vp b"),
        ("d-redirect", "cargo test 2>&1 -p b"),
        ("d-quoted", "\"cargo\" test -p b"),
        ("d-nextest-bin", "cargo-nextest run -p b"),
        ("d-cross", "cross test -p b"),
        ("d-workspace", "cargo test --workspace"),
        ("d-paren-text", "cd b; echo \")\"; cargo test"),
        ("d-paren-smile", "cd b; echo :\\); cargo test"),
    ] {
        let o = check(
            name,
            &WF.replace(
                &format!("run: {t}"),
                &format!("run: '{}'", run.replace('\'', "''")),
            ),
            "Build\n",
            one,
        );
        want(name, o, 1, "cross-class");
    }
    // ordinary commands that build nothing else
    for (name, run) in [
        ("ok-tool", "cargo install cargo-audit --locked"),
        ("ok-binstall", "cargo binstall -y cargo-nextest"),
        ("ok-clean", "cargo clean"),
        ("ok-comment", "cargo test -p a # not cargo test -p b"),
        ("ok-features", "cargo test -p a --features \"x y\""),
        (
            "ok-partition",
            "cargo nextest run -p a --partition count:1/2",
        ),
        ("ok-miri", "cargo miri test -p a"),
        ("ok-rustc", "rustc -vV; cargo test -p a"),
        (
            "ok-wait",
            "until curl -s x; do sleep 1; done; cd a; cargo test",
        ),
        (
            "ok-cond",
            "[[ \"$A\" == x && \"$B\" == y ]] && cargo test -p a",
        ),
        ("ok-sudo", "$SUDO apt-get install -y gcc; cargo test -p a"),
        (
            "ok-rustc-toolchain",
            "rustc +nightly --version; cargo test -p a",
        ),
        ("ok-loop", "for i in 1 2; do (cd a && cargo test); done"),
    ] {
        let wf = WF.replace(
            &format!("run: {t}"),
            &format!("run: '{}'", run.replace('\'', "''")),
        );
        want(name, check(name, &wf, "Build\n", one), 0, "");
    }
    // a step that ends early on what the classifier wrote, or on another value
    let step = "- run: cargo test -p a\n";
    for (name, new, say) in [
        ("b-reads", "- run: test \"${{ needs.classify.outputs.a }}\" = true || exit 0\n", "step-reads-output"),
        ("b-reads-env", "- run: test $A = true || exit 0\n        env: {A: \"${{ needs.classify.outputs.a }}\"}\n", "step-reads-output"),
        ("b-files", "- run: cargo test -p a\n        if: hashFiles('go.txt') != ''\n", "step-if-output"),
        ("b-vars", "- run: cargo test -p a\n        if: vars.GO\n", "step-if-output"),
        ("b-label", "- run: cargo test -p a\n        if: contains(github.event.pull_request.labels.*.name, 'go')\n", "step-if-output"),
        ("d-action", "- uses: ./.github/actions/t\n", "cross-class-build"),
        ("d-retry", "- uses: o/retry@v1\n        with: {command: cargo test -p b}\n", "cross-class-build"),
        ("b-action-if", "- uses: ./.github/actions/cond\n", "step-if-output"),
        ("b-star", "- run: cargo test -p a\n        if: contains(steps.*.outputs.go, 'true')\n", "step-if-output"),
        ("b-star-read", "- run: test \"${{ needs.*.outputs.a }}\" = true || exit 0\n", "step-reads-output"),
        ("b-shell-true", "- run: cargo test -p a\n        shell: true {0}\n", "step-shell"),
        ("b-shell-dry", "- run: cargo test -p a\n        shell: bash -en {0}\n", "step-shell"),
        ("b-shell-on", "- run: cargo test -p a\n        shell: bash {0}\n", "step-shell"),
        ("d-action-gone", "- uses: ./.github/actions/gone\n", "cross-class-not-literal"),
        ("b-label-index", "- run: cargo test -p a\n        if: contains(toJSON(github.event.pull_request['labels']), 'go')\n", "step-if-output"),
        ("b-reads-index", "- run: test \"${{ needs['classify'].outputs['a'] }}\" = true || exit 0\n", "step-reads-output"),
    ] {
        want(name, check(name, &WF.replace(step, new), "Build\n", one), 1, say);
    }
    let guard = "- run: make guard\n";
    let o = check(
        "g-true",
        &WF.replace(guard, "- run: make guard || true\n"),
        "Build\n",
        one,
    );
    want("g-true", o, 1, "never-skip-ignored");
    let o = check(
        "g-none",
        &WF.replace(&format!("    steps:\n      {guard}"), "    steps: []\n"),
        "Build\n",
        one,
    );
    want("g-none", o, 1, "never-skip-no-steps");
    // the classifier must look at the pull request, not at another commit
    for (name, with, code) in [
        ("c-main", "ref: main", 1),
        (
            "c-base",
            "ref: \"${{ github.event.pull_request.base.sha }}\"",
            1,
        ),
        ("c-other", "repository: o/other", 1),
        (
            "c-head",
            "ref: \"${{ github.event.pull_request.head.sha }}\"",
            0,
        ),
        ("c-depth", "fetch-depth: 0", 0),
        ("c-dot", "ref: main, path: .", 1),
        ("c-vars", "ref: \"${{ vars.REF || github.sha }}\"", 1),
        (
            "c-own",
            "repository: \"${{ github.event.pull_request.head.repo.full_name }}\"",
            0,
        ),
    ] {
        let co = format!("- uses: actions/checkout@v5\n        with: {{{with}}}\n      - id: s\n");
        let wf = WF.replacen("- id: s\n", &co, 1);
        let say = if code == 1 { "classifier-wiring" } else { "" };
        want(name, check(name, &wf, "Build\n", one), code, say);
    }
    // the shell of the job wins over the one of the workflow
    let steps = &format!("    runs-on: u\n    steps:\n      {step}");
    let outer = "defaults: {run: {shell: \"bash {0}\"}}\n";
    let wf = format!(
        "{outer}{}",
        WF.replace(
            steps,
            &format!("    defaults: {{run: {{shell: bash}}}}\n{steps}")
        )
    );
    let o = check("ok-job-shell", &wf, "Build\n", one);
    assert!(!text(&o).contains("step-shell"), "{}", text(&o));
    // a gated job that is not on the map, a called workflow, a large matrix
    let gate = &WF[WF.find("    if: ${{ !can").unwrap()
        ..WF.find("    runs-on: u\n    steps:\n      - run: cargo")
            .unwrap()];
    let extra = format!("{WF}  extra:\n    name: Extra\n    needs: classify\n{gate}    runs-on: u\n    steps:\n      - run: cargo test -p b\n");
    want(
        "d-unmapped",
        check("d-unmapped", &extra, "Build\n", one),
        1,
        "cross-class-build",
    );
    let steps = &format!("    runs-on: u\n    steps:\n      {step}");
    let wf = WF.replace(steps, "    uses: ./.github/workflows/r.yml\n");
    want(
        "d-called",
        check("d-called", &wf, "Build\n", one),
        1,
        "cross-class-not-literal",
    );
    let axis = (0..17).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    let wf = WF.replace(
        steps,
        &format!("    strategy: {{matrix: {{x: [{axis}], y: [{axis}]}}}}\n{steps}"),
    );
    want(
        "big-matrix",
        check("big-matrix", &wf, "Build\n", one),
        1,
        "256 rows",
    );
    // more than sieve reads in reasonable time
    let many = format!("- run: '{}'\n", "cargo ".repeat(12000));
    want(
        "big",
        check("big", &WF.replace(step, &many), "Build\n", one),
        1,
        "64 KiB",
    );
    let cargos = "cargo ".repeat(12000);
    for (name, with) in [
        (
            "big-with",
            format!("- uses: o/x@v1\n        with: {{text: '{cargos}'}}\n"),
        ),
        (
            "many",
            format!("- run: 'echo \"{}\"'\n", "cargo test -p a; ".repeat(300)),
        ),
    ] {
        want(
            name,
            check(name, &WF.replace(step, &with), "Build\n", one),
            1,
            "a script of more than",
        );
    }
    // the job's own env and default directory
    let job = "    name: Build\n";
    let env = format!("{job}    env: {{A: \"${{{{ needs.classify.outputs.a }}}}\"}}\n");
    let o = check("b-job-env", &WF.replace(job, &env), "Build\n", one);
    want("b-job-env", o, 1, "step-reads-output");
    let wd = format!("{job}    defaults: {{run: {{working-directory: a}}}}\n");
    let wf = WF
        .replace(job, &wd)
        .replace(step, "- uses: ./.github/actions/here\n");
    want(
        "d-action-here",
        check("d-action-here", &wf, "Build\n", one),
        1,
        "cross-class-build",
    );
    // a constant condition is said, not refused
    let o = check(
        "if-false",
        &WF.replace(step, "- run: cargo test -p a\n        if: false\n"),
        "Build\n",
        one,
    );
    want("if-false", o, 0, "never runs");
    // correct setups that an earlier state of v0.6.0 refused
    for (name, from, to, ctx) in [
        (
            "ok-not-release",
            "pull_request:\n",
            "pull_request: {branches: [main, '!release/**']}\n",
            "Build\n",
        ),
        (
            "ok-shell-e",
            "- id: s\n",
            "- id: s\n        shell: bash -e {0}\n",
            "Build\n",
        ),
        (
            "ok-shell-full",
            "- id: s\n",
            "- id: s\n        shell: bash --noprofile --norc -eo pipefail {0}\n",
            "Build\n",
        ),
        (
            "ok-workspace-dir",
            "- id: s\n",
            "- id: s\n        working-directory: ${{ github.workspace }}\n",
            "Build\n",
        ),
        (
            "ok-bool-row",
            "    needs: classify\n",
            "    needs: classify\n    strategy: {matrix: {o: [true]}}\n",
            "Build (true)\n",
        ),
    ] {
        want(
            name,
            check(name, &WF.replacen(from, to, 1), ctx, one),
            0,
            "",
        );
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

// rivet: verifies REQ-019
// rivet: verifies REQ-046
#[test]
fn observe_refuses_a_part_of_the_job_list() {
    let d = dir(
        "observe-page",
        &[
            ("sieve.toml", "[class.a]\nhand = [\"a/\"]\n[workflows.job_outputs]\nBuild = [\"a\"]\nTest = [\"a\"]\n"),
            ("v.json", r#"{"schema": "sieve.classify.v1", "run_all": false, "classes": {"a": false}}"#),
            ("page.json", r#"{"total_count": 2, "jobs": [{"name": "Build", "conclusion": "success"}]}"#),
            ("all.json", r#"{"total_count": 1, "jobs": [{"name": "Build", "conclusion": "success"}]}"#),
        ],
    );
    let run = |f: &str| {
        sieve(
            &d,
            &[
                "observe",
                "--config",
                "sieve.toml",
                "--verdict",
                "v.json",
                "--results",
                f,
            ],
        )
    };
    let o = run("page.json");
    assert_eq!(o.status.code(), Some(3), "{}", text(&o));
    // a gated job the results do not name is said, not passed over
    let o = run("all.json");
    assert_eq!(o.status.code(), Some(3), "{}", text(&o));
    assert!(text(&o).contains("no result for Test"), "{}", text(&o));
    // (the entries for Build and Test, total_count, exit code)
    let ok = r#"{"id": 1, "name": "Test", "conclusion": "success"}"#;
    for (rows, total, code) in [
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build", "conclusion": "success"}}"#),
            "2",
            0,
        ),
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build", "conclusion": "FAILURE"}}"#),
            "2",
            1,
        ),
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build", "conclusion": "startup_failure"}}"#),
            "2",
            1,
        ),
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build", "conclusion": "a new word"}}"#),
            "2",
            1,
        ),
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build", "conclusion": "cancelled"}}"#),
            "2",
            0,
        ),
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build", "state": "failure"}}"#),
            "2",
            3,
        ),
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build x64", "conclusion": "failure"}}"#),
            "2",
            3,
        ),
        (format!("{ok}, {ok}"), "2", 3),
        (
            format!(r#"{ok}, {{"id": 2, "name": "Build", "conclusion": "success"}}"#),
            r#""2""#,
            3,
        ),
        (
            r#"{"name": "Test", "conclusion": null}, {"name": "Build", "conclusion": null}"#.into(),
            "2",
            3,
        ),
        (format!(r#"{ok}, {{"jobs": []}}"#), "2", 3),
    ] {
        let all = format!(r#"{{"total_count": {total}, "jobs": [{rows}]}}"#);
        fs::write(d.join("j.json"), &all).unwrap();
        let o = run("j.json");
        assert_eq!(o.status.code(), Some(code), "{all}: {}", text(&o));
    }
}

// rivet: verifies REQ-013
// rivet: verifies REQ-046
#[cfg(unix)]
#[test]
fn equivalence_refuses_a_class_nobody_compared() {
    let d = dir(
        "equivalence-part",
        &[("sieve.toml", B), ("b/Cargo.toml", PKG), ("b/x", "1")],
    );
    git(&d, &["init", "-q"]);
    for n in ["1", "2"] {
        fs::write(d.join("b/x"), n).unwrap();
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-q", "--allow-empty", "-m", n]);
    }
    let old = d.join("old.sh");
    for (say, code) in [
        ("a=false", 3),
        ("a=false\\nB=true", 3),
        ("a=false\\nb=false", 0),
    ] {
        fs::write(
            &old,
            format!("#!/bin/sh\nprintf '{say}\\n' >> \"$GITHUB_OUTPUT\"\n"),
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
        assert_eq!(o.status.code(), Some(code), "{say}: {}", text(&o));
    }
    // it answers for `b` on one of two commits
    fs::write(d.join("b/y"), "3").unwrap();
    git(&d, &["add", "b"]);
    git(&d, &["commit", "-qm", "3"]);
    fs::write(&old, "#!/bin/sh\necho a=false >> \"$GITHUB_OUTPUT\"\nif grep -q b/x \"$GATE_PROBE_FILES\"; then echo b=true >> \"$GITHUB_OUTPUT\"; fi\n").unwrap();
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
            "2",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    let run = |cfg: &str, commits: &str, more: &[&str]| {
        fs::write(d.join("sieve.toml"), cfg).unwrap();
        let mut a = vec!["equivalence", "--config", "sieve.toml", "--ref", "HEAD"];
        a.extend(["--old", old.to_str().unwrap(), "--commits", commits]);
        a.extend(more);
        sieve(&d, &a)
    };
    fs::write(
        &old,
        "#!/bin/sh\nprintf 'a=false\\nb=true\\ncode=true\\n' >> \"$GITHUB_OUTPUT\"\n",
    )
    .unwrap();
    let o = run(B, "2", &[]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert!(
        text(&o).contains("selected [\"a\"] for none"),
        "{}",
        text(&o)
    );
    // sieve could not judge, so nothing was compared
    let o = run(&B.replace("b/Cargo.toml", "gone/Cargo.toml"), "2", &[]);
    assert_eq!(o.status.code(), Some(3), "{}", text(&o));
    // an output the detector does not print
    let o = run(B, "2", &["--map", "code=b"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let o = run(B, "2", &["--map", "code=b", "--map", "coed=b"]);
    assert_eq!(o.status.code(), Some(3), "{}", text(&o));
    assert!(text(&o).contains("no output coed"), "{}", text(&o));
    // a part of the history
    let o = run(B, "40", &[]);
    assert!(text(&o).contains("fewer than the 40"), "{}", text(&o));
    let tip = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&d)
        .output()
        .unwrap();
    fs::write(d.join(".git/shallow"), tip.stdout).unwrap();
    let o = run(B, "40", &[]);
    assert_eq!(o.status.code(), Some(3), "{}", text(&o));
}

/// `b` compiles or reads the changed file although its `not_read` lists the folder.
// rivet: verifies REQ-045
#[test]
fn inputs_the_fifth_reader_found() {
    const L: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\", \"docs/\", \".gitignore\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\", \"docs/\"]\n";
    let patch = "[patch.crates-io]\na = { path = \"a\" }\n";
    let inc = "const X: &str = include_str!(\"../../docs/x.txt\");";
    let watch = |p: &str| format!("fn main() {{ println!(\"cargo:rerun-if-changed={p}\"); }}");
    let (top, up, hole) = (watch(".."), watch("../docs/.."), watch("{}/../docs"));
    let old = PKG.replace("[package]", "[project]");
    let two = PKG.replace("name", "build = [\"b1.rs\", \"b2.rs\"]\nname");
    let reads = "fn main() { std::fs::read(\"../docs/x.txt\"); }";
    let c = "#include \"../../../docs/h.h\"\n";
    for (name, changed, want, files) in [
        ("none", "docs/x.txt", false, vec![]),
        (
            "inc-str",
            "a/src/lib.rs",
            true,
            vec![
                (".cargo/config.toml", "include = \"extra.toml\""),
                (".cargo/extra.toml", patch),
            ],
        ),
        (
            "inc-list",
            "a/src/lib.rs",
            true,
            vec![
                (".cargo/config.toml", "include = [\"../cfg/one.toml\"]"),
                ("cfg/one.toml", "include = [{ path = \"two.toml\" }]"),
                ("cfg/two.toml", patch),
            ],
        ),
        (
            "inc-out",
            "docs/x.txt",
            true,
            vec![(".cargo/config.toml", "include = [\"../../../x.toml\"]")],
        ),
        (
            "inc-later",
            "docs/c.toml",
            true,
            vec![(
                ".cargo/config.toml",
                "include = [{ path = \"../docs/c.toml\", optional = true }]",
            )],
        ),
        (
            "watch-top",
            "docs/x.txt",
            true,
            vec![("b/build.rs", &top[..])],
        ),
        (
            "watch-up",
            "docs/x.txt",
            true,
            vec![("b/build.rs", &up[..])],
        ),
        (
            "watch-hole",
            "docs/x.txt",
            true,
            vec![("b/build.rs", &hole[..])],
        ),
        (
            "two-build",
            "docs/x.txt",
            true,
            vec![
                ("b/Cargo.toml", &two[..]),
                ("b/b1.rs", "fn main() {}"),
                ("b/b2.rs", reads),
            ],
        ),
        (
            "target-dir",
            "docs/h.h",
            true,
            vec![("b/csrc/target/x.c", c), ("docs/h.h", "")],
        ),
        (
            "tagged-dir",
            "docs/h.h",
            true,
            vec![
                ("b/csrc/target/x.c", c),
                ("b/csrc/target/CACHEDIR.TAG", ""),
                ("docs/h.h", ""),
            ],
        ),        ("arg", "docs/x.txt", true, vec![("b/build.rs", "fn main() { println!(\"cargo:rerun-if-changed={}\", \"..\"); }")]),
        ("newline", "docs/x.txt", true, vec![("b/build.rs", "fn main() { print!(\"cargo:rerun-if-changed=../docs/x.txt\\n\"); }")]),
        ("two-lines", "docs/x.txt", true, vec![("b/build.rs", "fn main() { println!(\"cargo:rerun-if-changed=build.rs\\ncargo:rerun-if-changed=../docs/x.txt\"); }")]),
        ("root-hole", "docs/x.txt", true, vec![("b/build.rs", "fn main() { let root = 1; println!(\"cargo:rerun-if-changed={root}/docs/x.txt\"); }")]),
        ("blank", "docs/a b.txt", true, vec![("docs/a b.txt", ""), ("b/build.rs", "fn main() { println!(\"cargo:rerun-if-changed=../docs/a b.txt\"); }")]),
        ("from-src", "docs/x.txt", true, vec![("b/src/lib.rs", "p::grammar!(\"../../docs/x.txt\");")]),

        (
            "project",
            "docs/x.txt",
            true,
            vec![("b/Cargo.toml", &old[..]), ("b/src/lib.rs", inc)],
        ),
        (
            "case-file",
            "docs/x.txt",
            true,
            vec![(
                "b/src/lib.rs",
                "const X: &str = include_str!(\"../../Docs/X.txt\");",
            )],
        ),
        (
            "case-dir",
            "docs/x.txt",
            true,
            vec![(
                "b/build.rs",
                "fn main() { std::fs::read_dir(\"../DOCS\"); }",
            )],
        ),
        (
            "workspace",
            "docs/WORKSPACE.bzlmod",
            true,
            vec![("docs/WORKSPACE.bzlmod", "")],
        ),
        ("module", "docs/MODULE.bazel.x", true, vec![]),
        (
            "licence",
            "docs/LICENSE.txt",
            true,
            vec![("a/run.sh", "cat LICENSE.txt")],
        ),
    ] {
        let mut all = vec![
            ("sieve.toml", L),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            ("a/src/lib.rs", ""),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", ""),
            ("docs/x.txt", "x"),
        ];
        all.extend(files);
        let d = dir(&format!("five-{name}"), &all);
        git(&d, &["init", "-q"]);
        git(&d, &["add", "-Af"]);
        let o = sieve(
            &d,
            &["classify", "--config", "sieve.toml", "--paths", changed],
        );
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["report"]["classes"]["b"], want, "{name}: {}", text(&o));
    }
}

/// What a job reads is gone: the graph of the head has nothing to follow.
// rivet: verifies REQ-048
#[test]
fn a_deleted_or_renamed_input_selects_the_class() {
    const L: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\", \"docs/\", \"inc/\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\", \"docs/\", \"inc/\"]\n[class.c]\nhand = [\"c/\"]\nnot_read = [\"a/\", \"b/\", \"docs/\", \"inc/\"]\n[inert]\nprefixes = [\"notes/\"]\n";
    let walk = "#[test] fn t() { std::fs::read_dir(\"../docs\"); }";
    let chain = "#[test] fn t() { let p = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"..\").join(\"docs\").join(\"x.txt\"); }";
    let watch = "fn main() { println!(\"cargo:rerun-if-changed=../docs\"); }";
    let c = "#include \"../../inc/h.h\"\n";
    let case = "const X: &str = include_str!(\"../../Docs/x.txt\");";
    for (name, file, text, gone, b) in [
        ("walk", "b/tests/t.rs", walk, "docs/x.txt", true),
        ("chain", "b/tests/t.rs", chain, "docs/x.txt", true),
        ("watch", "b/build.rs", watch, "docs/x.txt", true),
        ("header", "b/csrc/x.c", c, "inc/h.h", true),
        ("case", "b/src/lib.rs", case, "docs/x.txt", true),
        ("nothing", "b/src/lib.rs", "", "docs/x.txt", true),
        ("inert", "b/src/lib.rs", "", "notes/n.txt", false),
    ] {
        for renamed in [false, true] {
            let mut files = vec![
                ("sieve.toml", L),
                ("a/x", ""),
                ("b/Cargo.toml", PKG),
                ("b/src/lib.rs", ""),
                ("docs/x.txt", "x"),
                ("inc/h.h", ""),
                ("notes/n.txt", "n"),
            ];
            files.push((file, text));
            let d = dir(&format!("gone-{name}-{renamed}"), &files);
            git(&d, &["init", "-q"]);
            git(&d, &["add", "-Af"]);
            git(&d, &["commit", "-qm", "x"]);
            if renamed {
                git(&d, &["mv", gone, "a/new"]);
            } else {
                git(&d, &["rm", "-q", gone]);
            }
            git(&d, &["commit", "-qm", "gone"]);
            let e = [
                "--event",
                "pull_request",
                "--base",
                "HEAD~1",
                "--head",
                "HEAD",
            ];
            let mut args = vec!["classify", "--config", "sieve.toml", "--explain"];
            args.extend(e);
            let o = sieve(&d, &args);
            let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
            assert_eq!(
                v["report"]["classes"]["b"],
                b,
                "{name} {renamed}: {}",
                said(&o)
            );
            // no build graph that could have missed it, only its own lists
            assert_eq!(
                v["report"]["classes"]["c"],
                false,
                "{name} {renamed}: {}",
                said(&o)
            );
        }
    }
}

/// The conditions of docs/reference.md, "When a class is skipped", checked
/// here from the config and `sieve graph` alone.
// rivet: verifies REQ-047
// rivet: verifies REQ-048
#[test]
fn every_skip_meets_the_listed_conditions() {
    const L: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\", \"docs/\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\", \"docs/\", \"n/\", \"notes/\"]\n[class.n]\ncargo = [\"n/Cargo.toml\"]\nnot_read = [\"a/\", \"b/\", \"docs/\"]\n[class.u]\ncargo = [\"u/Cargo.toml\"]\nnot_read = [\"a/\", \"b/\", \"docs/\", \"n/\"]\n[inert]\nprefixes = [\"notes/\"]\n";
    let not_read = |c: &str| match c {
        "a" => vec!["b/", "docs/"],
        "b" => vec!["a/", "docs/", "n/", "notes/"],
        "n" => vec!["a/", "b/", "docs/"],
        _ => vec!["a/", "b/", "docs/", "n/"],
    };
    let files = [
        ("sieve.toml", L),
        ("Cargo.lock", ""),
        (".github/workflows/ci.yml", ""),
        ("a/x", ""),
        ("a/y.md", ""),
        ("b/Cargo.toml", PKG),
        (
            "b/src/lib.rs",
            "const X: &str = include_str!(\"../../docs/read.txt\");",
        ),
        ("docs/read.txt", ""),
        ("docs/free.txt", ""),
        ("docs/\u{fc}.txt", ""),
        (
            "n/Cargo.toml",
            "[workspace]\n[package]\nname = \"n\"\nversion = \"0.1.0\"\n",
        ),
        ("n/Cargo.lock", ""),
        ("n/src/lib.rs", ""),
        (
            "u/Cargo.toml",
            "[package]\nname = \"u\"\nversion = \"0.1.0\"\n",
        ),
        ("u/src/lib.rs", "include!(env!(\"SOMEWHERE\"));"),
        ("notes/n", ""),
        ("top", ""),
    ];
    let d = dir("conditions", &files);
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-Af"]);
    let mut paths: Vec<(&str, bool)> = files.iter().map(|f| (f.0, false)).collect();
    paths.extend(["docs/free.txt", "a/x", "n/Cargo.lock", "notes/n"].map(|p| (p, true)));
    let (mut skips, mut n) = (0, 0);
    let mut seen = std::collections::BTreeSet::new();
    for (i, one) in paths.iter().enumerate() {
        for two in &paths[i..] {
            let change = [one, two];
            for (p, gone) in change {
                if *gone {
                    let _ = fs::remove_file(d.join(p));
                }
            }
            git(&d, &["add", "-Af"]);
            fs::write(d.with_extension("paths"), format!("{}\n{}\n", one.0, two.0)).unwrap();
            let list = d.with_extension("paths");
            let o = sieve(
                &d,
                &[
                    "classify",
                    "--config",
                    "sieve.toml",
                    "--paths-file",
                    list.to_str().unwrap(),
                ],
            );
            let g = sieve(&d, &["graph", "--config", "sieve.toml"]);
            for (p, _) in change {
                let text = files.iter().find(|f| f.0 == *p).unwrap().1;
                fs::write(d.join(p), text).unwrap();
            }
            n += 1;
            let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
            let g: serde_json::Value = serde_json::from_slice(&g.stdout).unwrap_or_default();
            for (c, on) in v["report"]["classes"].as_object().unwrap() {
                if on == true {
                    continue;
                }
                skips += 1;
                seen.insert(c.clone());
                let why = format!("{c} skipped for {change:?}");
                let claims = g["classes"][c].to_string();
                assert!(c != "u", "{why}: an input is unresolved");
                for (p, gone) in change {
                    let free =
                        ["sieve.toml", "Cargo.lock"].contains(p) || p.starts_with(".github/");
                    assert!(!free, "{why}: {p} runs everything");
                    let inert = p.starts_with("notes/");
                    assert!(
                        inert || not_read(c).iter().any(|e| p.starts_with(e)),
                        "{why}: {p} is not listed"
                    );
                    let mut above: Vec<String> = p
                        .match_indices('/')
                        .map(|(i, _)| format!("\"{}\"", &p[..=i]))
                        .collect();
                    above.push(format!("\"{p}\""));
                    assert!(claims.contains("Cargo.toml") || c == "a", "{why}: no graph");
                    assert!(
                        !above.iter().any(|x| claims.contains(x.as_str())),
                        "{why}: {p} is claimed: {claims}"
                    );
                    assert!(
                        inert || c == "a" || (!gone && p.is_ascii()),
                        "{why}: {p} is gone or not ASCII"
                    );
                }
            }
        }
    }
    // the list allows skips at all, for each class but the unresolved one
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        ["a", "b", "n"],
        "{skips} skips in {n} changes"
    );
}

/// The names of a repository as Linux sees them: the job may run on macOS,
/// where `Docs/x` opens `docs/x`.
// rivet: verifies REQ-045
#[test]
fn another_case_counts_where_the_disk_tells_names_apart() {
    const L: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\", \"docs/\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\", \"docs/\"]\n";
    for (name, file, text, changed) in [
        (
            "folder",
            "b/tests/t.rs",
            "fn t() { std::fs::read_dir(\"../Docs\"); }",
            "docs/x.txt",
        ),
        (
            "format",
            "b/tests/t.rs",
            "fn t() { let n = 1; format!(\"../Docs/{n}.txt\"); }",
            "docs/x.txt",
        ),
        (
            "watch",
            "b/build.rs",
            "fn main() { println!(\"cargo:rerun-if-changed=../Docs\"); }",
            "docs/x.txt",
        ),
        (
            "header",
            "b/csrc/x.c",
            "#include \"../../Docs/H.h\"\n",
            "docs/h.h",
        ),
        (
            "inner",
            "b/src/lib.rs",
            "#[path = \"../../Docs/M.rs\"] mod m;",
            "docs/y.txt",
        ),
        ("sharp", "b/src/lib.rs", "", "docs/ma\u{df}e.txt"),
    ] {
        let d = dir(
            &format!("case-{name}"),
            &[
                ("sieve.toml", L),
                ("a/x", ""),
                ("b/Cargo.toml", PKG),
                ("b/src/lib.rs", ""),
                (file, text),
                ("docs/x.txt", ""),
                ("docs/y.txt", ""),
                ("docs/h.h", ""),
                ("docs/ma\u{df}e.txt", ""),
                ("docs/m.rs", "const Y: &str = include_str!(\"y.txt\");"),
            ],
        );
        let o = sieve(
            &d,
            &["classify", "--config", "sieve.toml", "--paths", changed],
        );
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["report"]["classes"]["b"], true, "{name}: {}", said(&o));
        assert_eq!(v["report"]["classes"]["a"], false, "{name}: {}", said(&o));
    }
}

/// A limit that is reached runs everything.
// rivet: verifies REQ-048
#[test]
fn a_walk_without_time_left_runs_everything() {
    let d = dir(
        "late",
        &[
            ("sieve.toml", B),
            ("a/unrelated.txt", ""),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", ""),
        ],
    );
    for (fault, all) in [("", false), ("late", true)] {
        let o = Command::new(BIN)
            .args([
                "classify",
                "--config",
                "sieve.toml",
                "--paths",
                "a/unrelated.txt",
            ])
            .env("SIEVE_FAULT", fault)
            .current_dir(&d)
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["report"]["run_all"], all, "{fault}: {}", said(&o));
        assert_eq!(v["report"]["classes"]["b"], all, "{fault}: {}", said(&o));
    }
}

// rivet: verifies REQ-045
#[test]
fn a_bazel_snapshot_holds_plain_paths_and_a_fingerprint() {
    let sha = |parts: &[&str]| {
        let mut h = sha2::Sha256::new();
        parts.iter().for_each(|p| h.update(p.as_bytes()));
        h.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let good = sha(&["z/BUILD.bazel", "\0", "x", "\0"]);
    let none = sha(&[]);
    let gone = sha(&["gone", "\0", "<missing>", "\0"]);
    let cfg = "[class.a]\nhand = [\"a/\"]\n[class.z]\nnot_read = [\"a/\", \"docs/\"]\nbazel_snapshot = { file = \"snap.json\", key = \"z\" }\n";
    let z = "\"z/x\"";
    for (files, fp_files, fp, runs) in [
        (z.to_string(), "[\"z/BUILD.bazel\"]", &good, false),
        (
            format!("{z}, \"//docs:x.txt\""),
            "[\"z/BUILD.bazel\"]",
            &good,
            true,
        ),
        (
            format!("{z}, \"/usr/share/x\""),
            "[\"z/BUILD.bazel\"]",
            &good,
            true,
        ),
        (
            format!("{z}, \"./docs/x.txt\""),
            "[\"z/BUILD.bazel\"]",
            &good,
            true,
        ),
        (
            format!("{z}, {{\"path\": \"docs/x.txt\"}}"),
            "[\"z/BUILD.bazel\"]",
            &good,
            true,
        ),
        (z.to_string(), "[]", &none, true),
        (z.to_string(), "\"z/BUILD.bazel\"", &none, true),
        (z.to_string(), "[\"gone\"]", &gone, true),
    ] {
        let snap = format!("{{\"gates\": {{\"z\": {{\"files\": [{files}]}}}}, \"fingerprint_files\": {fp_files}, \"fingerprint\": \"{fp}\"}}");
        let d = dir(
            "snapshot",
            &[
                ("sieve.toml", cfg),
                ("snap.json", &snap),
                ("a/x", ""),
                ("z/x", ""),
                ("z/BUILD.bazel", "x"),
                ("docs/x.txt", ""),
            ],
        );
        let start = Instant::now();
        let o = sieve(
            &d,
            &["classify", "--config", "sieve.toml", "--paths", "a/x"],
        );
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(
            v["report"]["classes"]["z"],
            runs,
            "{files} {fp_files}: {}",
            said(&o)
        );
        assert!(
            start.elapsed().as_secs() < 5,
            "{files}: {:?}",
            start.elapsed()
        );
    }
}

/// One class per member of an ordinary workspace.
// rivet: verifies REQ-046
#[test]
fn check_graph_holds_for_a_workspace_with_a_class_per_member() {
    let toml = "[class.a]\ncargo = [\"a/Cargo.toml\"]\nnot_read = [\"b/\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\"]\n";
    let d = dir(
        "members",
        &[
            ("sieve.toml", toml),
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"2\"\nmembers = [\"a\", \"b\"]\n",
            ),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            ("a/src/lib.rs", ""),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", ""),
        ],
    );
    let run = || {
        sieve(
            &d,
            &[
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "cargo-metadata",
            ],
        )
    };
    let o = run();
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    // a target of the member itself still has to be claimed
    let far = format!("{PKG}[[bin]]\nname = \"far\"\npath = \"../a/far.rs\"\n");
    fs::write(d.join("b/Cargo.toml"), far).unwrap();
    fs::write(d.join("a/far.rs"), "fn main() {}").unwrap();
    let o = run();
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
}

/// The verdict as a version before v0.6.0 wrote it, with its skips (REQ-051).
fn older(o: &Output) -> String {
    let mut v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    for k in ["run_all", "classes"] {
        v[k] = v["report"][k].clone();
    }
    assert!(v["classes"]
        .as_object()
        .unwrap()
        .values()
        .any(|c| c == false));
    v.to_string()
}

/// `ci / Build` can belong to an entry `ci` and to an entry `Build`.
// rivet: verifies REQ-046
#[test]
fn observe_looks_at_every_entry_a_job_can_belong_to() {
    let cfg = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\"]\n[class.b]\nhand = [\"b/\"]\nnot_read = [\"a/\"]\n[workflows.job_outputs]\nci = [\"a\"]\nBuild = [\"b\"]\n";
    let d = dir(
        "observe-parts",
        &[("sieve.toml", cfg), ("a/x", ""), ("b/x", "")],
    );
    let o = sieve(
        &d,
        &["classify", "--config", "sieve.toml", "--paths", "a/x"],
    );
    // v0.6.0 itself skips nothing, so there is nothing to miss
    fs::write(d.join("v.json"), &o.stdout).unwrap();
    fs::write(
        d.join("j.json"),
        r#"[{"name": "ci / Build", "conclusion": "failure"}]"#,
    )
    .unwrap();
    let args = "observe --config sieve.toml --verdict v.json --results j.json";
    let now = sieve(&d, &args.split(' ').collect::<Vec<_>>());
    assert_eq!(now.status.code(), Some(0), "{}", text(&now));
    fs::write(d.join("v.json"), older(&o)).unwrap();
    for (concl, code) in [("success", 0), ("failure", 1)] {
        let jobs = format!("[{{\"name\": \"ci / Build\", \"conclusion\": \"{concl}\"}}]");
        fs::write(d.join("j.json"), jobs).unwrap();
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
        assert_eq!(o.status.code(), Some(code), "{concl}: {}", text(&o));
    }
}

/// A script by its ending, or by a link to it, signs like any other.
// rivet: verifies REQ-039
#[cfg(unix)]
#[test]
fn review_reads_scripts_by_ending_and_through_links() {
    for (file, link, owner) in [
        ("docs/n.txt", None, false),
        ("tool.py", None, true),
        ("docs/n.txt", Some(("scripts/n.sh", "../docs/n.txt")), true),
        ("docs/n.txt", Some(("scripts", "docs")), true),
        ("docs/n.txt", Some(("other", "docs")), false),
    ] {
        let d = dir("review-scripts", &[(file, "echo hi\n"), ("z", "")]);
        if let Some((at, to)) = link {
            fs::create_dir_all(d.join(at).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, d.join(at)).unwrap();
        }
        git(&d, &["init", "-q"]);
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "x"]);
        fs::write(d.join(file), "echo hi\necho cosign\n").unwrap();
        git(&d, &["commit", "-qam", "y"]);
        let o = sieve(&d, &["review", "--base", "HEAD~1", "--format", "text"]);
        let want = if owner {
            "owner-review"
        } else {
            "merge-on-green"
        };
        assert!(text(&o).starts_with(want), "{file} {link:?}: {}", text(&o));
    }
}

// rivet: verifies REQ-045
#[test]
fn a_large_manifest_or_change_stays_cheap() {
    let many = |f: &dyn Fn(usize) -> String, n: usize| (0..n).map(f).collect::<String>();
    let root = "[workspace]\n[workspace.dependencies]\n".to_string()
        + &many(&|i| format!("d{i} = \"1\"\n"), 4000);
    let pkg = format!("{PKG}[dependencies]\n")
        + &many(&|i| format!("d{i} = {{ workspace = true }}\n"), 4000);
    let lits = many(
        &|i| format!("const A{i}: &str = \"../x/{i}.txt\";\n"),
        60_000,
    );
    let holes = many(
        &|i| format!("const A{i}: &str = \"../a/{{n}}/{i}\";\n"),
        4000,
    );
    let paths = many(&|i| format!("a/{i}\n"), 10_000);
    for (name, manifest, lib) in [
        ("ws", &pkg[..], ""),
        ("lits", PKG, &lits[..]),
        ("holes", PKG, &holes[..]),
    ] {
        let d = dir(
            &format!("cost-{name}"),
            &[
                ("sieve.toml", B),
                ("Cargo.toml", &root[..]),
                ("a/x", ""),
                ("b/Cargo.toml", manifest),
                ("b/src/lib.rs", lib),
                ("paths", &paths[..]),
            ],
        );
        let start = Instant::now();
        let o = sieve(
            &d,
            &[
                "classify",
                "--config",
                "sieve.toml",
                "--paths-file",
                "paths",
            ],
        );
        assert_eq!(
            o.status.code(),
            Some(0),
            "{name}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(
            start.elapsed().as_secs() < 15,
            "{name}: {:?}",
            start.elapsed()
        );
    }
}

/// What rustc names and sieve cannot place is said, and cargo has to answer.
// rivet: verifies REQ-045
#[cfg(unix)]
#[test]
fn check_graph_names_what_it_cannot_place() {
    let d = dir(
        "depinfo-five",
        &[
            ("sieve.toml", B),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", ""),
            ("a/x", ""),
            ("target/t", ""),
        ],
    );
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-Af"]);
    let link = d.with_file_name("depinfo-five-link");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(&d, &link).unwrap();
    let (r, l) = (d.canonicalize().unwrap(), link.display().to_string());
    let r = r.display();
    for (dep, code) in [
        (format!("{r}/b/src/lib.rs /usr/include/x.h"), 0),
        (format!("{r}/b/src/lib.rs {r}/target/untracked"), 0),
        (format!("{r}/b/src/lib.rs {r}/target/t"), 1),
        (format!("{r}/b/src/lib.rs {r}/b/.."), 1),
        (format!("{r}/b/src/lib.rs {l}/a/x"), 1),
        (format!("{r}/b/src/lib.rs src/../../a/x"), 1),
        ("b/src/lib.rs src/other.rs".into(), 1),
    ] {
        fs::write(d.join("b.d"), format!("x: {dep}\n")).unwrap();
        let o = sieve(
            &d,
            &[
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "depinfo",
                "--depinfo",
                "b=b.d",
            ],
        );
        assert_eq!(o.status.code(), Some(code), "{dep}: {}", text(&o));
    }
    fs::remove_file(&link).unwrap();
    let shim = d.join("shim");
    fs::create_dir(&shim).unwrap();
    for say in ["echo hello", ":", "echo '{\"packages\":[]}'"] {
        fs::write(shim.join("cargo"), format!("#!/bin/sh\n{say}\n")).unwrap();
        fs::set_permissions(shim.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();
        let o = Command::new(BIN)
            .args([
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "cargo-metadata",
            ])
            .env("PATH", format!("{}:/usr/bin:/bin", shim.display()))
            .current_dir(&d)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{say}: {}", text(&o));
    }
}

// rivet: verifies REQ-046
// rivet: verifies REQ-047
#[test]
fn small_forms_the_third_reader_found() {
    let files = [
        ("sieve.toml", LISTED),
        ("a/d.txt", ""),
        ("notes", ""),
        ("b/Cargo.toml", PKG),
        ("b/src/lib.rs", ""),
    ];
    let d = dir("third", &files);
    // a changed file whose name is a blank
    fs::write(d.join("paths"), " \nnotes\n").unwrap();
    let o = sieve(
        &d,
        &[
            "classify",
            "--config",
            "sieve.toml",
            "--paths-file",
            "paths",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(
        (&v["report"]["classes"]["a"], &v["report"]["classes"]["b"]),
        (&true.into(), &true.into()),
        "{v}"
    );
    // GitHub reads `A` and `a` as one output
    for name in ["A", "RUN_ALL"] {
        fs::write(
            d.join("two.toml"),
            format!("{LISTED}[class.{name}]\nhand = [\"a/\"]\n"),
        )
        .unwrap();
        let o = sieve(
            &d,
            &["classify", "--config", "two.toml", "--paths", "notes"],
        );
        assert_eq!(o.status.code(), Some(2), "{name}: {}", text(&o));
    }
    // a dep-info path with `..` names the real file
    let dep = format!("x: {}/b/../a/d.txt\n", d.canonicalize().unwrap().display());
    fs::write(d.join("x.d"), dep).unwrap();
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "x"]);
    let o = sieve(
        &d,
        &[
            "check-graph",
            "--config",
            "sieve.toml",
            "--control",
            "depinfo",
            "--depinfo",
            "b=x.d",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("a/d.txt"), "{}", text(&o));
    // the job of a called workflow
    let cfg = format!("{LISTED}[workflows.job_outputs]\nBuild = [\"b\"]\n");
    fs::write(d.join("sieve.toml"), cfg).unwrap();
    let o = sieve(
        &d,
        &["classify", "--config", "sieve.toml", "--paths", "a/d.txt"],
    );
    fs::write(d.join("v.json"), older(&o)).unwrap();
    for name in ["ci / Build", "Build / inner", "ci / Build (linux)"] {
        fs::write(
            d.join("jobs.json"),
            format!("[{{\"name\":\"{name}\",\"conclusion\":\"failure\"}}]"),
        )
        .unwrap();
        let o = sieve(
            &d,
            &[
                "observe",
                "--config",
                "sieve.toml",
                "--verdict",
                "v.json",
                "--results",
                "jobs.json",
            ],
        );
        assert_eq!(o.status.code(), Some(1), "{name}: {}", text(&o));
    }
    // cargo's error quotes the file it could not read
    #[cfg(unix)]
    {
        let outside = d
            .parent()
            .unwrap()
            .join(format!("outside-{}", std::process::id()));
        fs::write(&outside, "private-line = [\n").unwrap();
        std::os::unix::fs::symlink(&outside, d.join("rust-toolchain.toml")).unwrap();
        let o = sieve(
            &d,
            &[
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "cargo-metadata",
            ],
        );
        fs::remove_file(&outside).unwrap();
        assert_ne!(o.status.code(), Some(0), "{}", text(&o));
        assert!(!text(&o).contains("private-line"), "{}", text(&o));
        // the same through a manifest, where the link is not looked at first
        fs::remove_file(d.join("rust-toolchain.toml")).unwrap();
        fs::write(
            d.join("b/Cargo.toml"),
            format!("{PKG}[lib]\npath = 5 # private-line\n"),
        )
        .unwrap();
        let o = sieve(
            &d,
            &[
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "cargo-metadata",
            ],
        );
        assert!(
            text(&o).contains("cargo metadata b/Cargo.toml"),
            "{}",
            text(&o)
        );
        assert!(!text(&o).contains("private-line"), "{}", text(&o));
    }
}

#[cfg(unix)]
fn chmod(p: &Path, mode: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

const LISTED: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\"]\n[inert]\nfiles = [\"notes\"]\n";

// rivet: verifies REQ-047
#[test]
fn check_graph_refuses_a_not_read_entry_that_is_wrong_or_dead() {
    let read = "const X: &str = include_str!(\"../../a/d.txt\");";
    for (name, cfg, lib, code, say) in [
        ("nr-ok", LISTED.to_string(), "", 0, ""),
        ("nr-read", LISTED.to_string(), read, 1, "not-read-overlap"),
        (
            "nr-dead",
            LISTED.replace("[\"a/\"]\n[inert", "[\"a/\", \"gone/\"]\n[inert"),
            "",
            1,
            "not-read-matches-nothing",
        ),
    ] {
        let d = dir(
            name,
            &[
                ("sieve.toml", &cfg),
                ("a/d.txt", ""),
                ("notes", ""),
                ("b/Cargo.toml", PKG),
                ("b/src/lib.rs", lib),
            ],
        );
        git(&d, &["init", "-q"]);
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "x"]);
        let o = sieve(
            &d,
            &[
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "not-read",
            ],
        );
        assert_eq!(o.status.code(), Some(code), "{name}: {}", text(&o));
        assert!(text(&o).contains(say), "{name}: {}", text(&o));
    }
}

// rivet: verifies REQ-027
// rivet: verifies REQ-047
#[test]
fn a_nested_lock_runs_a_class_that_does_not_list_it() {
    let cfg = |list: &str| {
        format!("[class.n]\ncargo = [\"n/Cargo.toml\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [{list}]\n")
    };
    let ws = format!("{PKG}[workspace]\n");
    let d = dir(
        "nested-lock",
        &[
            ("sieve.toml", &cfg("")),
            ("n/Cargo.toml", &ws),
            ("n/Cargo.lock", "version = 4\n"),
            ("n/src/lib.rs", ""),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", ""),
        ],
    );
    assert_eq!(runs(&d, "n/Cargo.lock"), (true, false));
    fs::write(d.join("sieve.toml"), cfg("\"n/\"")).unwrap();
    assert_eq!(runs(&d, "n/Cargo.lock"), (false, false));
}

// rivet: verifies REQ-047
#[test]
fn a_workflow_edit_runs_everything() {
    let wf = ".github/workflows/x.yml";
    for value in ["true", "false", "\"unreviewed\""] {
        let cfg = format!("{B}[workflows]\nscope_leaf_edits = {value}\n");
        let d = dir(
            "scoped-off",
            &[
                ("sieve.toml", &cfg),
                ("b/Cargo.toml", PKG),
                ("b/src/lib.rs", ""),
                (
                    wf,
                    "on: push\njobs:\n  x:\n    runs-on: u\n    steps:\n      - run: echo 1\n",
                ),
            ],
        );
        git(&d, &["init", "-q"]);
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "base"]);
        let text_ = fs::read_to_string(d.join(wf))
            .unwrap()
            .replace("echo 1", "echo 2");
        fs::write(d.join(wf), text_).unwrap();
        git(&d, &["commit", "-qam", "edit"]);
        let o = sieve(
            &d,
            &[
                "classify",
                "--config",
                "sieve.toml",
                "--event",
                "pull_request",
                "--base",
                "HEAD~1",
            ],
        );
        if value.starts_with('"') {
            assert_eq!(o.status.code(), Some(2), "{}", said(&o));
            continue;
        }
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["report"]["run_all"], true, "{value}: {v}");
    }
}

// rivet: verifies REQ-047
#[test]
fn unread_warns_about_a_build_folder_in_use() {
    let d = outside(
        "unread-build",
        &[
            ("r/sieve.toml", LISTED),
            ("r/b/Cargo.toml", PKG),
            ("r/b/src/lib.rs", ""),
            ("used/x", "x"),
            ("home/empty", ""),
            (
                "home2/.cargo/config.toml",
                "[build]\ntarget-dir = \"../used\"\n",
            ),
            ("home2/used/x", "x"),
            ("conf2/.cargo/config.toml", "include = \"more.toml\"\n"),
            (
                "conf2/.cargo/more.toml",
                "[build]\ntarget-dir = \"../used\"\n",
            ),
            ("conf3/.cargo/config.toml", "[build]\nbuild-dir = \"out\"\n"),
            (
                "conf4/.cargo/config.toml",
                "[build]\nbuild-dir = \"out/{workspace-path-hash}\"\n",
            ),
            (
                "conf/.cargo/config.toml",
                "[build]\ntarget-dir = \"../used\"\n",
            ),
        ],
    );
    let r = d.join("r");
    git(&r, &["init", "-q"]);
    git(&r, &["add", "-A"]);
    git(&r, &["commit", "-qm", "x"]);
    fs::create_dir(d.join("none")).unwrap();
    let used = d.join("used");
    // (copy, variable, warned)
    for (copy, var, warned) in [
        ("c1", None, false),
        ("c2", Some(used.clone()), true),
        // empty or missing now, and full once the whole tree is built there
        ("c3", Some(d.join("none")), true),
        ("c4", Some(d.join("not-there")), true),
        ("c5", Some(PathBuf::from("target")), false),
        ("c6", Some(PathBuf::from("../used")), true),
        ("conf/c7", None, true),
        ("conf/c8", Some(PathBuf::from("target")), false),
        ("conf2/c1", None, true),
        ("conf3/c1", None, true),
        ("conf4/c1", None, false),
        // the copy's own folder b, which has files
        ("c9", Some(PathBuf::from("b")), false),
        ("home", None, true),
    ] {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sieve"));
        c.args(["unread", "--config", "sieve.toml", "--class", "b", "--copy"])
            .arg(d.join(if copy == "home" { "c10" } else { copy }))
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env(
                "CARGO_HOME",
                d.join(if copy == "home" {
                    "home2/.cargo"
                } else {
                    "home"
                }),
            )
            .current_dir(&r);
        if let Some(v) = &var {
            c.env("CARGO_TARGET_DIR", v);
        }
        let o = c.output().unwrap();
        assert_eq!(o.status.code(), Some(0), "{copy}: {}", text(&o));
        assert_eq!(text(&o).contains("WARNING"), warned, "{copy}: {}", text(&o));
    }
    // a config in the folder of the package
    fs::create_dir(r.join("b/.cargo")).unwrap();
    let set = |to: &str| {
        fs::write(
            r.join("b/.cargo/config.toml"),
            format!("[build]\ntarget-dir = \"{to}\"\n"),
        )
        .unwrap();
        git(&r, &["add", "-A"]);
        git(&r, &["commit", "-qm", "x"]);
    };
    for (i, (to, warned)) in [("out", false), ("../../../x", true)].iter().enumerate() {
        set(to);
        let mut c = Command::new(env!("CARGO_BIN_EXE_sieve"));
        c.args(["unread", "--config", "sieve.toml", "--class", "b", "--copy"])
            .arg(d.join(format!("own{i}")))
            .env_remove("CARGO_TARGET_DIR")
            .env("CARGO_HOME", d.join("home"))
            .current_dir(&r);
        let o = c.output().unwrap();
        assert_eq!(text(&o).contains("WARNING"), *warned, "{to}: {}", text(&o));
    }
    fs::remove_dir_all(d.parent().unwrap()).unwrap();
}

#[test]
fn unread_removes_only_what_a_job_leaves_out() {
    let d = outside(
        "unread",
        &[
            ("sieve.toml", LISTED),
            ("a/d.txt", "d"),
            ("notes", "n"),
            ("new.txt", "claimed by nobody"),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", ""),
        ],
    );
    git(&d, &["init", "-q"]);
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-qm", "x"]);
    let run = |args: &[&str]| {
        let mut all = vec!["unread", "--config", "sieve.toml"];
        all.extend(args);
        let o = sieve(&d, &all);
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stdout).to_string(),
        )
    };
    assert_eq!(run(&["--class", "b"]), (Some(0), "a/d.txt\nnotes\n".into()));
    // a job that reads both outputs is skipped only for what both leave out
    assert_eq!(
        run(&["--class", "a", "--class", "b"]),
        (Some(0), "notes\n".into())
    );
    assert_eq!(run(&[]).0, Some(2));
    assert_eq!(run(&["--class", "nobody"]).0, Some(2));
    // the copy is made by sieve, and nothing else loses a file
    let out = d
        .parent()
        .unwrap()
        .join(format!("unread-copy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out);
    let copy = |to: &Path| run(&["--class", "b", "--copy", to.to_str().unwrap()]).0;
    let whole = || {
        ["a/d.txt", "notes", "new.txt", "b/Cargo.toml"]
            .iter()
            .all(|f| d.join(f).exists())
    };
    // uncommitted work, staged or not
    fs::write(d.join("a/d.txt"), "changed").unwrap();
    assert_eq!(copy(&out), Some(3));
    git(&d, &["add", "-A"]);
    assert_eq!(copy(&out), Some(3));
    assert!(!out.exists() && whole());
    // only the index still has the change
    fs::write(d.join("a/d.txt"), "d").unwrap();
    assert_eq!(copy(&out), Some(3));
    git(&d, &["reset", "-q", "--hard"]);
    // the repository itself, a folder in it, a folder that exists, a link
    for to in [d.clone(), d.join("sub"), d.join("a/../sub"), d.join(".")] {
        assert_eq!(copy(&to), Some(3), "{to:?}");
    }
    fs::create_dir(&out).unwrap();
    assert_eq!(copy(&out), Some(3));
    fs::remove_dir(&out).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&d, &out).unwrap();
        assert_eq!(copy(&out), Some(3));
        assert_eq!(copy(&out.join("sub")), Some(3));
        fs::remove_file(&out).unwrap();
    }
    assert!(whole() && !d.join("sub").exists());
    #[cfg(unix)]
    {
        // no program the git settings name is started, and .git stays as it is
        let (tool, ran) = (d.join(".git/tool"), d.join(".git/ran"));
        fs::write(
            &tool,
            format!("#!/bin/sh\necho x >> '{}'\ncat\n", ran.display()),
        )
        .unwrap();
        chmod(&tool, 0o755);
        let tool = tool.to_str().unwrap();
        for key in [
            "core.fsmonitor",
            "filter.f.clean",
            "filter.f.smudge",
            "diff.external",
        ] {
            git(&d, &["config", key, tool]);
        }
        fs::create_dir_all(d.join(".git/info")).unwrap();
        fs::write(d.join(".git/info/attributes"), "* filter=f\n").unwrap();
        for h in ["post-index-change", "post-checkout"] {
            fs::create_dir_all(d.join(".git/hooks")).unwrap();
            fs::copy(tool, d.join(".git/hooks").join(h)).unwrap();
        }
        fs::write(d.join("notes"), "n").unwrap();
        git(&d, &["status"]);
        assert!(ran.exists(), "git itself starts the tool");
        fs::remove_file(&ran).unwrap();
        let index = fs::read(d.join(".git/index")).unwrap();
        assert_eq!(copy(&out), Some(0));
        assert!(!ran.exists(), "a tool of the git settings ran");
        assert!(
            index == fs::read(d.join(".git/index")).unwrap(),
            "the index changed"
        );
        assert!(!out.join(".git").exists());
        fs::remove_dir_all(&out).unwrap();
        fs::remove_file(d.join(".git/info/attributes")).unwrap();
        git(&d, &["config", "--unset", "core.fsmonitor"]);
        // links and programs stay what they are, also under odd names
        std::os::unix::fs::symlink("../b/Cargo.toml", d.join("c-link")).unwrap();
        fs::write(d.join("-r f\n"), [0xff, 0]).unwrap();
        chmod(&d.join("-r f\n"), 0o755);
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "odd"]);
        assert_eq!(copy(&out), Some(0));
        assert_eq!(
            fs::read_link(out.join("c-link")).unwrap(),
            Path::new("../b/Cargo.toml")
        );
        assert_eq!(fs::read(out.join("-r f\n")).unwrap(), [0xff, 0]);
        assert_eq!(
            fs::metadata(out.join("-r f\n"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        fs::remove_dir_all(&out).unwrap();
        // a changed byte that is not text, a changed mode, another index
        fs::write(d.join("-r f\n"), [0xfe, 0]).unwrap();
        assert_eq!(copy(&out), Some(3));
        fs::write(d.join("-r f\n"), [0xff, 0]).unwrap();
        chmod(&d.join("-r f\n"), 0o644);
        assert_eq!(copy(&out), Some(3));
        chmod(&d.join("-r f\n"), 0o755);
        // from a linked worktree into the main folder or its .git
        let w = d
            .parent()
            .unwrap()
            .join(format!("unread-wt-{}", std::process::id()));
        git(
            &d,
            &["worktree", "add", "-q", "--detach", w.to_str().unwrap()],
        );
        for to in [d.join("sub"), d.join(".git/sub")] {
            let o = sieve(
                &w,
                &[
                    "unread",
                    "--config",
                    "sieve.toml",
                    "--class",
                    "b",
                    "--copy",
                    to.to_str().unwrap(),
                ],
            );
            assert_eq!(o.status.code(), Some(3), "{to:?}: {}", text(&o));
            assert!(!to.exists());
        }
        git(&d, &["worktree", "remove", "--force", w.to_str().unwrap()]);
    }
    #[cfg(unix)]
    {
        // a link back to a file left out, one to another place, a damaged object
        for (to, code) in [(d.join("a/d.txt"), 3), (PathBuf::from("/dev/null"), 0)] {
            std::os::unix::fs::symlink(&to, d.join("away")).unwrap();
            git(&d, &["add", "-A"]);
            git(&d, &["commit", "-qm", "away"]);
            assert_eq!(copy(&out), Some(code), "{to:?}");
            fs::remove_dir_all(&out).unwrap();
            fs::remove_file(d.join("away")).unwrap();
        }
        fs::write(d.join("b/one"), "one").unwrap();
        fs::write(d.join("b/two"), "two").unwrap();
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "two"]);
        let object = |f: &str| {
            let o = Command::new("git")
                .args(["rev-parse", &format!("HEAD:{f}")])
                .current_dir(&d)
                .output()
                .unwrap();
            let id = String::from_utf8(o.stdout).unwrap().trim().to_string();
            d.join(".git/objects").join(&id[..2]).join(&id[2..])
        };
        let (one, two) = (object("b/one"), object("b/two"));
        let whole_one = fs::read(&one).unwrap();
        fs::remove_file(&one).unwrap();
        fs::copy(&two, &one).unwrap();
        fs::write(d.join("b/one"), "two").unwrap();
        assert_eq!(copy(&out), Some(3));
        fs::remove_file(&one).unwrap();
        fs::write(&one, whole_one).unwrap();
        fs::write(d.join("b/one"), "one").unwrap();
    }
    assert_eq!(copy(&out), Some(0));
    assert!(!out.join("a/d.txt").exists() && !out.join("notes").exists());
    assert!(out.join("new.txt").exists() && out.join("b/Cargo.toml").exists() && whole());
    fs::remove_dir_all(d.parent().unwrap()).unwrap();
}

// rivet: verifies REQ-039
#[test]
fn review_lets_a_picture_pass() {
    for (name, body, verdict) in [
        ("png", &b"\x89PNG\xff\xfe"[..], "merge-on-green"),
        ("latin1", &b"caf\xe9\n"[..], "merge-on-green"),
        ("script", &b"#!/bin/sh\ncosign \xe9\n"[..], "owner-review"),
    ] {
        let d = dir(&format!("review-{name}"), &[("README.md", "x")]);
        git(&d, &["init", "-q"]);
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "base"]);
        fs::write(d.join("z"), body).unwrap();
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-qm", "change"]);
        let o = sieve(&d, &["review", "--base", "HEAD~1", "--format", "json"]);
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["verdict"], verdict, "{name}: {v}");
    }
}

// rivet: verifies REQ-045
#[test]
fn a_small_input_stays_cheap() {
    let many = |s: &str, n: usize| s.repeat(n);
    let fmt = format!("fn t() {{ format!(\"../a/d/{}\"); }}", many("{n}/../", 7));
    let files: Vec<(String, &str)> = (0..10).map(|i| (format!("a/d/{i}"), "")).collect();
    for (name, src) in [
        ("format-up-down", fmt),
        ("mod-nest", many("mod a{", 8_000)),
        ("path-mod-nest", many("#[path=\"x\"]mod a{", 8_000)),
        ("path-run", many("#[path=\"x\"]", 20_000)),
        (
            "path-then-attrs",
            many("#[path=\"x\"]", 3_000) + &many("#[x]", 100_000),
        ),
    ] {
        let mut all = vec![
            ("sieve.toml", B),
            ("b/Cargo.toml", PKG),
            ("b/src/lib.rs", src.as_str()),
        ];
        all.extend(files.iter().map(|(p, t)| (p.as_str(), *t)));
        let d = dir(name, &all);
        let start = Instant::now();
        runs(&d, "a/unrelated.txt");
        assert!(
            start.elapsed().as_secs() < 15,
            "{name}: {:?}",
            start.elapsed()
        );
    }
    let lines = many("          cd a && cargo test -p a\n", 1_200);
    let wf = WF.replace("run: cargo test -p a", &format!("run: |\n{lines}"));
    let start = Instant::now();
    check("many-cd", &wf, "Build\n", "[\"a\"]");
    assert!(
        start.elapsed().as_secs() < 30,
        "many-cd: {:?}",
        start.elapsed()
    );
}

/// With a path list, which is for tests, the graph comes from the disk. What git
/// mode does is in tests/commits.rs.
#[cfg(unix)]
#[test]
fn a_path_list_on_an_incomplete_checkout_skips_nothing() {
    use std::os::unix::fs::symlink;
    const L: &str = "[class.a]\nhand = [\"a/\"]\nnot_read = [\"b/\", \"docs/\"]\n[class.b]\ncargo = [\"b/Cargo.toml\"]\nnot_read = [\"a/\", \"docs/\"]\n";
    let base = |name: &str, lib: &str| {
        let d = dir(
            name,
            &[
                ("sieve.toml", L),
                ("a/x", ""),
                ("b/Cargo.toml", PKG),
                ("b/src/lib.rs", lib),
                ("b/tests/t.rs", ""),
                ("docs/read.txt", "1"),
                ("docs/free.txt", "1"),
                ("docs/v1/r.txt", "1"),
                ("docs/v2/r.txt", "2"),
            ],
        );
        symlink("v1", d.join("docs/mid")).unwrap();
        symlink("mid", d.join("docs/cur")).unwrap();
        git(&d, &["init", "-q", "-b", "main"]);
        git(&d, &["add", "-Af"]);
        git(&d, &["commit", "-qm", "one"]);
        d
    };
    // whether b runs, and the reason
    let b = |d: &Path, args: &[&str]| {
        let mut all = vec!["classify", "--config", "sieve.toml"];
        all.extend(args);
        let o = sieve(d, &all);
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["compared"], "paths");
        assert!(said(&o).contains("a path list is for tests"));
        (v["report"]["classes"]["b"] == true, v["reason"].to_string())
    };
    let reads = "const X: &str = include_str!(\"../../docs/read.txt\");";
    let d = base("head-clean", reads);
    assert!(!b(&d, &["--paths", "docs/free.txt"]).0);
    fs::remove_file(d.join("b/src/lib.rs")).unwrap();
    for p in ["docs/free.txt", "docs/read.txt"] {
        let (on, why) = b(&d, &["--paths", p]);
        assert!(on && why.contains("incomplete checkout"), "{p}: {why}");
    }

    // `x ` is another file than `x`
    let d = base(
        "head-blank",
        "const X: &str = include_str!(\"../../docs/free.txt \");",
    );
    fs::write(d.join("docs/free.txt "), "").unwrap();
    git(&d, &["add", "-Af"]);
    let list = d.with_extension("list");
    for (text, runs) in [("docs/free.txt \n", true), ("docs/free.txt\r\n", false)] {
        fs::write(&list, text).unwrap();
        let on = b(&d, &["--paths-file", list.to_str().unwrap()]).0;
        assert_eq!(on, runs, "{text:?}");
    }

    // a folder that cannot be listed
    for mode in [0o000, 0o311] {
        let d = base("head-closed", "");
        fs::write(d.join("b/tests/t.rs"), reads).unwrap();
        let t = d.join("b/tests");
        fs::set_permissions(&t, fs::Permissions::from_mode(mode)).unwrap();
        let closed = fs::read_dir(&t).is_err(); // root can always read
        let on = b(&d, &["--paths", "docs/read.txt"]).0;
        fs::set_permissions(&t, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(on || !closed, "{mode:o}");
    }

    // a link above a file the class reads, the first or a later one of a chain
    for link in ["docs/cur", "docs/mid"] {
        let d = base(
            "head-link",
            "const X: &str = include_str!(\"../../docs/cur/r.txt\");",
        );
        assert!(!b(&d, &["--paths", "docs/free.txt"]).0);
        assert!(b(&d, &["--paths", link]).0, "{link}");
        let o = sieve(
            &d,
            &[
                "check-graph",
                "--config",
                "sieve.toml",
                "--control",
                "not-read",
            ],
        );
        assert_eq!(o.status.code(), Some(1), "{link}: {}", said(&o));
    }
}

/// An entry in a form that no changed path has would match nothing.
#[test]
fn a_list_entry_that_can_match_nothing_is_an_error() {
    for t in [
        "[run_all]\nprefixes = [\"./tools/\"]\n",
        "[run_all]\nprefixes = [\"/tools/\"]\n",
        "[run_all]\nfiles = [\"tools/\"]\n",
        "[run_all]\nbasenames = [\"tools/x\"]\n",
        "[run_all]\nbasenames = [\"free.*\"]\n",
        "[run_all]\nfiles = [\"docs/*\"]\n",
        "[run_all]\nsuffixes = [\"*.txt\"]\n",
        "[class.b]\nhand = [\"b/*.rs\"]\n",
        "[inert]\nfiles = [\"./x\"]\n",
        "[inert]\nprefixes = [\"docs//\"]\n",
        "[class.b]\nhand = [\"docs//\"]\n",
        "[class.b]\nhand = [\"b/\"]\nnot_read = [\"docs//\"]\n",
    ] {
        let all = format!("{t}[class.a]\nhand = [\"a/\"]\n");
        let d = dir("list-form", &[("sieve.toml", &all), ("a/x", "")]);
        let o = sieve(
            &d,
            &["classify", "--config", "sieve.toml", "--paths", "a/x"],
        );
        assert_eq!(o.status.code(), Some(2), "{t}: {}", said(&o));
    }
}
