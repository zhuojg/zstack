use crate::db::{list, s};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{Value as V, json};

pub fn blocking(f: &V) -> bool {
    f["status"] == "open" && matches!(s(&f["severity"]), "blocker" | "major")
}

pub fn check(c: &Connection, t: &V) -> Result<V> {
    let policy: String = c.query_row(
        "SELECT policy FROM projects WHERE slug=?",
        [s(&t["project_slug"])],
        |r| r.get(0),
    )?;
    let pr = &t["pull_request"];
    let head = &pr["head_sha"];
    let gates = &t["gates"];
    let rev = &gates["independent_review_pass"];
    let reviewer = &rev["reviewer_thread_id"];
    let mut errors = Vec::<String>::new();
    if s(head).is_empty() || s(&pr["url"]).is_empty() {
        errors.push("Missing pull_request.url or pull_request.head_sha in state.json".into())
    }
    if rev["satisfied"] != true {
        errors.push("Independent review gate is not satisfied".into())
    } else {
        if &rev["verified_head_sha"] != head {
            errors.push(format!(
                "Reviewed SHA ({}) !== current PR head_sha ({})",
                s(&rev["verified_head_sha"]),
                s(head)
            ))
        }
        if s(reviewer).is_empty() {
            errors.push("Missing reviewer_thread_id on independent_review_pass gate".into())
        } else if reviewer == &t["threads"]["implementer"]["thread_id"] {
            errors.push(
                "Role separation violation: reviewer_thread_id equals implementer.thread_id".into(),
            )
        }
        let path = s(&rev["receipt_path"]).trim_start_matches("./");
        if path.is_empty() {
            errors.push("Missing receipt_path on independent_review_pass gate".into())
        } else if let Some(r) = crate::db::values(
            c,
            "SELECT data FROM task_receipts WHERE path=? AND task_id=?",
            [path, s(&t["task_id"])],
        )?
        .first()
        {
            let waivers: Vec<_> = list(&gates["review_waivers"])
                .iter()
                .filter(|w| &w["head_sha"] == head)
                .map(|w| &w["finding_id"])
                .collect();
            let n = list(&r["findings"])
                .iter()
                .filter(|f| crate::gate::blocking(f) && !waivers.contains(&&f["id"]))
                .count();
            if r["status"] != "pass"
                && !(matches!(s(&r["status"]), "changes_requested" | "needs_human")
                    && !waivers.is_empty()
                    && n == 0)
            {
                errors.push(format!(
                    "Review receipt status is {}, expected \"pass\"",
                    r["status"]
                ))
            }
            if r["role"] != "reviewer" {
                errors.push(format!(
                    "Review receipt role is {}, expected \"reviewer\"",
                    r["role"]
                ))
            }
            if &r["git_evidence"]["head_sha"] != head {
                errors.push(format!(
                    "Review receipt head_sha ({}) !== PR head_sha ({})",
                    s(&r["git_evidence"]["head_sha"]),
                    s(head)
                ))
            }
            if n > 0 {
                errors.push(format!(
                    "Review receipt still has {n} open blocker/major findings"
                ))
            }
        } else {
            errors.push(format!("Referenced review receipt not found: {path}"))
        }
    }
    let auth = &gates["merge_authorization"];
    match policy.as_str() {
        "human_approval_required" => {
            if auth["approved"] != true || &auth["approved_head_sha"] != head {
                errors.push(
                    "Project policy requires explicit human merge approval for current head_sha"
                        .into(),
                )
            }
        }
        "auto_merge_on_gate_pass" => {}
        _ => errors.push(format!("Unsupported merge policy \"{policy}\"")),
    }
    Ok(if errors.is_empty() {
        json!({"eligible":true,"policy":policy,"task_id":t["task_id"],"pr_url":pr["url"],"approved_head_sha":head,"reviewer_thread_id":reviewer})
    } else {
        json!({"eligible":false,"policy":policy,"errors":errors})
    })
}
