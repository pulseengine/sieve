//! `sieve review-gate` (REQ-040): every way an owner-review pull request can
//! lack the owner's approval must block, and a current owner approval on an
//! App-authored, App-pushed pull request must pass. zwinger #77 is recorded
//! API data: an App-authored pull request whose commits are authored and
//! signed as the owner's account, pushed by the App.

use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_sieve");
const OWNER: &str = "the-owner";
const APP: &str = "pulseengine-agents[bot]";
const HEAD: &str = "8c861ddfe4373827ae7fba9d4b54b940d3f033b6";
const OLD: &str = "1d6195e287499a7f2785d700dffbca009fe9696b";

fn fixture(name: &str) -> Value {
    let p = format!(
        "{}/tests/fixtures/review-gate/zwinger-77/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
}

fn verdict(v: &str, head: &str) -> Value {
    json!({"schema": "sieve.review.v1", "verdict": v, "head": head, "matches": []})
}

fn pr(author: &str) -> Value {
    json!({"user": {"login": author}, "head": {"sha": HEAD, "ref": "x"}})
}

fn push(actor: &str) -> Value {
    json!([
        {"activity_type": "push", "after": HEAD, "actor": {"login": actor}},
        {"activity_type": "push", "after": OLD, "actor": {"login": APP}}
    ])
}

fn review(who: &str, state: &str, at: &str) -> Value {
    json!({"user": {"login": who}, "state": state, "commit_id": at})
}

struct Case {
    verdict: Value,
    pr: Value,
    reviews: Value,
    activity: Value,
    rulesets: Option<Value>,
}

fn base() -> Case {
    Case {
        verdict: verdict("owner-review", HEAD),
        pr: pr(APP),
        reviews: json!([review(OWNER, "APPROVED", HEAD)]),
        activity: push(APP),
        rulesets: None,
    }
}

fn run(name: &str, c: &Case) -> (Option<i32>, Value) {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("review-gate")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let w = |f: &str, v: &Value| {
        let p = d.join(f);
        fs::write(&p, v.to_string()).unwrap();
        p.to_string_lossy().to_string()
    };
    let mut args = vec![
        "review-gate".to_string(),
        "--verdict".into(),
        w("verdict.json", &c.verdict),
        "--pr".into(),
        w("pr.json", &c.pr),
        "--reviews".into(),
        w("reviews.json", &c.reviews),
        "--activity".into(),
        w("activity.json", &c.activity),
        "--owner".into(),
        OWNER.into(),
        "--format".into(),
        "json".into(),
    ];
    if let Some(r) = &c.rulesets {
        args.push("--rulesets".into());
        args.push(w("rulesets.json", r));
    }
    let o = Command::new(BIN).args(&args).output().unwrap();
    (
        o.status.code(),
        serde_json::from_slice(&o.stdout).unwrap_or_default(),
    )
}

fn passes(name: &str, c: &Case) {
    let (code, v) = run(name, c);
    assert_eq!(code, Some(0), "{name}: {v}");
    assert_eq!(v["result"], "pass", "{name}: {v}");
}

fn blocks(name: &str, c: &Case, why: &str) {
    let (code, v) = run(name, c);
    assert_eq!(code, Some(1), "{name}: {v}");
    assert_eq!(v["result"], "blocked", "{name}: {v}");
    assert!(
        v["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().contains(why)),
        "{name}: expected a reason containing `{why}` in {v}"
    );
}

// rivet: verifies REQ-040
#[test]
fn a_current_owner_approval_on_an_app_pull_request_passes() {
    passes("approved", &base());
    // login case does not matter
    let mut c = base();
    c.reviews = json!([review("The-Owner", "APPROVED", HEAD)]);
    passes("approved-case", &c);
    // a later comment does not revoke an approval
    let mut c = base();
    c.reviews = json!([
        review(OWNER, "APPROVED", HEAD),
        review(OWNER, "COMMENTED", HEAD)
    ]);
    passes("approved-then-comment", &c);
    // an empty ruleset bypass list passes
    let mut c = base();
    c.rulesets = Some(json!([{"name": "main", "bypass_actors": []}]));
    passes("approved-no-bypass", &c);
}

// rivet: verifies REQ-040
#[test]
fn merge_on_green_passes_without_any_review() {
    let mut c = base();
    c.verdict = verdict("merge-on-green", HEAD);
    c.reviews = json!([]);
    passes("green", &c);
}

// rivet: verifies REQ-040
#[test]
fn every_missing_approval_blocks() {
    let mut c = base();
    c.reviews = json!([]);
    blocks("no-review", &c, "no deciding review by the owner");

    let mut c = base();
    c.reviews = json!([review(OWNER, "APPROVED", OLD)]);
    blocks("stale-head", &c, "not the head");

    let mut c = base();
    c.reviews = json!([
        review(OWNER, "APPROVED", HEAD),
        review(OWNER, "CHANGES_REQUESTED", HEAD)
    ]);
    blocks("changes-requested", &c, "CHANGES_REQUESTED");

    let mut c = base();
    c.reviews = json!([review(OWNER, "DISMISSED", HEAD)]);
    blocks("dismissed", &c, "DISMISSED");

    // a comment never decides, whatever its body says
    let mut c = base();
    c.reviews = json!([{"user": {"login": OWNER}, "state": "COMMENTED",
        "commit_id": HEAD, "body": "APPROVED"}]);
    blocks("owner-comment-only", &c, "no deciding review by the owner");

    // approvals are never counted: the App, other accounts, any number of them
    let mut c = base();
    c.reviews = json!([
        review(APP, "APPROVED", HEAD),
        review("someone", "APPROVED", HEAD),
        review("someone-else", "APPROVED", HEAD)
    ]);
    blocks("others-only", &c, "no deciding review by the owner");
}

// rivet: verifies REQ-040
#[test]
fn the_owner_cannot_approve_their_own_change() {
    let mut c = base();
    c.pr = pr(OWNER);
    blocks("owner-authored", &c, "authored by the owner");

    let mut c = base();
    c.activity = push(OWNER);
    blocks("owner-pushed", &c, "pushed by the owner");

    let mut c = base();
    c.activity = json!([{"activity_type": "push", "after": OLD, "actor": {"login": APP}}]);
    blocks("no-push-record", &c, "no recorded push");

    // any push of the head by the owner blocks, not only the newest push
    let mut c = base();
    c.activity = json!([
        {"activity_type": "force_push", "after": HEAD, "actor": {"login": APP}},
        {"activity_type": "push", "after": HEAD, "actor": {"login": OWNER}}
    ]);
    blocks("owner-push-not-newest", &c, "pushed by the owner");

    // a branch the owner created at the head counts as the owner's push
    let mut c = base();
    c.activity =
        json!([{"activity_type": "branch_creation", "after": HEAD, "actor": {"login": OWNER}}]);
    blocks("owner-branch-creation", &c, "pushed by the owner");

    // the owner's push of the head on another branch counts too
    let mut c = base();
    c.activity = json!([
        {"activity_type": "branch_creation", "ref": "refs/heads/b", "after": HEAD, "actor": {"login": APP}},
        {"activity_type": "push", "ref": "refs/heads/a", "after": HEAD, "actor": {"login": OWNER}}
    ]);
    blocks("owner-push-other-branch", &c, "pushed by the owner");

    // other activity types never count as the push of the head
    let mut c = base();
    c.activity = json!([
        {"activity_type": "pr_merge", "after": HEAD, "actor": {"login": APP}},
        {"after": HEAD, "actor": {"login": APP}}
    ]);
    blocks("not-a-push", &c, "no recorded push");
}

// rivet: verifies REQ-040
#[test]
fn a_bypass_actor_or_a_stale_verdict_blocks() {
    let mut c = base();
    c.rulesets = Some(
        json!([{"name": "main", "bypass_actors": [{"actor_type": "Integration", "actor_id": 1}]}]),
    );
    blocks("bypass", &c, "bypass actor");

    let mut c = base();
    c.rulesets = Some(json!([{"name": "main"}]));
    blocks("bypass-unknown", &c, "does not list its bypass actors");

    let mut c = base();
    c.verdict = verdict("merge-on-green", OLD);
    blocks("verdict-old-head", &c, "review verdict is for");

    let mut c = base();
    c.verdict = json!({"schema": "x", "verdict": "merge-on-green", "head": HEAD});
    blocks("verdict-schema", &c, "not sieve.review.v1");

    let mut c = base();
    c.verdict = verdict("maybe", HEAD);
    blocks("verdict-unknown", &c, "unknown review verdict");
}

// rivet: verifies REQ-040
#[test]
fn zwinger_77_recorded_app_pull_request() {
    // commits authored as the owner do not matter; the App authored and pushed
    let mut c = Case {
        verdict: verdict("owner-review", HEAD),
        pr: fixture("pr"),
        reviews: fixture("reviews"),
        activity: fixture("activity"),
        rulesets: None,
    };
    // as recorded: no review, so an owner-review verdict blocks
    blocks(
        "zwinger-77-unreviewed",
        &c,
        "no deciding review by the owner",
    );
    // the same pull request with the owner's approval of its head passes
    c.reviews = json!([review(OWNER, "APPROVED", HEAD)]);
    passes("zwinger-77-approved", &c);
}

// rivet: verifies REQ-040
#[test]
fn unreadable_input_is_refused_and_usage_is_checked() {
    let o = Command::new(BIN)
        .args([
            "review-gate",
            "--verdict",
            "/nonexistent",
            "--pr",
            "/x",
            "--reviews",
            "/x",
            "--activity",
            "/x",
            "--owner",
            OWNER,
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(3));
    let o = Command::new(BIN)
        .args(["review-gate", "--verdict", "/x"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2), "no --owner is a usage error");
}

// rivet: verifies REQ-040
#[test]
fn sieve_67_branch_created_at_its_head() {
    // Recorded API data: the App created the branch already at its head, so
    // the activity holds only branch_creation (and the later deletion), no
    // push. That is the App's push of the head.
    let head = "cadafecf0c17f47c9e80e2453670baef862cf08b";
    let activity: Value = serde_json::from_str(
        &fs::read_to_string(format!(
            "{}/tests/fixtures/review-gate/sieve-67/activity.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap();
    let mut c = Case {
        verdict: verdict("owner-review", head),
        pr: json!({"user": {"login": APP}, "head": {"sha": head, "ref": "x"}}),
        reviews: json!([]),
        activity,
        rulesets: None,
    };
    blocks("sieve-67-unreviewed", &c, "no deciding review by the owner");
    c.reviews = json!([review(OWNER, "APPROVED", head)]);
    passes("sieve-67-approved", &c);
}

// rivet: verifies REQ-040
#[test]
fn the_owner_login_is_not_printed() {
    // run logs are public: the reasons name the owner's role, never the login
    let mut cases = vec![base()];
    cases[0].reviews = json!([]);
    let mut c = base();
    c.pr = pr(OWNER);
    c.activity = push(OWNER);
    cases.push(c);
    for (n, c) in cases.iter().enumerate() {
        let (code, v) = run(&format!("no-login-{n}"), c);
        assert_eq!(code, Some(1), "{v}");
        let text = v.to_string().to_lowercase();
        assert!(!text.contains(OWNER), "the owner's login printed: {v}");
    }
}
