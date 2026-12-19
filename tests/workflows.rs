//! Every CI job keeps fork pull requests off self-hosted runners, and the
//! release workflow signs what it publishes.

use std::fs;
use std::path::Path;

const GUARD: &str = "runs-on: ${{ (github.event_name != 'pull_request' || \
github.event.pull_request.head.repo.full_name == github.repository) && \
fromJSON('[\"self-hosted\",\"linux\",\"x64\",\"light\"]') || '";

/// The guard, ending in a hosted fallback: `ubuntu-latest` or a pinned
/// `ubuntu-NN.NN` (temper's managed workflows pin the image).
fn guarded(line: &str) -> bool {
    let fallback = regex::Regex::new(r"^ubuntu-(latest|[0-9]{2}\.[0-9]{2})$").unwrap();
    line.strip_prefix(GUARD)
        .and_then(|r| r.strip_suffix("' }}"))
        .is_some_and(|f| fallback.is_match(f))
}

// rivet: verifies REQ-016
// rivet: verifies FEAT-003
#[test]
fn every_job_uses_the_fork_guard() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    let mut jobs = 0;
    for e in fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let text = fs::read_to_string(&p).unwrap();
        if p.file_name().unwrap() == "review-gate.yml" {
            jobs += review_gate_runners(&text);
            continue;
        }
        assert!(
            !text.contains("pull_request_target"),
            "{} uses pull_request_target",
            p.display()
        );
        if p.file_name().unwrap() == "release.yml" {
            jobs += release_runners(&text);
            continue;
        }
        for line in text
            .lines()
            .filter(|l| l.trim_start().starts_with("runs-on:"))
        {
            jobs += 1;
            assert!(
                guarded(line.trim()),
                "{}: unguarded runs-on: {}",
                p.display(),
                line.trim()
            );
        }
    }
    assert!(jobs > 0, "no jobs found: nothing was compared");
}

/// review-gate.yml is the one pull_request_target workflow (REQ-040): it runs
/// from the default branch's definition so a pull request cannot edit its own
/// gate. REQ-016 holds by construction: every runner is a hosted image, the
/// only checkout is main's tip, the token is read-only and no secret is used,
/// so no pull request code runs with any privilege. The checks are exact
/// matches where they can be (triggers, branches, permissions, steps), so a
/// new step or a new grant fails here rather than slipping past a pattern. Returns the number
/// of runs-on lines checked.
fn review_gate_runners(text: &str) -> usize {
    let hosted = regex::Regex::new(r"^(ubuntu|macos)-[A-Za-z0-9.-]+$").unwrap();
    let code: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .collect();
    assert!(
        !code.iter().any(|l| l.contains("self-hosted")),
        "review-gate.yml names self-hosted"
    );
    assert!(
        !code.iter().any(|l| l.contains("secrets")),
        "review-gate.yml uses a secret"
    );
    for l in &code {
        if let Some(r) = l.strip_prefix("ref: ") {
            assert_eq!(
                r, "${{ github.sha }}",
                "review-gate.yml checks out something other than main's tip"
            );
        }
        if let Some(perm) = l.strip_suffix(": write") {
            panic!("review-gate.yml grants {perm}: write");
        }
        assert!(!l.contains("write-all"), "review-gate.yml grants write-all");
    }
    // Exactly one permissions block, top level, exactly these two read grants.
    let perms: Vec<&str> = text
        .lines()
        .skip_while(|l| *l != "permissions:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .collect();
    assert_eq!(
        perms,
        ["  contents: read", "  pull-requests: read"],
        "review-gate.yml permissions must be exactly contents and pull-requests read"
    );
    assert_eq!(
        code.iter().filter(|l| l.starts_with("permissions")).count(),
        1,
        "review-gate.yml: a second permissions key"
    );
    // Pull requests into main only (base.sha is then on main).
    let branches: Vec<&str> = code
        .iter()
        .filter_map(|l| l.strip_prefix("branches: "))
        .collect();
    assert_eq!(
        branches,
        ["[main]"],
        "review-gate.yml must run only for main"
    );
    // The steps, exactly: a new step must be reviewed here.
    let steps: Vec<&str> = code
        .iter()
        .filter_map(|l| l.strip_prefix("- name: ").or(l.strip_prefix("- uses: ")))
        .collect();
    assert_eq!(
        steps,
        [
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1",
            "dtolnay/rust-toolchain@df2a88e9fe4098bad09cb42c3dec7187f15861fc # master, 2026-11-15",
            "build sieve from main",
            "fetch the pull request head as data",
            "review verdict",
            "pull request data",
            "the token cannot write",
            "gate",
        ],
        "review-gate.yml steps changed: review them against the security constraints in the header"
    );
    // Every step runs as `bash -eo pipefail`: a failed page in a piped fetch
    // must fail the step, not leave partial data.
    assert!(
        text.contains("    defaults:\n      run:\n        shell: bash\n"),
        "review-gate.yml: the job must default to shell: bash (pipefail)"
    );
    assert!(
        !code
            .iter()
            .any(|l| l.starts_with("shell:") && *l != "shell: bash"),
        "review-gate.yml: a step overrides shell: bash"
    );
    // Only pull_request_target, so the default branch's definition runs.
    assert_eq!(
        triggers(text),
        ["pull_request_target"],
        "review-gate.yml may trigger only on pull_request_target"
    );
    // No pull request code runs, no cache is written, nothing reaches the
    // runner's environment or path files.
    for bad in [
        "allow-unsafe-pr-checkout",
        "git checkout",
        "git switch",
        "git worktree",
        "--work-tree",
        "read-tree",
        "git archive",
        "git restore",
        "cargo install",
        "cargo run",
        "--manifest-path",
        "actions/cache",
        "rust-cache",
        "cache:",
        "cache-mode",
        "GITHUB_ENV",
        "GITHUB_OUTPUT",
        "GITHUB_PATH",
    ] {
        assert!(
            !code.iter().any(|l| l.contains(bad)),
            "review-gate.yml contains `{bad}`"
        );
    }
    // Event data reaches scripts only through env:, never as ${{ }} in run:.
    let mut run_indent: Option<usize> = None;
    for l in text.lines() {
        let indent = l.len() - l.trim_start().len();
        if let Some(i) = run_indent {
            if l.trim().is_empty() || indent > i {
                assert!(
                    !l.contains("${{"),
                    "review-gate.yml: ${{{{ }}}} in run: {l}"
                );
                continue;
            }
            run_indent = None;
        }
        let t = l.trim_start().trim_start_matches("- ");
        if let Some(v) = t.strip_prefix("run:") {
            assert!(
                !v.contains("${{"),
                "review-gate.yml: ${{{{ }}}} in run: {l}"
            );
            run_indent = Some(indent);
        }
    }
    // The token lives only in step-level env:, never in the job's env:, so
    // cargo build (third-party build scripts) never sees it.
    let job_env: Vec<&str> = text
        .lines()
        .skip_while(|l| *l != "    env:")
        .skip(1)
        .take_while(|l| l.starts_with("      "))
        .collect();
    assert!(!job_env.is_empty(), "review-gate.yml: job env: not found");
    assert!(
        !job_env
            .iter()
            .any(|l| l.contains("GH_TOKEN") || l.contains("github.token")),
        "review-gate.yml: the token is in the job's env:"
    );
    assert!(
        code.iter().any(|l| l.contains("gh api -X PATCH")),
        "review-gate.yml: the step proving the token cannot write is gone"
    );
    let checkouts = code
        .iter()
        .filter(|l| l.contains("actions/checkout@"))
        .count();
    let refs = code.iter().filter(|l| l.starts_with("ref: ")).count();
    assert_eq!(
        checkouts, refs,
        "review-gate.yml: every checkout must name the base commit"
    );
    let mut n = 0;
    for l in &code {
        if let Some(r) = l.strip_prefix("runs-on: ") {
            n += 1;
            assert!(
                hosted.is_match(r),
                "review-gate.yml: runs-on {r:?} is not a hosted image"
            );
        }
    }
    n
}

/// release.yml runs on GitHub-hosted images (see its header), so it must
/// never be reachable from a pull request and never name a self-hosted label.
/// Returns the number of runs-on lines checked.
fn release_runners(text: &str) -> usize {
    let hosted = regex::Regex::new(r"^(ubuntu|macos)-[A-Za-z0-9.-]+$").unwrap();
    assert_eq!(
        triggers(text),
        ["push"],
        "release.yml may run only on a tag push (signing identity refs/tags/v*)"
    );
    assert!(
        !text
            .lines()
            .any(|l| !l.trim_start().starts_with('#') && l.contains("self-hosted")),
        "release.yml names self-hosted outside a comment"
    );
    let mut n = 0;
    for line in text.lines().map(str::trim) {
        if let Some(r) = line.strip_prefix("runs-on: ") {
            n += 1;
            assert!(
                hosted.is_match(r) || r == "${{ matrix.os }}",
                "release.yml: runs-on {r:?} is not a hosted image"
            );
        } else if let Some(os) = line.strip_prefix("os: ") {
            assert!(
                hosted.is_match(os),
                "release.yml: matrix os {os:?} is not a hosted image"
            );
        }
    }
    n
}

// rivet: verifies REQ-032
#[test]
fn ci_gates_every_lockfile() {
    let text =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/ci.yml"))
            .unwrap();
    // All three run inside the Test job, which is a required check.
    let test_job = text.find("\n  test:\n").expect("no test job");
    let next_job = test_job
        + 1
        + text[test_job + 1..]
            .find("\n  rivet:\n")
            .expect("no rivet job");
    let job = &text[test_job..next_job];
    let mut at = 0;
    for step in [
        "cargo install --locked cargo-audit --version",
        "scripts/lockfiles.sh locked",
        "scripts/lockfiles.sh audit",
        "scripts/lockfiles.sh controls",
    ] {
        let i = job[at..]
            .find(step)
            .unwrap_or_else(|| panic!("ci.yml Test job: {step:?} missing or out of order"));
        at += i + step.len();
    }
    // Every cargo command that resolves dependencies runs locked.
    for line in text.lines().map(str::trim) {
        for cmd in [
            "cargo build",
            "cargo test",
            "cargo clippy",
            "cargo install",
            "cargo run",
        ] {
            if line.contains(cmd) && !line.starts_with('#') {
                assert!(
                    line.contains("--locked"),
                    "ci.yml: {line:?} is not --locked"
                );
            }
        }
    }
}

// rivet: verifies REQ-017
// rivet: verifies FEAT-003
#[test]
fn release_signs_what_it_publishes() {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/release.yml"),
    )
    .unwrap();
    // Steps that must come in this order: what enters the sums is produced
    // before the sums; the sums exist before they are signed.
    let order = [
        "scripts/release-check.sh version-guard",
        "scripts/release-check.sh smoke",
        "cargo cyclonedx",
        "sieve.cdx.json \"release-assets/",
        "-docs.tar.gz\" -C docs-out",
        "> release-assets/build-env.txt",
        "> release-assets/north-star-input.O5.json",
        "sha256sum ./* > SHA256SUMS.txt",
        "actions/attest-build-provenance@",
        "cosign sign-blob",
        "gh release create",
    ];
    let mut at = 0;
    for step in order {
        let i = text[at..]
            .find(step)
            .unwrap_or_else(|| panic!("release.yml: {step:?} missing or out of order"));
        at += i + step.len();
    }
    // Write access exists only in create-release; everything else, the SBOM
    // tool included, runs with the read-only default.
    assert!(
        text.contains("\npermissions:\n  contents: read\n"),
        "release.yml: the top-level permissions are not read-only"
    );
    let publish = text
        .find("\n  create-release:\n")
        .expect("no create-release job");
    for perm in ["contents: write", "id-token: write", "attestations: write"] {
        let hits: Vec<usize> = text.match_indices(perm).map(|(i, _)| i).collect();
        assert!(
            hits.len() == 1 && hits[0] > publish,
            "release.yml: {perm} must appear once, inside create-release"
        );
    }
    assert!(
        !text.contains("--clobber"),
        "release.yml overwrites published assets"
    );
}

// rivet: verifies REQ-017
#[test]
fn release_notes_heredoc_runs_no_command_substitution() {
    // The notes heredoc is unquoted (it expands ${VERSION}), so a bare
    // backtick runs its text as a command: v0.3.0 and v0.4.0 published
    // "yields  for that class" after `false` ran and printed nothing.
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/release.yml"),
    )
    .unwrap();
    let start = text.find("cat > \"$notes\" <<EOF").expect("notes heredoc");
    let body = &text[start..];
    let body = &body[..body.find("\n          EOF\n").expect("heredoc end")];
    let bare: Vec<&str> = body
        .lines()
        .filter(|l| l.replace("\\`", "").contains('`') || l.contains("$("))
        .collect();
    assert!(
        bare.is_empty(),
        "unescaped command substitution in the notes heredoc: {bare:?}"
    );
}

/// The triggers: the two-space keys under the top-level `on:`.
fn triggers(text: &str) -> Vec<&str> {
    text.lines()
        .skip_while(|l| *l != "on:")
        .skip(1)
        .take_while(|l| l.is_empty() || l.starts_with(' ') || l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("  ")?.strip_suffix(':'))
        .filter(|k| !k.starts_with([' ', '#']))
        .collect()
}
