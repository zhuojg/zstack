use anyhow::Result;
use serde_json::{Value as V, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

fn root() -> Result<TempDir> {
    let d = tempfile::tempdir_in("/tmp")?;
    fs::create_dir_all(d.path().join("projects/alpha"))?;
    fs::create_dir_all(d.path().join("tasks/active"))?;
    fs::write(
        d.path().join("projects/alpha/project.yaml"),
        "merge:\n  policy: human_approval_required\n",
    )?;
    Ok(d)
}
fn run(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zstackd"))
        .arg("--root")
        .arg(d)
        .args(args)
        .output()
        .unwrap()
}
fn ok(d: &Path, args: &[&str]) -> V {
    let output = run(d, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
#[test]
fn task_lifecycle_and_board() -> Result<()> {
    let tmp = root()?;
    let d = tmp.path();
    let init = [
        "init-task",
        "demo-123",
        "alpha",
        "test | bug",
        "--kind",
        "bug",
        "--phase",
        "backlog",
        "--owner",
        "team",
        "--severity",
        "P3",
        "--depends-on",
        "missing,missing",
        "--has-migration",
        "--lease-minutes",
        "30",
        "--pr",
        "https://github.com/example/repo/pull/7",
        "--next",
        "start",
    ];
    assert_eq!(ok(d, &init)["ok"], true);
    assert!(!run(d, &init).status.success());
    let queue = fs::read_to_string(d.join("tasks/BACKLOG.md"))?;
    assert!(queue.contains("test \\| bug") && queue.contains("等待: missing]"));
    let active = ok(d, &["active"]);
    assert_eq!(active[0]["bucket"], "team");
    assert_eq!(active[0]["priority"], "P2");
    assert_eq!(active[0]["depends_on"], json!(["missing"]));
    assert_eq!(active[0]["has_migration"], true);
    assert_eq!(ok(d, &["active", "--live"]), json!([]));
    let phase = ok(
        d,
        &[
            "set-phase",
            "demo-123",
            "implementing",
            "--priority",
            "P0",
            "--next-step",
            "work",
        ],
    );
    assert_eq!(phase["from"], "backlog");
    let board = fs::read_to_string(d.join("tasks/BOARD.md"))?;
    assert!(board.contains("P0 Bugs) (1)") && board.contains("DB · 🔒") && board.contains("[#7]"));
    assert_eq!(ok(d, &["board"])["active"], 1);
    assert_eq!(
        board.lines().skip(4).collect::<Vec<_>>(),
        fs::read_to_string(d.join("tasks/BOARD.md"))?
            .lines()
            .skip(4)
            .collect::<Vec<_>>()
    );
    let ev = ok(
        d,
        &["append-event", "demo-123", "heartbeat", r#"{"note":"ok"}"#],
    );
    assert_eq!(ev["note"], "ok");
    assert_eq!(ev["type"], "heartbeat");
    assert_eq!(
        fs::read_to_string(d.join("tasks/active/demo-123/events.jsonl"))?
            .lines()
            .count(),
        3
    );
    assert!(!run(d, &["set-phase", "demo-123", "oops"]).status.success());
    assert!(
        !run(d, &["append-event", "../escape", "event"])
            .status
            .success()
    );
    assert!(
        !run(d, &["serve", "--write", "--read-only", "--port", "0"])
            .status
            .success()
    );
    Ok(())
}
#[test]
fn receipt_requires_matching_evidence_before_pin_update() -> Result<()> {
    let tmp = root()?;
    let d = tmp.path();
    ok(
        d,
        &[
            "init-task",
            "demo-123",
            "alpha",
            "Review",
            "--pr",
            "https://github.com/example/repo/pull/7",
        ],
    );
    let file = d.join("tasks/active/demo-123/state.json");
    let original = fs::read(&file)?;
    let mut r = json!({"contract_version":"1.0","task_id":"demo-123","step_id":"r1","role":"reviewer","status":"pass","git_evidence":{"head_sha":"pin","base_sha":"base","working_tree_clean":true},"checks":[],"findings":[],"open_risks":[],"next_recommendation":"done"});
    let args = [
        "check-receipt",
        "demo-123",
        "receipt.json",
        "--pinned-sha",
        "pin",
        "--role",
        "reviewer",
    ];
    for (pointer, value) in [
        ("/git_evidence/head_sha", json!("moved")),
        ("/git_evidence/working_tree_clean", json!(false)),
        ("/checks", json!([{"result":"fail"}])),
        ("/findings", json!([{"severity":"major","status":"open"}])),
        ("/role", json!("implementer")),
    ] {
        let mut bad = r.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        fs::write(d.join("receipt.json"), bad.to_string())?;
        assert!(!run(d, &args).status.success(), "{pointer}");
        assert_eq!(fs::read(&file)?, original);
    }
    r["role"] = json!("investigator");
    fs::write(d.join("receipt.json"), r.to_string())?;
    assert!(!run(d, &args[..3]).status.success());
    r["role"] = json!("reviewer");
    fs::write(d.join("receipt.json"), r.to_string())?;
    assert_eq!(ok(d, &args)["head_sha"], "pin");
    assert_eq!(
        serde_json::from_slice::<V>(&fs::read(&file)?)?["pull_request"]["head_sha"],
        "pin"
    );
    Ok(())
}
#[test]
fn secrets_report_locations_only() -> Result<()> {
    let tmp = root()?;
    let d = tmp.path();
    let f = d.join("tasks/test");
    fs::write(&f, "mysql://sample:****@example.com\n")?;
    assert_eq!(ok(d, &["check-secrets", "tasks"])["hits"], json!([]));
    let fake = "A".repeat(26);
    fs::write(
        f,
        format!(
            "ghp_{fake}\ngithub_pat_{fake}\nsk-{fake}\nAKIA{}\n-----BEGIN {}-----\nBearer {fake}\n+86138{}\npostgres://example:{fake}@localhost\n?Signature={fake}\nhttps://example.com/?key={fake}",
            &fake[..16],
            "PRIVATE KEY",
            "0".repeat(8)
        ),
    )?;
    let output = run(d, &["check-secrets", "tasks"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&fake));
    let result: V = serde_json::from_slice(&output.stdout)?;
    assert_eq!(result["hits"].as_array().unwrap().len(), 10, "{result}");
    assert_eq!(result["hits"][9]["line"], 10);
    Ok(())
}

#[test]
fn secrets_and_doctor_skip_target_directories_but_scan_source_files() -> Result<()> {
    let tmp = root()?;
    let d = tmp.path();
    let deps = d.join("zstackd/target/debug/deps");
    fs::create_dir_all(&deps)?;
    let token = format!("ghp_{}", "x".repeat(25));
    fs::write(deps.join("libfixture.rmeta"), &token)?;
    let checks = [
        (&["check-secrets"][..], "/hits"),
        (&["doctor", "--json"][..], "/secrets/hits"),
    ];
    for (args, hits) in checks {
        let report = ok(d, args);
        assert_eq!(report["ok"], true);
        assert_eq!(report.pointer(hits), Some(&json!([])));
    }

    fs::write(d.join("zstackd/source.txt"), token)?;
    let expected = json!([{"file":"zstackd/source.txt","line":1,"rule":"GitHub PAT"}]);
    for (args, hits) in checks {
        let output = run(d, args);
        assert_eq!(output.status.code(), Some(1));
        let report: V = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["ok"], false);
        assert_eq!(report.pointer(hits), Some(&expected));
    }
    Ok(())
}

#[test]
fn doctor_reads_disk_without_opening_database_or_repairing_state() -> Result<()> {
    let tmp = root()?;
    let d = tmp.path();
    let mut t = json!({"schema_version":1,"project_slug":"alpha","task_id":"demo-123","title":"demo","phase":"in_progress","created_at":"2020-01-01T00:00:00Z","updated_at":"2020-01-01T00:00:00Z","threads":{},"gates":{},"pull_request":null,"open_risks":[],"idempotency_keys":{}});
    let dir = d.join("tasks/active/demo-123");
    let file = dir.join("state.json");
    fs::create_dir_all(&dir)?;
    fs::write(&file, t.to_string())?;
    let cmd = ["doctor", "--json"];
    let check = ok(d, &cmd);
    assert_eq!(check["active"], 1);
    assert!(check["warnings"].to_string().contains("missing lease"));
    t["lease_minutes"] = json!(5);
    fs::write(&file, t.to_string())?;
    assert!(
        ok(d, &cmd)["warnings"]
            .to_string()
            .contains("expired lease")
    );
    fs::write(
        dir.join("events.jsonl"),
        json!({"ts":chrono::Utc::now().to_rfc3339(),"type":"heartbeat"}).to_string(),
    )?;
    assert_eq!(ok(d, &cmd)["warnings"], json!([]));
    t["phase"] = json!("backlog");
    fs::write(&file, t.to_string())?;
    let check = ok(d, &cmd);
    assert_eq!(check["active"], 0);
    assert_eq!(check["backlog"], 1);
    t["open_risks"] = json!([1]);
    fs::write(&file, t.to_string())?;
    let other = d.join("tasks/active/another");
    fs::create_dir(&other)?;
    fs::write(other.join("state.json"), "{")?;
    fs::write(d.join("test.txt"), format!("ghp_{}", "x".repeat(25)))?;
    let report = run(d, &cmd);
    assert_eq!(report.status.code(), Some(1));
    let check: V = serde_json::from_slice(&report.stdout)?;
    assert_eq!(check["schema"], json!({"checked":2,"invalid":2}));
    assert_eq!(check["secrets"]["ok"], false);
    assert_eq!(fs::read_to_string(file)?, t.to_string());
    assert!(!d.join(".zstack-cache").exists());
    Ok(())
}

#[test]
fn doctor_rejects_unverified_or_drifted_merge() -> Result<()> {
    let tmp = root()?;
    let d = tmp.path();
    ok(
        d,
        &[
            "init-task",
            "demo-123",
            "alpha",
            "review",
            "--phase",
            "ready_to_merge",
        ],
    );
    let file = d.join("tasks/active/demo-123/state.json");
    let mut t: V = serde_json::from_slice(&fs::read(&file)?)?;
    let cmd = ["doctor", "--json"];
    assert!(!run(d, &cmd).status.success());
    let path = "tasks/active/demo-123/receipts/r1.json";
    let head = "a".repeat(40);
    t["pull_request"] = json!({"head_sha":head,"url":"https://example.test/pull/1"});
    t["gates"]["independent_review_pass"] = json!({"satisfied":true,"verified_head_sha":head,"reviewer_thread_id":"review","receipt_path":path});
    fs::write(&file, t.to_string())?;
    assert!(!run(d, &cmd).status.success());
    let mut receipt = json!({"contract_version":"1.0","task_id":"demo-123","step_id":"r1","role":"reviewer","status":"pass","git_evidence":{"repo":"demo","head_sha":head,"base_sha":"base","working_tree_clean":true,"changed_files":[]},"checks":[],"findings":[],"open_risks":[],"next_recommendation":"done"});
    fs::write(d.join(path), receipt.to_string())?;
    assert_eq!(ok(d, &cmd)["ok"], true);
    receipt["git_evidence"]["head_sha"] = json!("moved");
    fs::write(d.join(path), receipt.to_string())?;
    let report = run(d, &cmd);
    assert!(!report.status.success());
    assert!(String::from_utf8_lossy(&report.stdout).contains("receipt head_sha drift"));
    t["phase"] = json!("in_review");
    t["pull_request"]["head_sha"] = json!("changed");
    fs::write(&file, t.to_string())?;
    let report = run(d, &cmd);
    assert!(!report.status.success());
    assert!(String::from_utf8_lossy(&report.stdout).contains("head_sha drift"));
    Ok(())
}
