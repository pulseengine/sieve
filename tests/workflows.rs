//! Every CI job keeps fork pull requests off self-hosted runners, and the
//! release workflow signs what it publishes.

use std::fs;
use std::path::Path;

const GUARD: &str = "runs-on: ${{ (github.event_name != 'pull_request' || \
github.event.pull_request.head.repo.full_name == github.repository) && \
fromJSON('[\"self-hosted\",\"linux\",\"x64\",\"light\"]') || 'ubuntu-latest' }}";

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
            assert_eq!(line.trim(), GUARD, "{}: unguarded runs-on", p.display());
        }
    }
    assert!(jobs > 0, "no jobs found: nothing was compared");
}

/// review-gate.yml is the one pull_request_target workflow (REQ-040): it runs
/// from the base branch's definition so a pull request cannot edit its own
/// gate. REQ-016 holds by construction: every runner is a hosted image, the
/// only checkout is the base commit, the token is read-only and no secret is
/// used, so no pull request code runs with any privilege. Returns the number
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
        !code.iter().any(|l| l.contains("secrets.")),
        "review-gate.yml uses a secret"
    );
    for l in &code {
        if let Some(r) = l.strip_prefix("ref: ") {
            assert_eq!(
                r, "${{ github.event.pull_request.base.sha }}",
                "review-gate.yml checks out something other than the base commit"
            );
        }
        if let Some(perm) = l.strip_suffix(": write") {
            panic!("review-gate.yml grants {perm}: write");
        }
        assert!(!l.contains("write-all"), "review-gate.yml grants write-all");
    }
    assert!(
        code.contains(&"permissions:") && code.contains(&"contents: read"),
        "review-gate.yml must set read-only permissions explicitly"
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
    // The triggers are the two-space keys under the top-level `on:`.
    let triggers: Vec<&str> = text
        .lines()
        .skip_while(|l| *l != "on:")
        .skip(1)
        .take_while(|l| l.is_empty() || l.starts_with(' ') || l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("  ")?.strip_suffix(':'))
        .filter(|k| !k.starts_with([' ', '#']))
        .collect();
    assert_eq!(
        triggers,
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
