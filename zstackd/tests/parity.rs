mod common;
use anyhow::Result;
use common::*;
use serde_json::{Value as V, json};
use std::fs;
use tempfile::TempDir;

fn normalize(text: &str, root: &TempDir) -> String {
    let clock =
        regex_lite::Regex::new(r"\d{4}-\d\d-\d\d(?:T\d\d:\d\d:\d\d\.\d{3}Z| \d\d:\d\d)").unwrap();
    clock
        .replace_all(text, "CLOCK")
        .replace(
            root.path().canonicalize().unwrap().to_str().unwrap(),
            "ROOT",
        )
        .replace(root.path().to_str().unwrap(), "ROOT")
}

fn receipt() -> V {
    json!({"contract_version":"1.0","task_id":"gold-task","step_id":"review-1","role":"reviewer","status":"changes_requested","git_evidence":{"repo":"demo","head_sha":SHA,"base_sha":"base","pr_url":PR,"changed_files":[],"working_tree_clean":true},"checks":[],"findings":[{"id":"F1","location":"test","summary":"example","severity":"major","status":"open"}],"open_risks":[],"next_recommendation":"inspect"})
}

#[test]
fn golden_lifecycle() -> Result<()> {
    let rs = fixture()?;
    for name in ["worker-receipt", "task-state"] {
        let file = format!("schemas/{name}.schema.json");
        let contract = |path| -> Result<V> { Ok(serde_json::from_slice(&fs::read(path)?)?) };
        assert_eq!(
            contract(rs.path().join(&file))?,
            contract(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(&file))?,
            "schema drift in {file}"
        );
    }
    {
        let dir = &rs;
        fs::write(dir.path().join("review.json"), receipt().to_string())?;
        fs::write(
            dir.path().join("wrapped.json"),
            json!({"structuredContent":{"output":receipt().to_string()}}).to_string(),
        )?;
        fs::create_dir_all(dir.path().join("memory/facts"))?;
        fs::write(
            dir.path().join("memory/facts/test.md"),
            "```yaml\nid: sample\nverified_at: 2020-01-01\nsummary: a|b\n```\n",
        )?;
    }
    // Captured from the last Node CLI, with the checkout and clocks normalized.
    let date = chrono::Utc::now();
    let golden: Vec<V> = serde_json::from_str(
        &include_str!("lifecycle.json")
            .replace("TODAY", &date.format("%Y-%m-%d").to_string())
            .replace("MONTH", &date.format("%Y-%m").to_string()),
    )?;
    let expected = std::cell::RefCell::new(golden.into_iter());
    let check = |value: &V, label: &str| {
        let next = expected.borrow_mut().next().unwrap();
        assert_eq!(*value, next, "{label}");
    };
    let run = |args: &[&str], code: i32| -> Result<V> {
        let output = rust(&rs).args(args).output()?;
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?} {} {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let text = normalize(std::str::from_utf8(&output.stdout)?, &rs);
        let value: V = if args[0] == "status" && !args.contains(&"--json") {
            json!(text)
        } else {
            serde_json::from_str(&text)?
        };
        check(&value, &args.join(" "));
        Ok(value)
    };
    let compare = |file: &str| -> Result<()> {
        let read = |root: &TempDir| -> Result<V> {
            let text = normalize(&fs::read_to_string(root.path().join(file))?, root);
            Ok(if file.ends_with("jsonl") {
                V::Array(
                    text.lines()
                        .map(serde_json::from_str)
                        .collect::<Result<_, _>>()?,
                )
            } else if file.ends_with(".json") {
                serde_json::from_str(&text)?
            } else {
                json!(text)
            })
        };
        check(&read(&rs)?, file);
        Ok(())
    };
    run(
        &[
            "init-task",
            "gold-task",
            "example",
            "Golden | Task",
            "--kind",
            "bug",
            "--severity",
            "P0",
            "--pr",
            PR,
            "--phase",
            "backlog",
            "--depends-on",
            "prior",
            "--has-migration",
        ],
        0,
    )?;
    compare("tasks/BACKLOG.md")?;
    run(&["active", "--live"], 0)?;
    run(
        &[
            "set-phase",
            "gold-task",
            "in_review",
            "--next",
            "review now",
        ],
        0,
    )?;
    run(&["active"], 0)?;
    run(&["status", "--json"], 0)?;
    run(&["status", "--all"], 0)?;
    run(
        &[
            "bind-thread",
            "gold-task",
            "implementer",
            "impl",
            "local",
            "model",
            "start",
        ],
        0,
    )?;
    run(
        &[
            "bind-thread",
            "gold-task",
            "implementer",
            "impl",
            "--note",
            "again",
        ],
        0,
    )?;
    for reused in [false, true] {
        assert_eq!(
            run(&["next-request-id", "gold-task", "r1", "key"], 0)?["reused"],
            reused
        );
    }
    run(
        &[
            "append-event",
            "gold-task",
            "heartbeat",
            r#"{"note":"alive"}"#,
        ],
        0,
    )?;
    run(
        &[
            "check-receipt",
            "gold-task",
            "review.json",
            "--pinned-sha",
            "moved",
            "--role",
            "implementer",
        ],
        1,
    )?;
    run(
        &[
            "check-receipt",
            "gold-task",
            "review.json",
            "--role",
            "reviewer",
            "--pinned-sha",
            SHA,
        ],
        0,
    )?;
    let ingest = [
        "ingest-receipt",
        "gold-task",
        "review-1",
        "--from-file",
        "wrapped.json",
        "--bind-role",
        "reviewer",
        "--thread-id",
        "review",
        "--provider",
        "local",
        "--phase",
        "in_review",
    ];
    run(&ingest, 0)?;
    assert_eq!(run(&ingest, 0)?["already_ingested"], true);
    run(&["merge-gate", "gold-task"], 1)?;
    run(
        &[
            "waive-finding",
            "gold-task",
            "F1",
            "--reason",
            "approved",
            "--approved-by",
            "test",
        ],
        0,
    )?;
    assert_eq!(run(&["merge-gate", "gold-task"], 0)?["eligible"], true);
    run(&["board"], 0)?;
    for path in [
        "tasks/BOARD.md",
        "tasks/active/gold-task/state.json",
        "tasks/active/gold-task/events.jsonl",
        "tasks/active/gold-task/receipts/review-1.json",
    ] {
        compare(path)?
    }
    let mut moved = receipt();
    moved["step_id"] = json!("impl-2");
    moved["role"] = json!("implementer");
    moved["status"] = json!("pass");
    moved["findings"] = json!([]);
    moved["git_evidence"]["head_sha"] = json!("b".repeat(40));
    {
        let dir = &rs;
        fs::write(dir.path().join("moved.json"), moved.to_string())?;
    }
    run(
        &[
            "ingest-receipt",
            "gold-task",
            "impl-2",
            "--from-file",
            "moved.json",
            "--pr-url",
            PR,
            "--phase",
            "merged_pending_release",
        ],
        0,
    )?;
    run(&["merge-gate", "gold-task"], 1)?;
    run(&["status"], 0)?;
    run(&["status", "--json", "--all"], 0)?;
    compare("tasks/active/gold-task/state.json")?;
    run(&["reindex"], 0)?;
    compare("memory/INDEX.md")?;
    run(&["check-secrets"], 0)?;
    {
        let dir = &rs;
        fs::write(
            dir.path().join("tasks/fake"),
            format!("ghp_{}", "a".repeat(26)),
        )?
    }
    run(&["check-secrets", "tasks"], 1)?;
    let result = run(&["archive-task", "gold-task", "all", "done"], 0)?;
    for name in ["state.json", "events.jsonl", "receipts/review-1.json"] {
        compare(&format!(
            "{}/{name}",
            result["archived_to"].as_str().unwrap()
        ))?
    }
    compare("tasks/BOARD.md")?;
    run(&["active"], 0)?;
    assert!(expected.borrow_mut().next().is_none());
    Ok(())
}

#[test]
fn reject_invalid_or_self_review_without_writes() -> Result<()> {
    let root = fixture()?;
    let run = |args: &[&str]| rust(&root).args(args).output().unwrap().status.success();
    assert!(run(&[
        "init-task",
        "gold-task",
        "example",
        "demo",
        "--pr",
        PR
    ]));
    assert!(run(&["bind-thread", "gold-task", "implementer", "impl"]));
    let dir = root.path().join("tasks/active/gold-task");
    let before = fs::read(dir.join("state.json"))?;
    let mut r = receipt();
    let ingest = [
        "ingest-receipt",
        "gold-task",
        "review-1",
        "--from-file",
        "input",
        "--head-sha",
        SHA,
        "--bind-role",
        "reviewer",
        "--thread-id",
    ];
    for (thread, value) in [
        ("impl", r.clone()),
        ("other", {
            r["unknown"] = json!(true);
            r
        }),
    ] {
        fs::write(root.path().join("input"), value.to_string())?;
        assert!(!run(&[ingest.as_slice(), &[thread]].concat()));
        assert_eq!(before, fs::read(dir.join("state.json"))?);
        assert!(!dir.join("receipts/review-1.json").exists());
    }
    Ok(())
}

#[test]
fn stdin_review_conflict_and_rebind() -> Result<()> {
    use std::process::Stdio;
    let root = fixture()?;
    let dir = root.path().join("tasks/active/gold-task");
    let run = |args: &[&str]| rust(&root).args(args).output().unwrap().status.success();
    assert!(run(&[
        "init-task",
        "gold-task",
        "example",
        "demo",
        "--pr",
        PR
    ]));
    let mut r = receipt();
    r["status"] = json!("pass");
    r["findings"] = json!([]);
    let input = root.path().join("stdin.json");
    let ingest = |r: &V| -> Result<bool> {
        fs::write(&input, json!({"output":r}).to_string())?;
        Ok(rust(&root)
            .args([
                "ingest-receipt",
                "gold-task",
                "review-1",
                "--head-sha",
                SHA,
                "--bind-role",
                "reviewer",
                "--thread-id",
                "review",
                "--phase",
                "ready_to_merge",
            ])
            .stdin(Stdio::from(fs::File::open(&input)?))
            .output()?
            .status
            .success())
    };
    assert!(ingest(&r)?);
    assert!(run(&["merge-gate", "gold-task"]));
    let before = fs::read(dir.join("events.jsonl"))?;
    r["next_recommendation"] = json!("changed");
    assert!(!ingest(&r)?);
    assert_eq!(before, fs::read(dir.join("events.jsonl"))?);
    assert!(run(&[
        "bind-thread",
        "gold-task",
        "reviewer",
        "review",
        "--note",
        "again"
    ]));
    let t: V = serde_json::from_slice(&fs::read(dir.join("state.json"))?)?;
    let reviewers = t["threads"]["reviewers"].as_array().unwrap();
    assert_eq!(reviewers.len(), 1);
    assert!(reviewers[0].get("callback_expected").is_none());
    Ok(())
}

#[test]
fn rejected_and_replayed_receipts_cannot_restore_a_revoked_review() -> Result<()> {
    let root = fixture()?;
    let dir = root.path().join("tasks/active/gold-task");
    let run = |args: &[&str]| rust(&root).args(args).output().unwrap();
    assert!(
        run(&["init-task", "gold-task", "example", "review", "--pr", PR])
            .status
            .success()
    );
    assert!(
        run(&["bind-thread", "gold-task", "implementer", "author"])
            .status
            .success()
    );
    let state = || fs::read(dir.join("state.json")).unwrap();
    let before = state();
    let mut r = receipt();
    r["status"] = json!("pass");
    r["findings"] = json!([]);
    let ingest = |data: &V, pin: &str| {
        fs::write(
            root.path().join("input.json"),
            json!({"output":data.to_string()}).to_string(),
        )
        .unwrap();
        run(&[
            "ingest-receipt",
            "gold-task",
            data["step_id"].as_str().unwrap(),
            "--from-file",
            "input.json",
            "--bind-role",
            "reviewer",
            "--thread-id",
            "independent",
            "--head-sha",
            pin,
            "--phase",
            "in_review",
            "--next-step",
            "gate",
            "--pr-url",
            PR,
        ])
    };
    let mut bad = r.clone();
    bad["checks"] = json!([{"result":"pass"}]);
    for rejected in [ingest(&bad, SHA), ingest(&r, &"c".repeat(40))] {
        assert!(!rejected.status.success());
        assert_eq!(state(), before);
        assert!(!dir.join("receipts/review-1.json").exists());
    }
    assert!(ingest(&r, SHA).status.success());
    let saved: V = serde_json::from_slice(&state())?;
    assert_eq!(saved["pull_request"], json!({"url":PR,"head_sha":SHA}));
    assert_eq!(saved["next_step"], "gate");
    let gate = &saved["gates"]["independent_review_pass"];
    assert_eq!(gate["satisfied"], true);
    assert_eq!(gate["reviewer_thread_id"], "independent");
    assert_eq!(gate["verified_head_sha"], SHA);
    let path = gate["receipt_path"].as_str().unwrap();
    assert_eq!(
        serde_json::from_slice::<V>(&fs::read(root.path().join(path))?)?,
        r
    );
    assert!(
        run(&[
            "check-receipt",
            "gold-task",
            path,
            "--pinned-sha",
            SHA,
            "--role",
            "reviewer"
        ])
        .status
        .success()
    );
    let mut blocked = r.clone();
    blocked["status"] = json!("blocked");
    blocked["step_id"] = json!("review-2");
    assert!(ingest(&blocked, SHA).status.success());
    let revoked = state();
    assert_eq!(
        serde_json::from_slice::<V>(&revoked)?["gates"]["independent_review_pass"]["satisfied"],
        false
    );
    assert_eq!(
        serde_json::from_slice::<V>(&ingest(&r, SHA).stdout)?["already_ingested"],
        true
    );
    assert_eq!(revoked, state());
    Ok(())
}
