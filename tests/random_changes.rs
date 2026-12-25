//! Random small repositories and changes, classified in git mode. What must run
//! comes from git and from what this file wrote into the sources; nothing of
//! sieve's code takes part. A class may be skipped only when each condition in
//! docs/reference.md, "When a class is skipped", holds.
//!
//! SIEVE_RANDOM_REPOS sets how many (default 40), SIEVE_RANDOM_SEED the first
//! seed (default 1). Each repository has a seed of its own, which a failure names.
#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const CLASSES: [&str; 3] = ["a", "b", "c"];
const DATA: [&str; 9] = [
    "docs/one.txt",
    "docs/two.txt",
    "docs/deep/three.txt",
    "docs/deep/four.dat",
    "docs/five.md",
    "tools/t1",
    "tools/sub/t2",
    "notes/n1",
    "notes/n2",
];
/// Each of these runs everything.
const FREE: [&str; 6] = [
    "sieve.toml",
    "Cargo.lock",
    ".github/workflows/ci.yml",
    "flake.nix",
    "x/BUILD",
    ".cargo/config.toml",
];

struct Rng(u64);

impl Rng {
    /// splitmix64
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn percent(&mut self, p: usize) -> bool {
        self.below(100) < p
    }
    fn pick<T: Clone>(&mut self, v: &[T]) -> T {
        v[self.below(v.len())].clone()
    }
    fn some<T: Clone>(&mut self, v: &[T], n: usize) -> Vec<T> {
        let mut rest = v.to_vec();
        (0..n.min(v.len()))
            .map(|_| rest.remove(self.below(rest.len())))
            .collect()
    }
}

struct Tree(PathBuf);

impl Tree {
    fn git(&self, args: &[&str]) -> String {
        let o = Command::new("git")
            .args(["-c", "commit.gpgsign=false", "-c", "maintenance.auto=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs(["AUTHOR", "COMMITTER"].map(|w| (format!("GIT_{w}_NAME"), "t")))
            .envs(["AUTHOR", "COMMITTER"].map(|w| (format!("GIT_{w}_EMAIL"), "t@example.invalid")))
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
        String::from_utf8(o.stdout).unwrap()
    }
    /// NUL-separated output of git
    fn names(&self, args: &[&str]) -> BTreeSet<String> {
        let all = self.git(args);
        all.split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect()
    }
    fn write(&self, p: &str, text: &str) {
        let f = self.0.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, text).unwrap();
    }
    fn commit(&self) {
        self.git(&["add", "-Af"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    }
}

/// The folder a link leads to, and every link on the way.
fn target(links: &BTreeMap<String, &str>, l: &str) -> (&'static str, BTreeSet<String>) {
    let (dir, mut hops) = match links[l] {
        "ln0" => target(links, "docs/ln0"),
        "deep" => ("docs/deep/", BTreeSet::new()),
        "../tools" => ("tools/", BTreeSet::new()),
        _ => ("notes/", BTreeSet::new()),
    };
    hops.insert(l.to_string());
    (dir, hops)
}

/// One to three random changes in the working tree.
fn change(t: &Tree, r: &mut Rng, links: &BTreeMap<String, &str>) {
    for i in 0..1 + r.below(3) {
        let files: Vec<String> = t.names(&["ls-files", "-z"]).into_iter().collect();
        let mut f = r.pick(&files);
        let mut op = r.pick(&['e', 'e', 'e', 'e', 'd', 'n', 'r', 't', 'm']);
        if !links.is_empty() && r.percent(35) {
            f = r.pick(&links.keys().cloned().collect::<Vec<_>>());
            op = 'l';
        }
        let at = t.0.join(&f);
        if FREE.contains(&f.as_str()) && r.percent(75) || at.symlink_metadata().is_err() {
            continue;
        }
        let link = at.is_symlink();
        let manifest = f.ends_with(".toml");
        match op {
            'e' if !link && !manifest => {
                fs::write(&at, fs::read_to_string(&at).unwrap() + "// x\n").unwrap()
            }
            'd' => fs::remove_file(&at).unwrap(),
            'n' => t.write(
                &format!("{}new{i}", r.pick(&["docs/", "tools/", "a/", "top"])),
                "",
            ),
            'r' if !link => {
                fs::create_dir_all(t.0.join("docs/deep")).unwrap();
                fs::rename(&at, t.0.join(format!("docs/deep/moved{i}"))).unwrap();
            }
            'l' if link => {
                fs::remove_file(&at).unwrap();
                symlink(r.pick(&["deep", "../tools/sub"]), &at).unwrap();
            }
            't' if !link && !manifest => {
                fs::remove_file(&at).unwrap();
                symlink(r.pick(&["nowhere", "one.txt"]), &at).unwrap();
            }
            'm' if !link => fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap(),
            _ => {}
        }
        if r.percent(8) {
            t.write("docs/\u{fc}.txt", "x");
        }
    }
}

/// Does one thing that changes no commit, and says which.
fn spoil(t: &Tree, r: &mut Rng, root: &Path, env: &mut Vec<(&str, String)>) -> &'static str {
    let c = r.pick(&CLASSES);
    let lib = t.0.join(format!("{c}/src/lib.rs"));
    let all: Vec<PathBuf> = t
        .names(&["ls-tree", "-r", "-z", "--name-only", "HEAD"])
        .iter()
        .map(|p| t.0.join(p))
        .filter(|p| p.is_file() && !p.is_symlink() && !p.ends_with("sieve.toml"))
        .collect();
    let other = root.join("elsewhere");
    match r.below(12) {
        0 => {
            for f in &all {
                let time = fs::metadata(f).unwrap().modified().unwrap();
                let text = fs::read_to_string(f).unwrap().replace("docs/", "nope/");
                fs::write(f, text).unwrap();
                let f = fs::File::options().write(true).open(f).unwrap();
                f.set_modified(time).unwrap();
            }
            "same size and time"
        }
        1 => {
            for f in &all {
                let text = fs::read_to_string(f).unwrap().replace('\n', "\r\n");
                fs::write(f, text.replace("include", "\r\ninclude")).unwrap();
            }
            "line ends"
        }
        2 => {
            let _ = fs::rename(t.0.join("docs"), t.0.join("d2"));
            let _ = fs::rename(t.0.join("d2"), t.0.join("DOCS"));
            "folder name"
        }
        3 => {
            t.write("Cargo.toml", "[workspace]\nmembers = []\n");
            t.write(&format!("{c}/src/BUILD.bazel"), "");
            t.write(&format!("{c}/.cargo/config.toml"), "paths = [\"../b\"]");
            "untracked files"
        }
        4 => {
            let _ = fs::remove_file(lib);
            "a source removed"
        }
        5 => {
            let _ = fs::write(lib, "// other\n");
            t.git(&["add", "-A"]);
            "staged"
        }
        6 => {
            env.push(("GIT_INDEX_FILE", other.join("index").display().to_string()));
            "another index"
        }
        7 => {
            env.push(("GIT_DIR", other.display().to_string()));
            env.push(("GIT_OBJECT_DIRECTORY", other.display().to_string()));
            "another repository"
        }
        8 => {
            t.write("../other.rs", "// other\n");
            let new = t.git(&["hash-object", "-w", "../other.rs"]);
            for l in t.git(&["ls-tree", "-r", "HEAD"]).lines() {
                let (what, path) = l.split_once('\t').unwrap();
                let old = what.rsplit(' ').next().unwrap();
                if path.ends_with("lib.rs") && old != new.trim() {
                    t.git(&["replace", "-f", old, new.trim()]);
                }
            }
            "replaced objects"
        }
        9 => {
            let mut text = String::new();
            for c in CLASSES {
                text += &format!("[class.{c}]\nhand = [\"{c}/\"]\nnot_read = [\"docs/\", \"tools/\", \"notes/\"]\n");
            }
            t.write("sieve.toml", &text);
            "another config"
        }
        10 => {
            t.write(".git/info/attributes", "* export-ignore text eol=crlf\n");
            t.git(&["config", "core.autocrlf", "true"]);
            t.git(&["config", "core.ignorecase", "false"]);
            "settings"
        }
        _ => {
            for f in &all {
                fs::remove_file(f).unwrap();
            }
            "no files left"
        }
    }
}

#[derive(Default)]
struct Seen {
    skips: usize,
    runs: usize,
    no_config: usize,
    merges: usize,
    /// how often each thing was done to a working folder
    spoiled: BTreeMap<&'static str, usize>,
    /// how often a condition asked for a run
    why: BTreeMap<&'static str, usize>,
}

fn one(root: &Path, seed: u64, seen: &mut Seen) {
    let r = &mut Rng(seed);
    let t = Tree(root.join("repo"));
    if t.0.exists() {
        fs::remove_dir_all(&t.0).unwrap();
    }
    fs::create_dir_all(&t.0).unwrap();
    t.git(&["init", "-q"]);
    for p in DATA {
        t.write(p, &format!("{p}\n"));
    }
    for p in FREE {
        t.write(p, "");
    }
    let mut links: BTreeMap<String, &str> = BTreeMap::new();
    let n = if r.percent(75) { 0 } else { 1 + r.below(2) };
    for i in 0..n {
        let mut to = vec!["deep", "../tools", "../notes"];
        to.extend((i > 0).then_some("ln0"));
        let (name, to) = (format!("docs/ln{i}"), r.pick(&to));
        symlink(to, t.0.join(&name)).unwrap();
        links.insert(name, to);
    }
    // what each class reads (the links on the way too), and its list
    let mut reads: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut lists: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut config = String::new();
    for c in CLASSES {
        let own = reads.entry(c).or_default();
        let mut named: Vec<String> = Vec::new();
        for d in (0..r.below(3)).map(|_| r.pick(&DATA)) {
            own.insert(d.to_string());
            named.push(d.to_string());
        }
        for l in links.keys() {
            let (dir, hops) = target(&links, l);
            let there: Vec<&str> = DATA
                .into_iter()
                .filter_map(|d| d.strip_prefix(dir))
                .filter(|n| !n.contains('/'))
                .collect();
            if r.percent(40) {
                let n = r.pick(&there);
                own.insert(format!("{dir}{n}"));
                own.extend(hops);
                named.push(format!("{l}/{n}"));
            }
        }
        let src: String = named
            .iter()
            .map(|n| format!("const _: &[u8] = include_bytes!(\"../../{n}\");\n"))
            .collect();
        t.write(&format!("{c}/src/lib.rs"), &src);
        t.write(&format!("{c}/src/m.rs"), "");
        t.write(
            &format!("{c}/Cargo.toml"),
            &format!("[package]\nname = \"{c}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        );
        let mut list: Vec<String> = CLASSES
            .into_iter()
            .filter(|x| *x != c)
            .map(|x| format!("{x}/"))
            .collect();
        let n = 2 + r.below(7);
        let more = [
            "docs/",
            "tools/",
            "docs/deep/",
            "docs/one.txt",
            "x/",
            "docs/ln0",
            "docs/ln1",
            "topnew0",
        ];
        list.extend(r.some(&more, n).into_iter().map(String::from));
        config += &format!("[class.{c}]\ncargo = [\"{c}/Cargo.toml\"]\nnot_read = {list:?}\n");
        lists.insert(c, list);
    }
    let inert = r.percent(50);
    if inert {
        config += "[inert]\nprefixes = [\"notes/\"]\n";
    }
    t.write("sieve.toml", &config);
    t.commit();
    // half of them as GitHub checks a pull request out: main has moved, and the
    // head is the merge commit of both
    let mut base = "HEAD~1".to_string();
    if r.percent(50) {
        let first = t.git(&["rev-parse", "HEAD"]).trim().to_string();
        change(&t, r, &links);
        t.commit();
        let branch = t.git(&["rev-parse", "HEAD"]).trim().to_string();
        t.git(&["checkout", "-q", "--detach", &first]);
        t.write("notes/main-moved", "");
        t.commit();
        base = t.git(&["rev-parse", "HEAD"]).trim().to_string();
        t.git(&["merge", "-q", "--no-ff", "-m", "merge", &branch]);
        seen.merges += 1;
    } else {
        change(&t, r, &links);
        t.commit();
    }
    let range = format!("{base}..HEAD");
    let changed = t.names(&["diff", "--name-only", "--no-renames", "-z", &range]);
    let now = t.names(&["ls-tree", "-r", "-z", "--name-only", "HEAD"]);

    let (out, record) = (root.join("out"), root.join("record"));
    fs::write(&out, "").unwrap();
    let env = std::cell::RefCell::new(Vec::<(&str, String)>::new());
    let sieve = |more: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_sieve"))
            .args(["classify", "--config", "sieve.toml"])
            .args(["--event", "pull_request", "--base", &base])
            .args(more)
            .env_remove("GATE_PROBE_FILES")
            .env("GITHUB_OUTPUT", &out)
            .envs(env.borrow().iter().cloned())
            .current_dir(&t.0)
            .output()
            .unwrap()
    };
    let o = sieve(&[]);
    if !now.contains("sieve.toml") {
        assert_eq!(o.status.code(), Some(2), "seed {seed}: no config");
        seen.no_config += 1;
        return;
    }
    assert!(o.status.success(), "seed {seed}: {o:?}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    // whatever is done to the folder, the settings or the environment
    let done: Vec<&str> = (0..1 + r.below(3))
        .map(|_| spoil(&t, r, root, &mut env.borrow_mut()))
        .collect();
    let again = sieve(&[]);
    assert_eq!(again.stdout, o.stdout, "seed {seed}: after {done:?}");
    for d in done {
        *seen.spoiled.entry(d).or_default() += 1;
    }
    let rec = record.to_str().unwrap();
    let g = sieve(&["--format", "github-output", "--record", rec]);
    assert!(g.status.success(), "seed {seed}: {g:?}");
    let v2: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    assert_eq!(
        v["report"]["classes"], v2["report"]["classes"],
        "seed {seed}: the record"
    );
    let lines = fs::read_to_string(&out).unwrap();
    assert_eq!(
        v["report"]["classes"].as_object().unwrap().len(),
        3,
        "seed {seed}"
    );

    assert_eq!(v["compared"], "commits", "seed {seed}: {v}");
    assert!(
        lines.lines().any(|l| l == "compared=commits"),
        "seed {seed}"
    );
    let odd = t.git(&["ls-tree", "-r", "HEAD"]);
    let odd = odd.lines().any(|l| !l.starts_with("100"));

    for c in CLASSES {
        let on = v["report"]["classes"][c].as_bool().unwrap();
        let line = format!("{c}=true");
        let said: Vec<&str> = lines
            .lines()
            .filter(|l| l.split('=').next() == Some(c))
            .collect();
        assert_eq!(said, [line.as_str()], "seed {seed}: the outputs");
        let mut why: Vec<(&'static str, &str)> = Vec::new();
        if changed.is_empty() {
            why.push(("1 the diff is empty", ""));
        }
        if odd {
            why.push(("2 a link in the head", ""));
        }
        for p in &changed {
            let quiet = inert && p.starts_with("notes/");
            let listed = lists[c]
                .iter()
                .any(|e| p == e || e.ends_with('/') && p.starts_with(e.as_str()));
            if FREE.contains(&p.as_str()) {
                why.push(("3 runs everything", p));
            }
            if !quiet && !listed {
                why.push(("4 not listed", p));
            }
            if p.starts_with(&format!("{c}/")) || reads[c].contains(p) {
                why.push(("5 read by the class", p));
            }
            if !quiet && (!now.contains(p) || !p.is_ascii()) {
                why.push(("6 gone or not ASCII", p));
            }
        }
        assert!(
            on || why.is_empty(),
            "seed {seed}: WRONG SKIP of {c}: {why:?}\nchanged {changed:?}\nlinks {links:?}\n{config}"
        );
        seen.runs += usize::from(on);
        seen.skips += usize::from(!on);
        for w in why.into_iter().map(|w| w.0).collect::<BTreeSet<_>>() {
            *seen.why.entry(w).or_default() += 1;
        }
    }
}

#[test]
fn a_random_change_is_never_skipped_wrongly() {
    let number = |k: &str, d: u64| match std::env::var(k) {
        Ok(v) => v.parse().unwrap_or_else(|_| panic!("{k}={v}")),
        Err(_) => d,
    };
    let n = number("SIEVE_RANDOM_REPOS", 40);
    let first = number("SIEVE_RANDOM_SEED", 1).wrapping_mul(1_000_000);
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("random-changes");
    fs::create_dir_all(&root).unwrap();
    let mut seen = Seen::default();
    for k in 0..n {
        one(&root, first.wrapping_add(k), &mut seen);
    }
    // written past the test harness, which hides what a green test prints
    let _ = writeln!(
        std::io::stderr(),
        "random changes: {n} repositories from seed {first} ({} as merge commits, {} without a config), \
         {} skips, {} runs, 0 wrong skips; reasons to run: {:?}; done to the folder: {:?}",
        seen.merges, seen.no_config, seen.skips, seen.runs, seen.why, seen.spoiled
    );
    assert!(seen.skips > 0, "nothing was skipped, so nothing was tested");
    assert_eq!(seen.why.len(), 6, "a condition was never asked for");
}
