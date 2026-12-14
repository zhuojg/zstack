use crate::{V, db, group, ops, s, schema, secrets, write};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde_json::json;
use std::{fs, path::Path, process::ExitCode};

fn archived(dir: &Path) -> Result<usize> {
    let mut count = 0;
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let child = entry.path();
                count += if child.join("state.json").is_file() {
                    1
                } else {
                    archived(&child)?
                }
            }
        }
    }
    Ok(count)
}
fn lease(dir: &Path, t: &V) -> Result<()> {
    let minutes = t["lease_minutes"]
        .as_f64()
        .context("missing lease_minutes")?;
    let mut last = DateTime::parse_from_rfc3339(s(&t["updated_at"]))?.to_utc();
    let events = db::read(&dir.join("events.jsonl"))?;
    if let Some(line) = events.lines().rev().find(|x| !x.trim().is_empty()) {
        let e: V = serde_json::from_str(line)?;
        if let Ok(ts) = DateTime::parse_from_rfc3339(s(&e["ts"])) {
            last = last.max(ts.to_utc())
        }
    }
    let receipts = dir.join("receipts");
    if receipts.is_dir() && !receipts.is_symlink() {
        for file in fs::read_dir(receipts)? {
            let file = file?;
            if file.file_type()?.is_file()
                && file.path().extension().is_some_and(|ext| ext == "json")
            {
                last = last.max(file.metadata()?.modified()?.into())
            }
        }
    }
    ensure!(
        ((Utc::now() - last).num_milliseconds() as f64) < minutes * 60000.0,
        "expired lease ({minutes} min, last heartbeat {last})"
    );
    Ok(())
}
fn review(root: &Path, t: &V) -> Result<()> {
    let gate = &t["gates"]["independent_review_pass"];
    let id = s(&t["task_id"]);
    let head = s(&t["pull_request"]["head_sha"]);
    let verified = s(&gate["verified_head_sha"]);
    ensure!(
        !verified.is_empty() && !head.is_empty(),
        "missing verified review receipt or pinned SHA"
    );
    ensure!(head == verified, "head_sha drift ({verified} vs {head})");
    ensure!(
        head.len() == 40
            && head.bytes().all(|b| b.is_ascii_hexdigit())
            && !s(&t["pull_request"]["url"]).is_empty(),
        "invalid PR or pinned head_sha"
    );
    let path = s(&gate["receipt_path"]).trim_start_matches("./");
    ensure!(
        path.starts_with(&format!("tasks/active/{id}/receipts/")),
        "missing or invalid receipt_path"
    );
    write::safe(root, path)?;
    let r: V = serde_json::from_str(&db::read(&root.join(path))?)
        .context("missing or unreadable review receipt")?;
    ensure!(
        r["git_evidence"]["head_sha"] == head,
        "receipt head_sha drift"
    );
    ensure!(
        r["git_evidence"]["pr_url"].is_null()
            || r["git_evidence"]["pr_url"] == t["pull_request"]["url"],
        "receipt PR mismatch"
    );
    schema::validate(&r, &schema::RECEIPT, "receipt")?;
    let errors = ops::receipt_errors(&r, id, Some(head), Some("reviewer"));
    ensure!(errors.is_empty(), "{}", errors.join(", "));
    let reviewer = s(&gate["reviewer_thread_id"]);
    ensure!(
        !reviewer.is_empty() && t["threads"]["implementer"]["thread_id"] != reviewer,
        "missing independent reviewer"
    );
    ensure!(gate["satisfied"] == true, "review gate unsatisfied");
    let waived = db::list(&t["gates"]["review_waivers"])
        .iter()
        .filter(|w| w["head_sha"] == head)
        .collect::<Vec<_>>();
    ensure!(
        r["status"] == "pass"
            || (matches!(s(&r["status"]), "needs_human" | "changes_requested")
                && !waived.is_empty()
                && !db::list(&r["findings"])
                    .iter()
                    .any(|f| crate::gate::blocking(f)
                        && !waived.iter().any(|w| w["finding_id"] == f["id"]))),
        "review receipt not passed or waived"
    );
    Ok(())
}
fn inspect(root: &Path) -> Result<V> {
    let mut errors = vec![];
    let mut warnings = vec![];
    let mut active = 0;
    let mut backlog = 0;
    let mut invalid = 0;
    let mut checked = 0;
    let dir = root.join("tasks/active");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        checked += 1;
        let state = (|| -> Result<V> {
            let t = serde_json::from_str::<V>(&db::read(&path.join("state.json"))?)?;
            schema::validate(&t, &schema::STATE, "state")?;
            ensure!(t["task_id"] == id, "task_id differs from directory");
            Ok(t)
        })();
        let t = match state {
            Ok(t) => t,
            Err(e) => {
                invalid += 1;
                errors.push(format!("{id}: {e}"));
                continue;
            }
        };
        if t["phase"] == "backlog" {
            backlog += 1;
            continue;
        }
        active += 1;
        if matches!(group(&t), 1 | 2)
            && t["kind"] != "release"
            && let Err(e) = lease(&path, &t)
        {
            warnings.push(format!("{id}: {e}"))
        }
        if matches!(s(&t["phase"]), "in_review" | "ready_to_merge")
            && let Err(e) = review(root, &t)
        {
            let issues = if t["phase"] == "in_review"
                && t["gates"]["independent_review_pass"]["satisfied"] != true
                && t["gates"]["independent_review_pass"]["verified_head_sha"].is_null()
            {
                &mut warnings
            } else {
                &mut errors
            };
            issues.push(format!("{id}: {e}"))
        }
    }
    errors.sort();
    warnings.sort();
    Ok(
        json!({"active":active,"backlog":backlog,"archived":archived(&root.join("tasks/archive"))?,"schema":{"checked":checked,"invalid":invalid},"errors":errors,"warnings":warnings}),
    )
}
pub fn run(root: &Path, json: bool) -> Result<ExitCode> {
    let mut report = std::thread::scope(|scope| -> Result<V> {
        let scan = scope.spawn(|| secrets::scan(root, &[]));
        let mut report = inspect(root)?;
        report["secrets"] = scan.join().unwrap()?;
        Ok(report)
    })?;
    let ok = report["secrets"]["ok"] == true && db::list(&report["errors"]).is_empty();
    report["ok"] = json!(ok);
    if json {
        println!("{report:#}")
    } else {
        println!(
            "Active {} · Backlog {} · Archived {} · Schema {} checked, {} invalid",
            report["active"],
            report["backlog"],
            report["archived"],
            report["schema"]["checked"],
            report["schema"]["invalid"]
        );
        if report["secrets"]["ok"] == true {
            println!(
                "check-secrets OK ({} files)",
                report["secrets"]["scanned_files"]
            )
        } else {
            println!("check-secrets FAILED {}", report["secrets"]["hits"])
        }
        for key in ["errors", "warnings"] {
            for issue in db::list(&report[key]) {
                println!("{key}: {}", s(issue))
            }
        }
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
