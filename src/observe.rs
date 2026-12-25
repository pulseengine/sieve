//! `sieve observe`: the observed-miss counter (REQ-019). Given sieve's
//! verdict for a commit and the job conclusions of a run where every job ran
//! (on main, or every Nth merge-queue run), report each job that failed while
//! sieve would have skipped it: its classes, per the HAND-MAINTAINED
//! `[workflows.job_outputs]` map, were all false and run_all was false. A
//! field oracle beside plant's planted ones. Exit 0 no miss, 1 a miss,
//! 2 usage, 3 refused (unreadable input, or no gated job to judge).
//!
//! REQ-029: misses are reported as m of N, N being the jobs sieve would have
//! skipped that concluded (success or a failure) in the full run; a skipped
//! job that was cancelled or itself skipped is listed, not counted. When no
//! skipped job concluded, or one has no result at all, observe refuses.
//! With a consumer cost table the saving is an ESTIMATE by construction:
//! each skipped job's median cost, summed; a job without a cost is listed,
//! never counted as zero. The table also says whether a skipped job still
//! runs before merge (merge queue) or only after it.

use crate::config::Config;
use serde_json::{json, Value};
use std::process::ExitCode;

/// A conclusion that says nothing about what the job would have found.
fn undecided(conclusion: &str) -> bool {
    let c = [
        "",
        "cancelled",
        "skipped",
        "neutral",
        "stale",
        "action_required",
    ];
    c.contains(&conclusion)
}

/// A job conclusion that means the job found a problem: any word that is not
/// known to mean something else.
fn failed(conclusion: &str) -> bool {
    conclusion != "success" && !undecided(conclusion)
}

/// A map entry for a job name, allowing a matrix suffix
/// ("Test (ubuntu-24.04)" matches "Test").
fn by_job<'a, V>(map: &'a std::collections::BTreeMap<String, V>, name: &str) -> Option<&'a V> {
    map.get(name).or_else(|| {
        // `Build (linux)` is a row of `Build`; in `ci / Build` either part, the
        // calling job or the called one, may be on the map
        let plain = |n: &str| map.get(n.split_once(" (").map_or(n, |(b, _)| b));
        plain(name).or_else(|| {
            name.split(" / ")
                .find_map(|p| map.get(p).or_else(|| plain(p)))
        })
    })
}

/// The classes of each entry of the map this job can belong to: in `ci / Build`
/// the calling job and the called one may both be there.
fn classes_of<'a>(cfg: &'a Config, name: &str) -> Vec<&'a Vec<String>> {
    let map = &cfg.workflows.job_outputs;
    match map.get(name) {
        Some(c) => vec![c],
        None => name.split(" / ").filter_map(|p| by_job(map, p)).collect(),
    }
}

struct Costs {
    merge_queue: bool,
    jobs: std::collections::BTreeMap<String, f64>,
}

fn load_costs(v: &Value, p: &str) -> Result<Costs, String> {
    if v["schema"] != "sieve.costs.v1" {
        return Err(format!("{p}: schema must be sieve.costs.v1"));
    }
    let merge_queue = v["merge_queue"]
        .as_bool()
        .ok_or(format!("{p}: merge_queue (true or false) is required"))?;
    let mut jobs = std::collections::BTreeMap::new();
    for (k, c) in v["jobs"]
        .as_object()
        .ok_or(format!("{p}: jobs must be an object"))?
    {
        match c.as_f64() {
            Some(m) if m.is_finite() && m >= 0.0 => {
                jobs.insert(k.clone(), m);
            }
            _ => {
                return Err(format!(
                    "{p}: jobs.\"{k}\" must be a non-negative number of minutes"
                ))
            }
        }
    }
    Ok(Costs { merge_queue, jobs })
}

pub fn cmd(
    verdict: Option<&str>,
    results: Option<&str>,
    costs: Option<&str>,
    format: Option<&str>,
    cfg: &Config,
) -> ExitCode {
    let format = format.unwrap_or("text");
    if !["json", "text"].contains(&format) {
        crate::log::err!("sieve: unknown --format `{format}`");
        return ExitCode::from(2);
    }
    let (Some(vp), Some(rp)) = (verdict, results) else {
        crate::log::err!(
            "sieve: observe needs --verdict <classify.json> and --results <jobs.json>"
        );
        return ExitCode::from(2);
    };
    let load = |p: &str| -> Result<Value, String> {
        let t = std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
        serde_json::from_str(&t).map_err(|e| format!("{p}: {e}"))
    };
    let (v, r) = match (load(vp), load(rp)) {
        (Ok(v), Ok(r)) => (v, r),
        (Err(e), _) | (_, Err(e)) => {
            crate::log::err!("sieve observe: refused: {e}");
            return ExitCode::from(3);
        }
    };
    let costs = match costs.map(|p| load(p).and_then(|c| load_costs(&c, p))) {
        None => None,
        Some(Ok(c)) => Some(c),
        Some(Err(e)) => {
            crate::log::err!("sieve observe: refused: {e}");
            return ExitCode::from(3);
        }
    };
    if v["schema"] != crate::CLASSIFY_SCHEMA {
        crate::log::err!(
            "sieve observe: refused: {vp} is not a {} verdict",
            crate::CLASSIFY_SCHEMA
        );
        return ExitCode::from(3);
    }
    // Either [{name, conclusion}] or the API's {"jobs": [...]}.
    let jobs: Vec<&Value> = match (&r, r.get("jobs")) {
        (Value::Array(a), _) => a.iter().collect(),
        (_, Some(Value::Array(a))) => a.iter().collect(),
        _ => {
            crate::log::err!("sieve observe: refused: {rp} holds no job list");
            return ExitCode::from(3);
        }
    };
    // one page of the jobs API is not the run
    if r.get("total_count")
        .is_some_and(|n| n.as_u64() != Some(jobs.len() as u64))
    {
        crate::log::err!(
            "sieve observe: refused: {rp} holds {} of {} jobs; fetch every page",
            jobs.len(),
            r["total_count"]
        );
        return ExitCode::from(3);
    }
    let mut ids = std::collections::BTreeSet::new();
    let broken = jobs.iter().find_map(|j| {
        let known = |c: &Value| c.is_string() || c.is_null();
        if !j["name"].is_string() || !j.get("conclusion").is_some_and(known) {
            Some("an entry without a name or a conclusion")
        } else if j.get("id").is_some_and(|i| !ids.insert(i.to_string())) {
            Some("the same job twice; fetch every page once")
        } else {
            None
        }
    });
    if let Some(why) = broken {
        crate::log::err!("sieve observe: refused: {rp} holds {why}");
        return ExitCode::from(3);
    }
    let run_all = v["run_all"] == true;
    // A class the verdict does not name would count as selected and hide a miss.
    let missing = cfg
        .workflows
        .job_outputs
        .values()
        .flatten()
        .find(|c| !v["classes"][c.as_str()].is_boolean());
    if !v["run_all"].is_boolean() || missing.is_some() {
        crate::log::err!(
            "sieve observe: refused: {vp} has no {}",
            missing.map_or("run_all".to_string(), |c| format!("verdict for class {c}"))
        );
        return ExitCode::from(3);
    }
    let selected = |c: &str| v["classes"].get(c).and_then(Value::as_bool).unwrap_or(true);
    let (mut gated, mut gated_failed, mut failed_total) = (0usize, 0usize, 0usize);
    let mut misses = Vec::new();
    let (mut compared, mut uncompared, mut uncosted) = (0usize, Vec::new(), Vec::new());
    let mut saved = 0.0f64;
    for j in &jobs {
        let name = j["name"].as_str().unwrap_or("");
        // the REST API writes `failure`, GraphQL and gh `FAILURE`
        let concl = &j["conclusion"].as_str().unwrap_or("").to_ascii_lowercase()[..];
        let is_failed = failed(concl);
        failed_total += usize::from(is_failed);
        let entries = classes_of(cfg, name);
        if entries.is_empty() {
            continue; // ungated: it ran anyway
        }
        gated += 1;
        gated_failed += usize::from(is_failed);
        let would_skip = !run_all && entries.iter().any(|e| e.iter().all(|c| !selected(c)));
        let classes: Vec<&String> = entries.into_iter().flatten().collect();
        if !would_skip {
            continue;
        }
        if undecided(concl) {
            uncompared.push(json!({"job": name, "conclusion": concl}));
            continue;
        }
        compared += 1;
        if let Some(c) = &costs {
            match by_job(&c.jobs, name) {
                Some(m) => saved += m,
                None => uncosted.push(name.to_string()),
            }
        }
        if is_failed {
            misses.push(json!({"job": name, "conclusion": concl, "classes": classes}));
        }
    }
    // `Build` of the map also stands for the rows `Build (linux)`
    let absent: Vec<&String> = cfg
        .workflows
        .job_outputs
        .keys()
        .filter(|k| {
            !jobs.iter().any(|j| {
                let n = j["name"].as_str().unwrap_or("");
                n.split(" / ")
                    .any(|p| p == k.as_str() || p.starts_with(&format!("{k} (")))
                    || n == k.as_str()
            })
        })
        .collect();
    let skips = |k: &str| !run_all && cfg.workflows.job_outputs[k].iter().all(|c| !selected(c));
    let refused = if gated == 0 {
        Some("no job matches [workflows.job_outputs]")
    } else if absent.iter().any(|k| skips(k)) {
        Some("a job sieve would have skipped has no result")
    } else if compared == 0 && !uncompared.is_empty() {
        Some("no job sieve would have skipped has concluded")
    } else {
        None
    };
    if format == "json" {
        let out = json!({
            "schema": crate::OBSERVE_SCHEMA,
            "verdict_run_all": run_all,
            "jobs": jobs.len(),
            "gated_jobs": gated,
            "failed_jobs": failed_total,
            "gated_failed_jobs": gated_failed,
            "misses": misses,
            "jobs_without_result": absent,
            "compared_skipped_jobs": compared,
            "uncompared_skipped_jobs": uncompared,
            "estimated_saved_runner_minutes": costs.as_ref().map(|_| saved),
            "uncosted_skipped_jobs": uncosted,
            "skipped_jobs_run_before_merge": costs.as_ref().map(|c| c.merge_queue),
            "refused": refused.is_some(),
        });
        println!("{}", crate::log::json(&out));
    } else {
        for a in &absent {
            crate::log::out!("  no result for {a}: not compared");
        }
        for m in &misses {
            crate::log::out!(
                "  MISS {} ({}): sieve selected none of {}",
                m["job"].as_str().unwrap_or(""),
                m["conclusion"].as_str().unwrap_or(""),
                m["classes"]
            );
        }
        if let Some(c) = &costs {
            crate::log::out!(
                "  estimated saving {saved} runner-min (median cost per skipped job; {} uncosted); skipped jobs run {} merge",
                uncosted.len(),
                if c.merge_queue { "before" } else { "only after" }
            );
        }
        crate::log::out!(
            "  {} job(s), {} gated, {} failed ({} gated); {} of {} skipped job(s) observed as misses ({} uncompared){}",
            jobs.len(),
            gated,
            failed_total,
            gated_failed,
            misses.len(),
            compared,
            uncompared.len(),
            refused.map_or(String::new(), |why| format!("; refused: {why}"))
        );
    }
    if !misses.is_empty() {
        ExitCode::from(1)
    } else if refused.is_some() {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}
