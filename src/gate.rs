//! `sieve review-gate` (REQ-040): may this pull request merge? A pure
//! evaluator over JSON the workflow fetched: the review verdict
//! (sieve.review.v1), the pull request (REST pulls/N), its reviews (REST
//! pulls/N/reviews, chronological), the repository's activity
//! (REST activity, every page and type) and, optionally, the rulesets.
//!
//! merge-on-green passes. owner-review passes only when the owner's latest
//! deciding review is APPROVED on the head commit, the author is not the
//! owner, the push that produced the head was not the owner's, and (when the
//! rulesets are given) nobody can bypass them. Approvals are never counted:
//! no review by anyone else matters. Missing or inconsistent data blocks.

use serde_json::{json, Value};
use std::process::ExitCode;

pub const SCHEMA: &str = "sieve.review-gate.v1";

pub struct Inputs<'a> {
    pub verdict: &'a Value,
    pub pr: &'a Value,
    pub reviews: &'a Value,
    pub activity: &'a Value,
    pub rulesets: Option<&'a Value>,
    pub owner: &'a str,
}

pub struct Decision {
    pub pass: bool,
    pub verdict: String,
    pub head: String,
    pub reasons: Vec<String>,
    pub notes: Vec<String>,
}

fn same_login(a: &str, b: &str) -> bool {
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

pub fn decide(i: &Inputs) -> Decision {
    let mut reasons = vec![];
    let mut notes = vec![];
    let head = i.pr["head"]["sha"].as_str().unwrap_or("").to_string();
    let verdict = i.verdict["verdict"].as_str().unwrap_or("").to_string();
    if head.len() != 40 {
        reasons.push("the pull request has no head SHA".into());
    }
    if i.verdict["schema"] != "sieve.review.v1" {
        reasons.push("the review verdict is not sieve.review.v1".into());
    }
    if i.verdict["head"].as_str() != Some(head.as_str()) {
        reasons.push(format!(
            "the review verdict is for {}, not the head {head}",
            i.verdict["head"].as_str().unwrap_or("(none)")
        ));
    }
    match verdict.as_str() {
        "merge-on-green" if reasons.is_empty() => {
            return Decision {
                pass: true,
                verdict,
                head,
                reasons,
                notes,
            }
        }
        "merge-on-green" | "owner-review" => {}
        v => reasons.push(format!("unknown review verdict `{v}`")),
    }
    if verdict == "owner-review" {
        // 1. the author
        let author = i.pr["user"]["login"].as_str().unwrap_or("");
        if author.is_empty() {
            reasons.push("the pull request has no author".into());
        } else if same_login(author, i.owner) {
            reasons.push(format!(
                "authored by the owner's account ({author}); agents open pull requests as an App"
            ));
        }
        // 2. who pushed the head: every push, force push or branch creation
        // whose result is the head (a branch created at its head records
        // only branch_creation). Any one of them by the owner blocks.
        let pushers: Vec<&str> = i
            .activity
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["after"].as_str() == Some(head.as_str()))
            .filter(|a| {
                matches!(
                    a["activity_type"].as_str(),
                    Some("push" | "force_push" | "branch_creation")
                )
            })
            .map(|a| a["actor"]["login"].as_str().unwrap_or(""))
            .collect();
        if pushers.is_empty() {
            reasons.push(format!("no recorded push produced the head {head}"));
        } else if pushers.iter().any(|p| p.is_empty()) {
            reasons.push(format!("a push of the head {head} has no actor"));
        } else if let Some(p) = pushers.iter().find(|p| same_login(p, i.owner)) {
            reasons.push(format!(
                "the head was pushed by the owner's account ({p}), who cannot approve their own push"
            ));
        } else {
            notes.push(format!("head pushed by {}", pushers.join(", ")));
        }
        // 3. the owner's latest deciding review; COMMENTED does not decide
        let Some(list) = i.reviews.as_array() else {
            reasons.push("the reviews are not a list".into());
            return Decision {
                pass: false,
                verdict,
                head,
                reasons,
                notes,
            };
        };
        let last = list.iter().rev().find(|r| {
            same_login(r["user"]["login"].as_str().unwrap_or(""), i.owner)
                && matches!(
                    r["state"].as_str(),
                    Some("APPROVED" | "CHANGES_REQUESTED" | "DISMISSED")
                )
        });
        match last {
            None => reasons.push(format!("no deciding review by the owner ({})", i.owner)),
            Some(r) if r["state"] != "APPROVED" => reasons.push(format!(
                "the owner's latest deciding review is {}",
                r["state"].as_str().unwrap_or("?")
            )),
            Some(r) if r["commit_id"].as_str() != Some(head.as_str()) => reasons.push(format!(
                "the owner approved {}, not the head {head}",
                r["commit_id"].as_str().unwrap_or("(none)")
            )),
            Some(_) => notes.push("approved by the owner on the head".into()),
        }
        let others = list
            .iter()
            .filter(|r| r["state"] == "APPROVED")
            .filter(|r| !same_login(r["user"]["login"].as_str().unwrap_or(""), i.owner))
            .count();
        if others > 0 {
            notes.push(format!(
                "{others} approval(s) by other accounts, not counted"
            ));
        }
        // 4. bypass actors
        match i.rulesets {
            None => notes.push("ruleset bypass actors not checked here".into()),
            Some(rs) => {
                let sets: Vec<&Value> = match rs {
                    Value::Array(a) => a.iter().collect(),
                    v => vec![v],
                };
                for s in sets {
                    match s["bypass_actors"].as_array() {
                        None => reasons.push(format!(
                            "ruleset `{}` does not list its bypass actors",
                            s["name"].as_str().unwrap_or("?")
                        )),
                        Some(b) if !b.is_empty() => reasons.push(format!(
                            "ruleset `{}` has {} bypass actor(s)",
                            s["name"].as_str().unwrap_or("?"),
                            b.len()
                        )),
                        Some(_) => {}
                    }
                }
            }
        }
    }
    Decision {
        pass: reasons.is_empty(),
        verdict,
        head,
        reasons,
        notes,
    }
}

fn load(path: Option<&str>, flag: &str) -> Result<Value, String> {
    let p = path.ok_or(format!("review-gate needs {flag} <file>"))?;
    let t = std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
    serde_json::from_str(&t).map_err(|e| format!("{p}: {e}"))
}

#[allow(clippy::too_many_arguments)]
pub fn cmd(
    verdict: Option<&str>,
    pr: Option<&str>,
    reviews: Option<&str>,
    activity: Option<&str>,
    rulesets: Option<&str>,
    owner: Option<&str>,
    format: Option<&str>,
) -> ExitCode {
    let format = format.unwrap_or("text");
    if !["json", "text"].contains(&format) {
        return crate::usage_error(&format!("unknown --format `{format}`"));
    }
    let Some(owner) = owner.filter(|o| !o.is_empty()) else {
        return crate::usage_error("review-gate needs --owner <login>");
    };
    let loaded = (|| {
        Ok::<_, String>((
            load(verdict, "--verdict")?,
            load(pr, "--pr")?,
            load(reviews, "--reviews")?,
            load(activity, "--activity")?,
            match rulesets {
                Some(r) => Some(load(Some(r), "--rulesets")?),
                None => None,
            },
        ))
    })();
    let (v, p, r, a, rs) = match loaded {
        Ok(x) => x,
        Err(e) => {
            eprintln!("sieve: review-gate refused: {e}");
            return ExitCode::from(3);
        }
    };
    let d = decide(&Inputs {
        verdict: &v,
        pr: &p,
        reviews: &r,
        activity: &a,
        rulesets: rs.as_ref(),
        owner,
    });
    let result = if d.pass { "pass" } else { "blocked" };
    if format == "json" {
        let out = json!({
            "schema": SCHEMA,
            "result": result,
            "verdict": d.verdict,
            "head": d.head,
            "reasons": d.reasons,
            "notes": d.notes,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        println!("review-gate: {result} ({})", d.verdict);
        for x in &d.reasons {
            println!("  blocked: {x}");
        }
        for x in &d.notes {
            println!("  note: {x}");
        }
    }
    if d.pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
