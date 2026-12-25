//! sieve: the shared CI path classifier. Which heavy CI jobs does a change
//! touch? When unsure, everything runs.

mod check;
mod classify;
mod config;
mod equivalence;
mod gate;
mod gitrepo;
mod graph;
mod lex;
mod log;
mod observe;
mod repo;
mod review;
mod run;
mod snapshot;
mod unread;
mod workflows;
mod yaml;

use classify::Verdict;
use config::Config;
use repo::Repo;
use serde_json::json;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

pub const CLASSIFY_SCHEMA: &str = "sieve.classify.v1";
pub const GRAPH_SCHEMA: &str = "sieve.graph.v1";
pub const CHECK_SCHEMA: &str = "sieve.check.v1";
pub const WORKFLOWS_SCHEMA: &str = "sieve.workflows.v1";
pub const CONFIG_SCHEMA: &str = "sieve.config.v1";
pub const EQUIVALENCE_SCHEMA: &str = "sieve.equivalence.v1";
pub const OBSERVE_SCHEMA: &str = "sieve.observe.v1";

const USAGE: &str = "\
sieve: which heavy CI jobs does a change touch? When unsure, everything runs.
This version skips nothing: every output says run, and only the JSON's `report`
holds what sieve would have selected.

USAGE:
  sieve classify --config <sieve.toml> [--root <dir>]
                 (--base <sha> [--head <sha>] | --paths-file <file> | --paths <p>...)
                 [--event <name>] [--format json|github-output] [--explain]
                 [--record <file>]
  sieve graph --config <sieve.toml> [--root <dir>] [--format json]
  sieve check-graph --config <sieve.toml> [--root <dir>] [--control <name>]...
                    [--depinfo <class>=<file.d>]... [--format json|text]
  sieve check-workflows --config <sieve.toml> [--root <dir>] [--workflows <dir>]
                        [--required <file>] [--format json|text]
  sieve equivalence --config <sieve.toml> --old <detector> [--old-arg <a>]...
                    [--ref <rev> (origin/main)] [--commits <n> (400)]
                    [--map <old-output>=<class>]... [--accept-narrowing <class>[:<prefix>]]...
                    [--format json|text]
  sieve unread --config <sieve.toml> --class <name>... [--root <dir>] [--copy <new dir>]
  sieve observe --config <sieve.toml> --verdict <classify.json> --results <jobs.json> [--costs <costs.json>]
                [--format json|text]
  sieve review --base <sha> [--head <sha>] [--root <dir>] [--format json|text]
  sieve review --print-rules [--format json|text]
  sieve review-gate --verdict <review.json> --pr <pr.json> --reviews <reviews.json>
                    --activity <activity.json> --owner <login> [--rulesets <rulesets.json>]
                    [--format json|text]
  sieve --version | --help

review: exit 0 with merge-on-green or owner-review (sieve.review.v1); any
error gives owner-review. The fleet rules are built in (--print-rules);
.github/sieve-review.toml can add rules, never remove one.
review-gate: exit 0 pass, 1 blocked, 2 usage, 3 refused (unreadable input).
owner-review passes only on the owner's APPROVED review of the head commit,
on a pull request neither authored nor last pushed by the owner; approvals
by others are never counted. merge-on-green passes.

classify: exit 0 with a verdict (run_all included); exit 2 on a usage or
config error. Every failure selects everything; nothing selects nothing.
  git mode (--base): event must be pull_request, else everything runs.
  --paths / --paths-file: classified as a pull_request, no git call made.
  GATE_PROBE_FILES=<file>: the changed paths, replacing event and diff.
  --explain: per class, the changed path that selected it, the claim it
  matched and the edge it came from (cargo, include, literal, bazel, ...),
  or its unresolved input; on stderr, and as `explain` in the JSON.
  --format github-output appends <class>=true|false and run_all=... to
  $GITHUB_OUTPUT (stdout if unset). Wire jobs with
    !cancelled() && (needs.C.result != 'success' || needs.C.outputs.<o> != 'false')
  --record <file>: also write the JSON verdict (explain included) to <file>,
  before any output; if it cannot be written, nothing is written and exit 2.
check-graph: exit 0 pass, 1 a control failed, 2 usage, 3 refused.
  controls: graph-inputs, cargo-metadata, true-inputs, no-job, inert-overlap,
            not-read, fail-open, bazel-srcs, bazel-snapshot, depinfo
check-workflows: exit 0 pass, 1 a gate failed, 2 usage, 3 refused (an input is
missing). For every required context (default .github/required-contexts.txt, or
[workflows] required_contexts): (a) its workflow triggers on pull_request with no
paths/paths-ignore key, no branch or types restriction, and on merge_group; (b)
its job is skipped only through the classifier (a step running `sieve classify
... --format github-output`), reading only the outputs the HAND-MAINTAINED
[workflows.job_outputs] map gives it; (c) the classifier fails open.
equivalence: the switch-over gate. For each of the last N first-parent
  commits of --ref, runs the old detector with GATE_PROBE_FILES=<its diff>
  and GITHUB_OUTPUT=<file>, classifies the same paths with sieve, and
  compares class by class. Exit 0 none narrower and no error, 1 a narrowing
  or an uncompared commit, 2 usage, 3 refused (nothing compared, or a class
  the old detector never answered for: give it one with --map).
  --map may repeat an old output to map it to several classes.
  --accept-narrowing <class> declares that class's narrowing intended: it is
  listed (ACCEPTED-NARROWER) but does not fail the gate. <class>:<prefix>
  accepts it only on a commit whose every changed non-inert path starts
  with <prefix> (and that changed at least one non-inert path).
unread: the tracked files whose change skips a job that reads the given
  classes. --copy writes HEAD without them to a new folder; run the job there.
  If it fails, a not_read or [inert] entry is wrong. Nothing is removed from
  the repository itself. Exit 0, 2 usage, 3 refused (uncommitted changes, the
  folder exists or is inside a repository).
observe: the observed-miss counter. Given sieve's verdict for a commit and the
  job conclusions of a run where every job ran ([{name, conclusion}] or the
  API's {jobs: [...]}), lists each job that failed while all its classes
  ([workflows.job_outputs]) were false. Exit 0 none, 1 a miss, 2 usage,
  3 refused (unreadable input or no gated job). Reports misses as m of N, N
  being the skipped jobs that concluded in the full run. --costs
  ({schema: sieve.costs.v1, merge_queue, jobs: {name: median minutes}}) adds
  an ESTIMATED saving: the median cost of each skipped job, summed.
";

struct Args {
    cmd: String,
    config: Option<String>,
    root: Option<String>,
    base: Option<String>,
    head: Option<String>,
    paths_file: Option<String>,
    paths: Vec<String>,
    event: Option<String>,
    format: Option<String>,
    controls: Vec<String>,
    depinfo: Vec<String>,
    workflows: Option<String>,
    required: Option<String>,
    explain: bool,
    record: Option<String>,
    old: Option<String>,
    old_args: Vec<String>,
    refspec: Option<String>,
    commits: Option<String>,
    map: Vec<String>,
    accept_narrowing: Vec<String>,
    verdict: Option<String>,
    results: Option<String>,
    costs: Option<String>,
    print_rules: bool,
    pr: Option<String>,
    reviews: Option<String>,
    activity: Option<String>,
    rulesets: Option<String>,
    owner: Option<String>,
    classes: Vec<String>,
    copy: Option<PathBuf>,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut it = argv.iter().peekable();
    let cmd = it.next().ok_or("no command")?.clone();
    let mut a = Args {
        cmd,
        config: None,
        root: None,
        base: None,
        head: None,
        paths_file: None,
        paths: vec![],
        event: None,
        format: None,
        controls: vec![],
        depinfo: vec![],
        workflows: None,
        required: None,
        explain: false,
        record: None,
        old: None,
        old_args: vec![],
        refspec: None,
        commits: None,
        map: vec![],
        accept_narrowing: vec![],
        verdict: None,
        results: None,
        costs: None,
        print_rules: false,
        pr: None,
        reviews: None,
        activity: None,
        rulesets: None,
        owner: None,
        classes: vec![],
        copy: None,
    };
    while let Some(flag) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or(format!("{name} needs a value"));
        match flag.as_str() {
            "--config" => a.config = Some(val("--config")?),
            "--root" => a.root = Some(val("--root")?),
            "--base" => a.base = Some(val("--base")?),
            "--head" => a.head = Some(val("--head")?),
            "--paths-file" => a.paths_file = Some(val("--paths-file")?),
            "--event" => a.event = Some(val("--event")?),
            "--format" => a.format = Some(val("--format")?),
            "--control" => a.controls.push(val("--control")?),
            "--depinfo" => a.depinfo.push(val("--depinfo")?),
            "--class" => a.classes.push(val("--class")?),
            "--copy" => a.copy = Some(val("--copy")?.into()),
            "--explain" => a.explain = true,
            "--print-rules" => a.print_rules = true,
            "--pr" => a.pr = Some(val("--pr")?),
            "--reviews" => a.reviews = Some(val("--reviews")?),
            "--activity" => a.activity = Some(val("--activity")?),
            "--rulesets" => a.rulesets = Some(val("--rulesets")?),
            "--owner" => a.owner = Some(val("--owner")?),
            "--record" => a.record = Some(val("--record")?),
            "--old" => a.old = Some(val("--old")?),
            "--old-arg" => a.old_args.push(val("--old-arg")?),
            "--ref" => a.refspec = Some(val("--ref")?),
            "--commits" => a.commits = Some(val("--commits")?),
            "--map" => a.map.push(val("--map")?),
            "--accept-narrowing" => a.accept_narrowing.push(val("--accept-narrowing")?),
            "--verdict" => a.verdict = Some(val("--verdict")?),
            "--results" => a.results = Some(val("--results")?),
            "--costs" => a.costs = Some(val("--costs")?),
            "--workflows" => a.workflows = Some(val("--workflows")?),
            "--required" => a.required = Some(val("--required")?),
            "--paths" => {
                while let Some(p) = it.peek() {
                    if p.starts_with("--") {
                        break;
                    }
                    a.paths.push(it.next().unwrap().clone());
                }
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    Ok(a)
}

fn version() -> String {
    format!(
        "sieve {}\nschemas: {CLASSIFY_SCHEMA} {GRAPH_SCHEMA} {CHECK_SCHEMA} {WORKFLOWS_SCHEMA} {EQUIVALENCE_SCHEMA} {OBSERVE_SCHEMA} {CONFIG_SCHEMA} {} sieve.costs.v1",
        env!("CARGO_PKG_VERSION"),
        review::SCHEMA
    )
}

pub(crate) fn usage_error(msg: &str) -> ExitCode {
    eprintln!("sieve: {}\n\n{USAGE}", log::text(msg));
    ExitCode::from(2)
}

/// Under WASI p2, returning an `ExitCode` from `main` reaches the host as plain
/// success or failure (exit 1), so a usage error (2) or a refusal (3) loses
/// its code. `process::exit` uses wasi:cli/exit's exit-with-code (the host
/// must allow it: wasmtime `-S cli-exit-with-code=y`), so the component exits
/// with the native binary's codes.
fn main() -> ExitCode {
    std::panic::set_hook(Box::new(log::crash));
    let code = run();
    #[cfg(target_os = "wasi")]
    for n in 1..=3u8 {
        if code == ExitCode::from(n) {
            use std::io::Write;
            let _ = std::io::stdout().flush();
            std::process::exit(i32::from(n));
        }
    }
    code
}

fn run() -> ExitCode {
    let mut argv = Vec::new();
    for a in std::env::args_os().skip(1) {
        match a.into_string() {
            Ok(a) => argv.push(a),
            Err(a) => {
                return usage_error(&format!(
                    "argument is not valid UTF-8: {}",
                    a.to_string_lossy()
                ))
            }
        }
    }
    match argv.first().map(String::as_str) {
        None | Some("--help") | Some("-h") | Some("help") => {
            print!("{USAGE}");
            return if argv.is_empty() {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            };
        }
        Some("--version") | Some("-V") => {
            println!("{}", version());
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    if ![
        "classify",
        "graph",
        "check-graph",
        "check-workflows",
        "equivalence",
        "observe",
        "unread",
        "review",
        "review-gate",
    ]
    .contains(&argv[0].as_str())
    {
        return usage_error(&format!("unknown command `{}`", argv[0]));
    }
    let a = match parse_args(&argv) {
        Ok(a) => a,
        Err(e) => return usage_error(&e),
    };
    let root = PathBuf::from(a.root.clone().unwrap_or_else(|| ".".into()));
    if a.cmd == "review-gate" {
        return gate::cmd(
            a.verdict.as_deref(),
            a.pr.as_deref(),
            a.reviews.as_deref(),
            a.activity.as_deref(),
            a.rulesets.as_deref(),
            a.owner.as_deref(),
            a.format.as_deref(),
        );
    }
    if a.cmd == "review" {
        return review::cmd(
            &root,
            a.base.as_deref(),
            a.head.as_deref(),
            a.format.as_deref(),
            a.print_rules,
        );
    }
    let Some(cfg_arg) = a.config.clone() else {
        return usage_error("--config is required");
    };
    let mut cfg_arg = cfg_arg;
    let mut cfg_path = if PathBuf::from(&cfg_arg).is_absolute() {
        PathBuf::from(&cfg_arg)
    } else {
        root.join(&cfg_arg)
    };
    // DD-010: for one release both formats are read; when the YAML form sits
    // next to the named TOML file, the YAML form wins.
    if cfg_arg.ends_with(".toml") {
        let yaml = config::other_format(&cfg_arg);
        let yaml_path = PathBuf::from(config::other_format(&cfg_path.to_string_lossy()));
        // a link counts: it is refused below, not passed over
        if yaml_path.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            log::err!("sieve: note: reading {yaml}; {cfg_arg} is ignored while {yaml} exists");
            cfg_arg = yaml;
            cfg_path = yaml_path;
        }
    }
    let cfg_text = match repo::read_unlinked(&root, &cfg_path) {
        Ok(t) => t,
        Err(e) => return usage_error(&format!("{}: {e}", cfg_path.display())),
    };
    let rel_cfg = repo::below(&root, &cfg_path).unwrap_or(cfg_arg.clone());
    let cfg = match config::parse(&cfg_text, &rel_cfg) {
        Ok(c) => c,
        Err(e) => return usage_error(&format!("invalid config: {e}")),
    };
    match a.cmd.as_str() {
        "classify" => cmd_classify(&a, root, &cfg),
        "graph" => cmd_graph(&a, root, &cfg),
        "unread" => unread::cmd(root, &cfg, &a.classes, a.copy.as_deref()),
        "check-graph" => {
            check::cmd_check_graph(&a.controls, &a.depinfo, a.format.as_deref(), root, &cfg)
        }
        "check-workflows" => workflows::cmd_check_workflows(
            a.workflows.as_deref(),
            a.required.as_deref(),
            a.format.as_deref(),
            root,
            &cfg,
        ),
        "equivalence" => {
            let Some(old) = a.old.clone() else {
                return usage_error("equivalence needs --old <detector>");
            };
            let commits = match a.commits.as_deref().unwrap_or("400").parse::<usize>() {
                Ok(n) if n > 0 => n,
                _ => return usage_error("--commits takes a positive number"),
            };
            // one old output may stand for several classes: --map code=a --map code=b
            let mut map: std::collections::BTreeMap<String, Vec<String>> = Default::default();
            for m in &a.map {
                let Some((o, n)) = m.split_once('=') else {
                    return usage_error("--map takes <old-output>=<class>");
                };
                if !cfg.classes.iter().any(|c| c.name == n) {
                    return usage_error(&format!("--map {m}: no class `{n}` in the config"));
                }
                let v = map.entry(o.to_string()).or_default();
                if !v.iter().any(|x| x == n) {
                    v.push(n.to_string());
                }
            }
            let mut accept_narrowing: std::collections::BTreeMap<String, Vec<String>> =
                Default::default();
            for spec in &a.accept_narrowing {
                // <class> or <class>:<path prefix>
                let (c, prefix) = match spec.split_once(':') {
                    Some((c, p)) if !p.is_empty() => (c, p),
                    Some(_) => {
                        return usage_error(&format!(
                            "--accept-narrowing `{spec}`: empty path prefix"
                        ))
                    }
                    None => (spec.as_str(), ""),
                };
                if !cfg.classes.iter().any(|x| x.name == c) {
                    return usage_error(&format!(
                        "--accept-narrowing: no class `{c}` in the config"
                    ));
                }
                accept_narrowing
                    .entry(c.to_string())
                    .or_default()
                    .push(prefix.to_string());
            }
            let format = a.format.clone().unwrap_or_else(|| "text".into());
            if !["json", "text"].contains(&format.as_str()) {
                return usage_error(&format!("unknown --format `{format}`"));
            }
            let opts = equivalence::Opts {
                old,
                old_args: a.old_args.clone(),
                refspec: a.refspec.clone().unwrap_or_else(|| "origin/main".into()),
                commits,
                map,
                accept_narrowing,
                format,
            };
            equivalence::cmd(&opts, root, &cfg)
        }
        "observe" => observe::cmd(
            a.verdict.as_deref(),
            a.results.as_deref(),
            a.costs.as_deref(),
            a.format.as_deref(),
            &cfg,
        ),
        other => usage_error(&format!("unknown command `{other}`")),
    }
}

fn read_lines(path: &str) -> std::io::Result<Vec<String>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

fn cmd_classify(a: &Args, root: PathBuf, cfg: &Config) -> ExitCode {
    let format = a.format.as_deref().unwrap_or("json");
    if !["json", "github-output"].contains(&format) {
        return usage_error(&format!("unknown --format `{format}`"));
    }
    let probe = std::env::var("GATE_PROBE_FILES")
        .ok()
        .filter(|s| !s.is_empty());
    let explicit = a.paths_file.is_some() || !a.paths.is_empty();
    let modes = [
        a.base.is_some(),
        a.paths_file.is_some(),
        !a.paths.is_empty(),
    ]
    .iter()
    .filter(|x| **x)
    .count();
    if modes > 1 {
        return usage_error("give one of --base, --paths-file, --paths");
    }
    if probe.is_some() && explicit {
        return usage_error("GATE_PROBE_FILES and --paths/--paths-file are exclusive");
    }
    if probe.is_some() && a.base.is_some() {
        return usage_error("GATE_PROBE_FILES and --base are exclusive");
    }
    if a.head.is_some() && a.base.is_none() {
        return usage_error("--head needs --base");
    }
    let paths_from_file = match &a.paths_file {
        Some(f) => match read_lines(f) {
            Ok(p) => Some(p),
            Err(e) => return usage_error(&format!("--paths-file {f}: {e}")),
        },
        None => None,
    };

    // Everything below fails open: a panic anywhere becomes run_all.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(pf) = &probe {
            let repo = Repo {
                root: root.clone(),
                git: false,
                commit: None,
                names: None,
            };
            return match read_lines(pf) {
                Ok(p) => classify::classify_paths(&repo, cfg, &p),
                Err(e) => Verdict::all(cfg, format!("GATE_PROBE_FILES {pf} unreadable: {e}")),
            };
        }
        if explicit {
            let repo = Repo {
                root: root.clone(),
                git: false,
                commit: None,
                names: None,
            };
            let ev = a.event.as_deref().unwrap_or("pull_request");
            if ev != "pull_request" && !(ev == "merge_group" && cfg.merge_group_classify) {
                return Verdict::all(cfg, format!("event {ev} is not pull_request"));
            }
            let paths = paths_from_file.clone().unwrap_or_else(|| a.paths.clone());
            return classify::classify_paths(&repo, cfg, &paths);
        }
        classify::git_mode(
            &root,
            cfg,
            a.config.as_deref().unwrap_or_default(),
            a.event.as_deref(),
            a.base.as_deref(),
            a.head.as_deref(),
        )
    }));
    let v = match result {
        Ok(mut v) => {
            if probe.is_some() || explicit {
                let why =
                    "a path list is for tests: this result proves nothing about a pull request";
                v.notes.push(why.into());
                v.compared = "paths";
            }
            v
        }
        Err(p) => {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "panic".into());
            Verdict::all(cfg, format!("internal: classifier crashed: {msg}"))
        }
    };
    emit(&v, format, a.explain, a.record.as_deref())
}

fn emit(v: &Verdict, format: &str, explain: bool, record: Option<&str>) -> ExitCode {
    let reason = log::text(v.reason.as_deref().unwrap_or_default());
    log::err!(
        "sieve: {}",
        if v.run_all {
            format!("run_all ({reason})")
        } else {
            format!("run_all ({NO_SKIP}); classified for the report only")
        }
    );
    for n in &v.notes {
        log::err!("  -> {n}");
    }
    for u in &v.unknown_paths {
        log::err!("  unknown: {u}");
    }
    if explain {
        for (class, why) in &v.explain {
            for w in why {
                let line = match (w.get("path"), w.get("unresolved")) {
                    (Some(p), _) => format!(
                        "{} via {} (claim {})",
                        p.as_str().unwrap_or(""),
                        w["via"].as_str().unwrap_or(""),
                        w["claim"].as_str().unwrap_or("")
                    ),
                    (_, Some(u)) => format!(
                        "unresolved {}: {}",
                        u["code"].as_str().unwrap_or(""),
                        u["input"].as_str().unwrap_or("")
                    ),
                    _ => continue,
                };
                log::err!("  explain {class}: {line}");
            }
        }
    }
    let warning = v
        .warn
        .then(|| format!("::warning title=sieve::{} -- every class selected", reason));
    // sieve#25: the JSON verdict (explain included) goes to --record before
    // any output is written. If it cannot be written, no output is written
    // either: the consumer's `!= 'false'` runs everything, and the job goes red.
    if let Some(f) = record {
        if let Err(e) = write_record(f, &verdict_json(v, true)) {
            log::err!("sieve: --record {f}: {e}");
            return ExitCode::from(2);
        }
    }
    if format == "github-output" {
        let mut lines = vec![
            "run_all=true".to_string(),
            format!("compared={}", v.compared),
        ];
        lines.extend(v.classes.keys().map(|c| format!("{c}=true")));
        let body = lines.join("\n") + "\n";
        if let Some(w) = &warning {
            println!("{w}");
        }
        // Only an unset (or empty) variable means stdout: a path that is not
        // UTF-8 is still a path (sieve#88).
        match std::env::var_os("GITHUB_OUTPUT").filter(|s| !s.is_empty()) {
            Some(f) => {
                if let Err(e) = append_lines(std::path::Path::new(&f), &body) {
                    // No outputs written: the consumer's `!= 'false'` runs everything. Go red too.
                    log::err!(
                        "sieve: cannot write GITHUB_OUTPUT {}: {e}",
                        f.to_string_lossy()
                    );
                    return ExitCode::from(2);
                }
                for l in &lines {
                    log::err!("  {l}");
                }
            }
            None => print!("{body}"),
        }
    } else {
        if let Some(w) = &warning {
            eprintln!("{w}");
        }
        println!("{}", log::json(&verdict_json(v, explain)));
    }
    ExitCode::SUCCESS
}

/// Append `body` to a file of lines. If the last line there has no end, `body`
/// would continue it and lose its own first line (sieve#87). A file whose end
/// cannot be read gets a line end too: the runner ignores an empty line.
fn append_lines(path: &std::path::Path, body: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    let meta = file.metadata()?;
    let ends_a_line = || -> std::io::Result<bool> {
        let mut r = std::fs::File::open(path)?;
        r.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        r.read_exact(&mut last)?;
        Ok(last == *b"\n")
    };
    // Only a regular file has an end to look at, not a terminal or a pipe.
    let glue = meta.is_file() && meta.len() > 0 && !ends_a_line().unwrap_or(false);
    file.write_all(format!("{}{body}", if glue { "\n" } else { "" }).as_bytes())
}

/// Why everything runs when the classifier itself found no reason (REQ-051).
const NO_SKIP: &str = "this version of sieve skips nothing";

/// The `sieve.classify.v1` verdict document. Every value a workflow could gate a
/// job on says run (REQ-051); what the classifier selected is only in `report`.
fn verdict_json(v: &Verdict, explain: bool) -> serde_json::Value {
    let all: std::collections::BTreeMap<&String, bool> =
        v.classes.keys().map(|c| (c, true)).collect();
    let mut out = json!({
        "schema": CLASSIFY_SCHEMA,
        "run_all": true,
        "compared": v.compared,
        "reason": v.reason.as_deref().unwrap_or(NO_SKIP),
        "classes": all,
        "report": {"run_all": v.run_all, "reason": v.reason, "classes": v.classes},
        "unknown_paths": v.unknown_paths,
        "inputs_hash": v.inputs_hash,
        "unresolved": v.unresolved,
    });
    if explain {
        out["explain"] = json!(v.explain);
    }
    out
}

/// The runner's command files: a verdict written into one would be read back
/// as outputs, environment, PATH entries or state.
const RUNNER_FILES: [&str; 5] = [
    "GITHUB_OUTPUT",
    "GITHUB_ENV",
    "GITHUB_PATH",
    "GITHUB_STATE",
    "GITHUB_STEP_SUMMARY",
];

/// Write the --record file (created or truncated), refusing a runner command file.
fn write_record(path: &str, doc: &serde_json::Value) -> Result<(), String> {
    if path.is_empty() {
        return Err("empty path".into());
    }
    // Resolved even when the file does not exist yet: its directory, canonical, plus its name.
    let canon = |p: &str| {
        let p = std::path::Path::new(p);
        std::fs::canonicalize(p).ok().or_else(|| {
            let dir = match p.parent() {
                Some(d) if !d.as_os_str().is_empty() => d,
                _ => std::path::Path::new("."),
            };
            Some(std::fs::canonicalize(dir).ok()?.join(p.file_name()?))
        })
    };
    for name in RUNNER_FILES {
        if let Some(rf) = std::env::var(name).ok().filter(|s| !s.is_empty()) {
            let same =
                rf == path || matches!((canon(&rf), canon(path)), (Some(a), Some(b)) if a == b);
            if same {
                return Err(format!(
                    "is ${name}; the verdict must not go into a runner command file"
                ));
            }
        }
    }
    std::fs::write(path, log::json(doc) + "\n").map_err(|e| e.to_string())
}

fn cmd_graph(a: &Args, root: PathBuf, cfg: &Config) -> ExitCode {
    if let Some(f) = a.format.as_deref() {
        if f != "json" {
            return usage_error(&format!("unknown --format `{f}`"));
        }
    }
    let repo = Repo {
        root,
        git: false,
        commit: None,
        names: None,
    };
    match graph::derive(&repo, cfg) {
        Ok(g) => {
            let classes: serde_json::Map<String, serde_json::Value> = g
                .iter()
                .map(|(c, cg)| {
                    (
                        c.clone(),
                        json!({
                            "files": cg.claims.keys().collect::<Vec<_>>(),
                            "sources": cg.claims,
                            "unresolved": cg.unresolved.iter().map(|u| u.json()).collect::<Vec<_>>(),
                        }),
                    )
                })
                .collect();
            let mut run_all: Vec<String> = cfg.run_all_files.clone();
            run_all.extend(cfg.run_all_prefixes.iter().cloned());
            run_all.extend(cfg.run_all_basenames.iter().map(|b| format!("**/{b}")));
            run_all.extend(cfg.run_all_suffixes.iter().map(|s| format!("**/*{s}")));
            run_all.extend(cfg.run_all_dirs.iter().map(|d| format!("**/{d}/")));
            let mut inert = cfg.inert_files.clone();
            inert.extend(cfg.inert_prefixes.iter().cloned());
            let out = json!({
                "schema": GRAPH_SCHEMA,
                "classes": classes,
                "run_all_paths": run_all,
                "inert_paths": inert,
                "inputs_hash": classify::inputs_hash(cfg, &g),
            });
            println!("{}", log::json(&out));
            ExitCode::SUCCESS
        }
        Err(e) => {
            log::err!("sieve graph: {}: {}", e.code, e.message);
            ExitCode::from(3)
        }
    }
}
