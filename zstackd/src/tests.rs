use super::*;
use reqwest::Client;
use serde_json::json;
use std::{fs, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

pub(crate) fn fixture() -> Result<(TempDir, App)> {
    let tmp = tempfile::Builder::new()
        .prefix("zstackd-test-")
        .tempdir_in("/tmp")?;
    let root = tmp.path().canonicalize()?;
    fs::create_dir_all(root.join("projects/demo"))?;
    fs::create_dir_all(root.join("tasks/active"))?;
    fs::write(
        root.join("projects/demo/project.yaml"),
        "rules:\n  merge:\n    policy: human_approval_required\n  deploy:\n    policy: forbidden_by_default\n",
    )?;
    let mut c = db::open(&root, &root.join(".zstack-cache/zstack.db"))?;
    db::sync(&mut c, &root)?;
    let app = App {
        root,
        db: Arc::new(Mutex::new(c)),
        poller: Arc::default(),
        outbox: Arc::default(),
        changes: broadcast::channel(16).0,
        write: true,
    };
    Ok((tmp, app))
}
fn sample() -> V {
    json!({"task_id":"demo-test","title":"<strong>alpha</strong>","project_slug":"demo","phase":"backlog","next_step":"inspect"})
}
#[test]
fn storage_round_trip() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(&app, &sample(), true)?;
    assert!(write::change(&app, &sample(), true).is_err());
    assert!(write::change(&app, &json!({"task_id":"../bad","phase":"intake"}), true).is_err());
    write::change(
        &app,
        &json!({"task_id":"demo-test","phase":"reviewing","next_step":"beta"}),
        false,
    )?;
    let dir = app.root.join("tasks/active/demo-test");
    let state: V = serde_json::from_str(&db::read(&dir.join("state.json"))?)?;
    assert_eq!(state["phase"], "reviewing");
    assert_eq!(state["next_step"], "beta");
    assert_eq!(db::read(&dir.join("events.jsonl"))?.lines().count(), 2);
    let mut c = app.conn();
    assert_eq!(db::strings(&c, "PRAGMA journal_mode", [])?[0], "wal");
    for _ in 0..2 {
        db::sync(&mut c, &app.root)?
    }
    assert_eq!(db::search(&c, "be", "demo", false)?.len(), 1);
    assert!(db::search(&c, "inspect", "", true)?.is_empty());
    assert_eq!(
        db::strings(&c, "SELECT data FROM task_events", [])?.len(),
        2
    );
    fs::create_dir_all(app.root.join("tasks/archive/month"))?;
    fs::rename(&dir, app.root.join("tasks/archive/month/demo-test"))?;
    fs::write(
        app.root.join("tasks/BACKLOG.md"),
        "| [`other`](./active/other/state.json) | `demo` | P2 | `legacy` | todo |",
    )?;
    db::sync(&mut c, &app.root)?;
    assert_eq!(db::search(&c, "alpha", "", true)?[0]["in_archive"], 1);
    assert!(db::search(&c, "alpha", "", false)?.is_empty());
    assert_eq!(db::search(&c, "legacy", "", true)?.len(), 1);
    Ok(())
}
#[test]
fn projection_rolls_back_on_bad_events() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(&app, &sample(), true)?;
    let dir = app.root.join("tasks/active/demo-test");
    let old = db::read(&dir.join("state.json"))?;
    fs::write(dir.join("events.jsonl"), "{broken")?;
    assert!(
        write::change(
            &app,
            &json!({"task_id":"demo-test","phase":"closed"}),
            false
        )
        .is_err()
    );
    assert_eq!(db::read(&dir.join("state.json"))?, old);
    assert_eq!(db::read(&dir.join("events.jsonl"))?, "{broken");
    assert_eq!(db::state(&app.conn(), "demo-test")?["phase"], "backlog");
    Ok(())
}
#[test]
fn recovery_after_interruption() -> Result<()> {
    let (_tmp, app) = fixture()?;
    let cache = app.root.join(".zstack-cache");
    fs::write(cache.join("inbox.jsonl"), "partial")?;
    fs::write(
        cache.join("zstackd-undo.json"),
        json!({"id":"uncommitted","files":{".zstack-cache/inbox.jsonl":"original"}}).to_string(),
    )?;
    write::recover(&app.conn(), &app.root)?;
    assert_eq!(db::read(&cache.join("inbox.jsonl"))?, "original");
    Ok(())
}
#[test]
fn gate_requires_separation_waiver_and_current_approval() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(&app, &sample(), true)?;
    let mut c = app.conn();
    let mut t = db::state(&c, "demo-test")?;
    let path = "tasks/active/demo-test/receipts/review.json";
    t["pull_request"] = json!({"url":"https://github.com/example/demo/pull/1","head_sha":"new"});
    t["threads"]["implementer"] = json!({"thread_id":"impl"});
    t["gates"]["independent_review_pass"] = json!({"satisfied":true,"verified_head_sha":"new","reviewer_thread_id":"review","receipt_path":path});
    fs::write(app.root.join(path),json!({"role":"reviewer","status":"changes_requested","git_evidence":{"head_sha":"new"},"findings":[{"id":"f1","severity":"major","status":"open"}]}).to_string())?;
    db::sync(&mut c, &app.root)?;
    assert_eq!(gate::check(&c, &t)?["eligible"], false);
    t["gates"]["merge_authorization"] = json!({"approved":true,"approved_head_sha":"new"});
    t["gates"]["review_waivers"] = json!([{"finding_id":"f1","head_sha":"old"}]);
    assert_eq!(gate::check(&c, &t)?["eligible"], false);
    t["gates"]["review_waivers"][0]["head_sha"] = json!("new");
    assert_eq!(gate::check(&c, &t)?["eligible"], true);
    t["gates"]["independent_review_pass"]["reviewer_thread_id"] = json!("impl");
    assert_eq!(gate::check(&c, &t)?["eligible"], false);
    t["gates"]["independent_review_pass"]["reviewer_thread_id"] = json!("review");
    t["pull_request"]["head_sha"] = json!("moved");
    assert_eq!(gate::check(&c, &t)?["eligible"], false);
    Ok(())
}
async fn serve(app: App) -> Result<(String, tokio::task::JoinHandle<std::io::Result<()>>)> {
    let sock = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", sock.local_addr()?);
    Ok((
        base,
        tokio::spawn(topcoat::serve_until(
            sock,
            web::router(app),
            std::future::pending(),
        )),
    ))
}
#[tokio::test]
async fn topcoat_http() -> Result<()> {
    let (_tmp, app) = fixture()?;
    let (base, server) = serve(app.clone()).await?;
    let client = Client::new();
    client
        .post(format!("{base}/api/tasks"))
        .header("x-zstackd", "1")
        .json(&sample())
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        client
            .get(&base)
            .header("host", "example.invalid")
            .send()
            .await?
            .status(),
        403
    );
    let page = client
        .get(&base)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        page.contains("::topcoat::signal")
            && page.contains("/shards/tasks")
            && page.contains("/shards/detail")
            && page.contains("/shards/live-badge")
            && page.contains("/theme.css")
            && page.contains("Mission Control")
            && !page.contains("/app.js")
    );
    let css = client
        .get(format!("{base}/theme.css"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(css.contains("html.dark") && css.contains(".drawer-panel"));
    let badge = client
        .post(format!("{base}/shards/live-badge"))
        .header("x-topcoat-identity", "A".repeat(22))
        .json(&json!({"args":[],"signals":{}}))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(badge.contains("status-pill"));
    let sig_id = "AAAAAAAAAAAAAAAAAAAAAA";
    let html = client
        .post(format!("{base}/shards/tasks"))
        .header("x-topcoat-identity", sig_id)
        .json(&json!({
            "args": [
                "alpha",
                "demo",
                "Backlog",
                {"t": "Signal", "id": sig_id, "v": "Backlog"},
                {"t": "Signal", "id": "BBBBBBBBBBBBBBBBBBBBBB", "v": ""}
            ],
            "signals": {}
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        html.contains("demo-test") && html.contains("&lt;strong&gt;") && html.contains("tab-count")
    );
    let drawer = client
        .post(format!("{base}/shards/detail"))
        .header("x-topcoat-identity", sig_id)
        .json(&json!({
            "args": [
                "demo-test",
                {"t": "Signal", "id": "BBBBBBBBBBBBBBBBBBBBBB", "v": "demo-test"}
            ],
            "signals": {}
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        drawer.contains("demo-test")
            && drawer.contains("Current Focus")
            && drawer.contains("Merge Gate:")
            && drawer.contains("Edit Next Step")
            && drawer.contains("Threads &amp; Diagnostics")
            && drawer.contains("Receipts")
            && drawer.contains("Timeline")
            && drawer.contains("<details class=\"disclosure\"")
            && !drawer.contains("<iframe")
    );
    let created: V = client
        .post(format!("{base}/rpc/create_task"))
        .json(&json!([
            "demo",
            "demo-rpc",
            "RPC Task",
            "P0",
            "intake",
            "verify rpc"
        ]))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(created["ok"], "demo-rpc");
    let updated: V = client
        .post(format!("{base}/rpc/update_task"))
        .json(&json!([
            "demo-rpc",
            "in_progress",
            "updated via topcoat rpc"
        ]))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(updated["ok"], "Saved");
    assert_eq!(db::state(&app.conn(), "demo-rpc")?["phase"], "in_progress");
    assert_eq!(db::state(&app.conn(), "demo-rpc")?["priority"], "P0");
    let checked: V = client
        .post(format!("{base}/rpc/request_check"))
        .json(&json!(["demo-rpc"]))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(checked["ok"].as_str().unwrap_or("").contains("delivery="));
    for path in [
        "api/detail?id=demo-test",
        "task?id=demo-test",
        "api/search?q=alpha",
    ] {
        let html = client
            .get(format!("{base}/{path}"))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        assert!(html.contains("demo-test"))
    }
    let res = client
        .post(format!("{base}/api/phase"))
        .json(&sample())
        .send()
        .await?;
    assert_eq!(res.status(), 403);
    server.abort();
    Ok(())
}
#[tokio::test]
async fn readonly_http_denies_writes() -> Result<()> {
    let (_tmp, mut app) = fixture()?;
    app.write = false;
    let (base, server) = serve(app.clone()).await?;
    for route in ["tasks", "phase", "actions"] {
        let res = Client::new()
            .post(format!("{base}/api/{route}"))
            .header("x-zstackd", "1")
            .json(&sample())
            .send()
            .await?;
        assert_eq!(res.status(), 403);
    }
    for (rpc, body) in [
        (
            "create_task",
            json!(["demo", "demo-test", "Title", "P1", "intake", "next"]),
        ),
        ("update_task", json!(["demo-test", "in_progress", "next"])),
        ("set_phase", json!(["demo-test", "in_progress"])),
        ("request_check", json!(["demo-test"])),
    ] {
        let res = Client::new()
            .post(format!("{base}/rpc/{rpc}"))
            .json(&body)
            .send()
            .await?;
        assert_eq!(res.status(), 403);
    }
    assert!(!app.root.join("tasks/active/demo-test").exists());
    server.abort();
    Ok(())
}
#[tokio::test]
async fn watcher_to_native_sse() -> Result<()> {
    let (_tmp, app) = fixture()?;
    let _watch = jobs::watch(app.clone())?;
    let (base, server) = serve(app.clone()).await?;
    let mut resp = Client::new()
        .get(format!("{base}/api/events"))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    assert!(String::from_utf8_lossy(&resp.chunk().await?.unwrap()).contains("ready"));
    let dir = app.root.join("tasks/active/demo-test");
    fs::create_dir(&dir)?;
    fs::write(dir.join("state.json"), sample().to_string())?;
    let update = timeout(Duration::from_secs(5), resp.chunk())
        .await??
        .unwrap();
    assert!(String::from_utf8_lossy(&update).contains("refresh"));
    assert_eq!(db::state(&app.conn(), "demo-test")?["phase"], "backlog");
    server.abort();
    Ok(())
}
#[tokio::test]
async fn webhook_signed_exact_bytes() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(&app, &sample(), true)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let key = uuid::Uuid::new_v4().to_string();
    let url = format!("http://{}", listener.local_addr()?);
    fs::write(
        app.root.join(".zstack-cache/webhook.json"),
        json!({"secret":key,"webhook_url":url}).to_string(),
    )?;
    let recv = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut data = vec![0; 8192];
        let mut n = 0;
        loop {
            let got = socket.read(&mut data[n..]).await?;
            ensure!(got > 0, "unexpected EOF");
            n += got;
            let msg = String::from_utf8_lossy(&data[..n]);
            if let Some((h, body)) = msg.split_once("\r\n\r\n") {
                let count: usize = h
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()?;
                if body.len() < count {
                    continue;
                }
                assert!(h.contains(&format!("x-zstack-signature: {}", write::sign(&key, body))));
                assert_eq!(
                    serde_json::from_str::<V>(body)?["action"]["kind"],
                    "check_status"
                );
                socket.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").await?;
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    });
    let (base, server) = serve(app.clone()).await?;
    let a: V = Client::new()
        .post(format!("{base}/api/actions"))
        .header("x-zstackd", "1")
        .json(&sample())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(a["delivery"], "t3-webhook");
    recv.await??;
    server.abort();
    assert_eq!(
        db::read(&app.root.join(".zstack-cache/inbox.jsonl"))?
            .lines()
            .count(),
        2
    );
    assert_eq!(
        db::strings(&app.conn(), "SELECT id FROM inbox_actions", [])?.len(),
        1
    );
    Ok(())
}

#[test]
fn incremental_retries_moves_and_removals() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(&app, &sample(), true)?;
    let dir = app.root.join("tasks/active/demo-test");
    db::incremental(&app)?;
    assert!(!db::incremental(&app)?);
    app.conn().execute_batch("CREATE TEMP TRIGGER untouched BEFORE DELETE ON tasks WHEN old.task_id='demo-test' BEGIN SELECT RAISE(ABORT,'rewrote unchanged task'); END;")?;
    let md = app.root.join("tasks/BACKLOG.md");
    fs::write(&md, "| [`demo-md`](link) | demo | P2 | legacy | note |")?;
    assert!(db::incremental(&app)?);
    assert_eq!(db::search(&app.conn(), "legacy", "", true)?.len(), 1);
    app.conn().execute_batch("DROP TRIGGER untouched")?;
    fs::write(&md, "")?;
    let receipt = dir.join("receipts/r.json");
    fs::write(&receipt, "{")?;
    assert!(db::incremental(&app).is_err());
    assert!(db::incremental(&app).is_err());
    assert!(db::state(&app.conn(), "demo-md").is_ok());
    fs::write(&receipt, r#"{"role":"reviewer"}"#)?;
    fs::write(dir.join("events.jsonl"), "{\"type\":\"tick\"}\n")?;
    assert!(db::incremental(&app)?);
    assert!(db::state(&app.conn(), "demo-md").is_err());
    assert_eq!(
        db::values(&app.conn(), "SELECT data FROM task_events", [])?[0]["type"],
        "tick"
    );
    assert_eq!(
        db::values(&app.conn(), "SELECT data FROM task_receipts", [])?[0]["role"],
        "reviewer"
    );
    let archive = app.root.join("tasks/archive/demo-test");
    fs::create_dir_all(archive.parent().unwrap())?;
    fs::rename(dir, &archive)?;
    assert!(db::incremental(&app)?);
    assert!(db::search(&app.conn(), "alpha", "", false)?.is_empty());
    fs::remove_dir_all(archive)?;
    assert!(db::incremental(&app)?);
    assert!(db::search(&app.conn(), "alpha", "", true)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn timer_sync_without_native_watcher() -> Result<()> {
    let (_tmp, app) = fixture()?;
    drop(jobs::watch(app.clone())?);
    let mut updates = app.changes.subscribe();
    let dir = app.root.join("tasks/active/demo-test");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("state.json"), sample().to_string())?;
    timeout(Duration::from_secs(4), updates.recv()).await??;
    assert_eq!(db::state(&app.conn(), "demo-test")?["phase"], "backlog");
    Ok(())
}

fn review_fixture(app: &App) -> Result<V> {
    let dir = app.root.join("tasks/active/demo-review");
    fs::create_dir_all(&dir)?;
    let t = json!({"task_id":"demo-review","project_slug":"demo","title":"PR review","phase":"reviewing","priority":"P1","updated_at":"2020-01-01T00:00:00Z","threads":{"reviewers":[{"thread_id":"old","settled":true},{"thread_id":"live","status":"running"}]},"pull_request":{"url":"https://github.com/Example/Repo/pull/7","head_sha":"a".repeat(40)}});
    fs::write(dir.join("state.json"), t.to_string())?;
    db::sync(&mut app.conn(), &app.root)?;
    Ok(t)
}

#[cfg(unix)]
#[tokio::test]
async fn github_cache_triage_and_live_shards() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, mut app) = fixture()?;
    let t = review_fixture(&app)?;
    let exe = app.root.join("gh-fixture");
    let data = json!({"state":"OPEN","mergeable":"CONFLICTING","headRefOid":"b".repeat(40),"reviewDecision":"CHANGES_REQUESTED","statusCheckRollup":[{"status":"IN_PROGRESS"},{"conclusion":"FAILURE"}]});
    fs::write(
        &exe,
        format!(
            "#!/bin/sh\ntest \"$1 $2 $3 $4\" = 'pr view https://github.com/example/repo/pull/7 --json' || exit 1\necho '{data}'\n"
        ),
    )?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    let mut rx = app.changes.subscribe();
    pr::refresh(&app, &json!({}), &exe).await?;
    rx.try_recv()?;
    pr::refresh(&app, &json!({}), &exe).await?;
    assert!(rx.try_recv().is_err());
    fs::remove_file(&exe)?;
    assert!(pr::refresh(&app, &json!({}), &exe).await.is_err());
    let m = ui::metrics(&app.conn())?;
    assert_eq!((m.workers, m.stale, m.conflicts), (1, 1, 1));
    let payload = json!({"task_id":"demo-review","kind":"approve_merge","head_sha":t["pull_request"]["head_sha"],"pr_url":t["pull_request"]["url"]});
    assert!(write::enqueue(&app, payload, false).is_err());
    app.write = false;
    let (base, server) = serve(app.clone()).await?;
    let client = Client::new();
    let page = client
        .get(&base)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    for text in [
        "Keyboard shortcuts",
        "ArrowDown",
        "ArrowUp",
        "Enter",
        "Escape",
        "meta_key",
        "ctrl_key",
        "Triage",
        "/shards/telemetry",
        "Sync Now",
        "/rpc/sync_now",
    ] {
        assert!(page.contains(text), "{text}")
    }
    let id = "A".repeat(22);
    let sel = json!({"t":"Signal","id":"B".repeat(22),"v":"demo-review"});
    let tab_sig = json!({"t":"Signal","id":id,"v":"Focus"});
    for (path, args) in [
        (
            "tasks",
            json!(["","","Triage",{"t":"Signal","id":id,"v":"Triage"},sel]),
        ),
        ("detail", json!(["demo-review", sel])),
        ("telemetry", json!(["Focus", tab_sig])),
    ] {
        let body = client
            .post(format!("{base}/shards/{path}"))
            .header("x-topcoat-identity", &id)
            .json(&json!({"args":args,"signals":{}}))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        if path == "telemetry" {
            for text in [
                "summary-strip",
                "Needs Human",
                "In Progress",
                "In Review",
                "Conflict",
            ] {
                assert!(body.contains(text), "{text}")
            }
            assert!(!body.contains("<polyline"), "bulky svg banner removed");
        } else if path == "tasks" {
            assert!(
                body.contains("PR review")
                    && body.contains("#7")
                    && body.contains("dot-danger")
                    && !body.contains("SHA drift")
                    && !body.contains("Changes Req")
                    && !body.contains("row-decision"),
                "tasks row must stay single-line and uncluttered: {body}"
            );
        } else {
            for text in [
                "CONFLICT",
                "CI ✗",
                "SHA drift",
                "Changes Req",
                "Merge Gate:",
                "PR Sync: Conflict",
                "Threads &amp; Diagnostics",
                "<details class=\"disclosure\"",
                "Controls disabled",
                "Request Check",
                "Request Re-Review",
                "disabled",
            ] {
                assert!(body.contains(text), "{path}: {text}")
            }
        }
    }
    for (path, payload) in [
        ("task_action", json!(["demo-review", "review_pr", "", ""])),
        (
            "edit_task",
            json!(["demo-review", "reviewing", "next", "P0"]),
        ),
    ] {
        assert_eq!(
            client
                .post(format!("{base}/rpc/{path}"))
                .json(&payload)
                .send()
                .await?
                .status(),
            403
        );
    }
    fs::write(
        app.root.join("tasks/active/demo-review/state.json"),
        json!({"task_id":"demo-review","phase":"completed","updated_at":now()}).to_string(),
    )?;
    let res: V = client
        .post(format!("{base}/rpc/sync_now"))
        .json(&json!([]))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(res["ok"], "Synced");
    assert_eq!(ui::metrics(&app.conn())?.days[6], 1);
    assert!(!app.root.join(".zstack-cache/inbox.jsonl").exists());
    server.abort();
    Ok(())
}

#[test]
fn sparkline_buckets_and_lease_threshold() -> Result<()> {
    let (_tmp, app) = fixture()?;
    for (id, days) in [("old", 7), ("first", 6), ("today", 0)] {
        let dir = app.root.join("tasks/archive/test").join(id);
        fs::create_dir_all(&dir)?;
        let stamp = (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339();
        fs::write(
            dir.join("state.json"),
            json!({"task_id":id,"archived_at":stamp,"updated_at":now()}).to_string(),
        )?;
    }
    db::sync(&mut app.conn(), &app.root)?;
    let m = ui::metrics(&app.conn())?;
    assert_eq!(m.days, [1, 0, 0, 0, 0, 0, 1]);
    assert_eq!(m.points(), "2,3 20,27 38,27 56,27 74,27 92,27 110,3");
    for (minutes, stale) in [(44, false), (46, true)] {
        assert_eq!(
            ui::is_stale_lease(
                &json!({"phase":"fixing","updated_at":(chrono::Utc::now()-chrono::Duration::minutes(minutes)).to_rfc3339()})
            ),
            stale
        );
    }
    Ok(())
}

#[tokio::test]
async fn contextual_actions_signed_and_pinned() -> Result<()> {
    let (_tmp, app) = fixture()?;
    let t = review_fixture(&app)?;
    fs::write(
        app.root.join(".zstack-cache/webhook.json"),
        r#"{"secret":"fixture","webhook_url":""}"#,
    )?;
    let (base, server) = serve(app.clone()).await?;
    let client = Client::new();
    let url = &t["pull_request"]["url"];
    for (kind, sha, ok) in [
        ("review_pr", "a", true),
        ("approve_merge", "b", false),
        ("approve_merge", "a", true),
        ("ready_to_archive", "a", false),
        ("arbitrary", "a", false),
    ] {
        let result: V = client
            .post(format!("{base}/rpc/task_action"))
            .json(&json!(["demo-review", kind, url, sha.repeat(40)]))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(result["ok"].is_string(), ok, "{result}");
    }
    let saved: V = client
        .post(format!("{base}/rpc/edit_task"))
        .json(&json!(["demo-review", "completed", "done", "P0"]))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(saved["ok"], "Saved");
    let state = db::state(&app.conn(), "demo-review")?;
    assert_eq!(state["priority"], "P0");
    assert_eq!(state["next_step"], "done");
    let action = write::enqueue(
        &app,
        json!({"task_id":"demo-review","kind":"ready_to_archive"}),
        false,
    )?
    .unwrap();
    assert_eq!(action["decision"], "custom");
    let raw = db::read(&app.root.join(".zstack-cache/inbox.jsonl"))?;
    assert_eq!(raw.lines().count(), 5);
    for line in raw.lines() {
        let mut row: V = serde_json::from_str(line)?;
        let sig = row.as_object_mut().unwrap().remove("signature").unwrap();
        assert_eq!(sig, write::sign("fixture", &row.to_string()));
    }
    server.abort();
    Ok(())
}

#[test]
fn recover_interrupted_archive_and_receipt_creation() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(&app, &sample(), true)?;
    let src = app.root.join("tasks/active/demo-test");
    let dest = "tasks/archive/2026-12/demo-test-2";
    fs::create_dir_all(app.root.join("tasks/archive/2026-12"))?;
    let original = db::read(&src.join("state.json"))?;
    fs::write(src.join("receipts/partial.json"), "{}")?;
    fs::write(src.join("state.json"), "{}")?;
    fs::rename(&src, app.root.join(dest))?;
    let journal = json!({"id":"uncommitted","archive":dest,"task_id":"demo-test","files":{"tasks/active/demo-test/state.json":original,"tasks/active/demo-test/receipts/partial.json":null}});
    fs::write(
        app.root.join(".zstack-cache/zstackd-undo.json"),
        journal.to_string(),
    )?;
    write::recover(&app.conn(), &app.root)?;
    assert_eq!(db::read(&src.join("state.json"))?, original);
    assert!(!src.join("receipts/partial.json").exists());
    assert!(!app.root.join(dest).exists());
    Ok(())
}

#[tokio::test]
async fn calm_rows_only_show_decision_for_needs_human() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(
        &app,
        &json!({
            "task_id": "human-item",
            "title": "Approve release window",
            "project_slug": "demo",
            "phase": "needs_human",
            "priority": "P0",
            "next_step": "Decide whether to ship tonight"
        }),
        true,
    )?;
    write::change(
        &app,
        &json!({
            "task_id": "active-item",
            "title": "Refactor SQLite queries",
            "project_slug": "demo",
            "phase": "in_progress",
            "priority": "P2",
            "next_step": "Verbose internal progress note that must stay hidden on list"
        }),
        true,
    )?;
    let (base, server) = serve(app.clone()).await?;
    let id = "A".repeat(22);
    let html = Client::new()
        .post(format!("{base}/shards/tasks"))
        .header("x-topcoat-identity", &id)
        .json(&json!({
            "args": [
                "",
                "",
                "Focus",
                {"t": "Signal", "id": id, "v": "Focus"},
                {"t": "Signal", "id": "B".repeat(22), "v": ""}
            ],
            "signals": {}
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(html.contains("Needs Human") && html.contains("待拍板"));
    assert!(html.contains("In Progress") && html.contains("进行中"));
    assert!(html.contains("Decide whether to ship tonight"));
    assert!(html.contains("row-decision"));
    assert!(
        !html.contains("Verbose internal progress note"),
        "non-Needs Human next_step must not appear on main list row"
    );
    assert!(
        !html.contains(">active-item<") && !html.contains(">human-item<"),
        "raw task_id slugs must not render visibly on list rows"
    );
    assert_eq!(
        ui::compact_age(&(chrono::Utc::now() - chrono::Duration::minutes(5)).to_rfc3339()),
        "5m"
    );
    assert_eq!(
        ui::compact_age(&(chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339()),
        "2h"
    );
    assert_eq!(
        ui::compact_age(&(chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339()),
        "1d"
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn quick_phase_rpc_preserves_priority_and_next_step() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(
        &app,
        &json!({
            "task_id": "phase-only",
            "title": "Keep drafts isolated",
            "project_slug": "demo",
            "phase": "in_review",
            "priority": "P0",
            "next_step": "Persisted next step"
        }),
        true,
    )?;
    let (base, server) = serve(app.clone()).await?;
    let client = Client::new();
    let drawer = client
        .post(format!("{base}/shards/detail"))
        .header("x-topcoat-identity", "A".repeat(22))
        .json(&json!({
            "args": [
                "phase-only",
                {"t": "Signal", "id": "B".repeat(22), "v": "phase-only"}
            ],
            "signals": {}
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        drawer.contains("/rpc/set_phase") && drawer.contains("/rpc/edit_task"),
        "quick phase must call /rpc/set_phase separately from /rpc/edit_task"
    );
    let res: V = client
        .post(format!("{base}/rpc/set_phase"))
        .json(&json!(["phase-only", "needs_human"]))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(res["ok"], "Phase updated");
    let state = db::state(&app.conn(), "phase-only")?;
    assert_eq!(state["phase"], "needs_human");
    assert_eq!(state["priority"], "P0");
    assert_eq!(state["next_step"], "Persisted next step");
    server.abort();
    Ok(())
}

#[tokio::test]
async fn pr_sync_and_row_dot_reject_false_green_states() -> Result<()> {
    let (_tmp, app) = fixture()?;
    let sha = "a".repeat(40);
    let pr1 = "https://github.com/example/repo/pull/101";
    let pr2 = "https://github.com/example/repo/pull/102";
    let dir = app.root.join("tasks/active/pr-sync-check");
    fs::create_dir_all(&dir)?;
    let write_task = |prs: Vec<&str>| -> Result<()> {
        let t = json!({
            "task_id": "pr-sync-check",
            "project_slug": "demo",
            "title": "PR sync accuracy",
            "phase": "reviewing",
            "priority": "P1",
            "updated_at": now(),
            "pull_request": { "url": prs[0], "head_sha": sha },
            "pull_requests": prs,
        });
        fs::write(dir.join("state.json"), t.to_string())?;
        db::sync(&mut app.conn(), &app.root)?;
        Ok(())
    };
    let set_snap = |url: &str, snap: V| -> Result<()> {
        app.conn().execute(
            "INSERT OR REPLACE INTO pr_snapshots VALUES(?,?,?)",
            [url, &snap.to_string(), &now()],
        )?;
        Ok(())
    };
    let (base, server) = serve(app.clone()).await?;
    let client = Client::new();
    let id = "A".repeat(22);
    let sel = json!({"t":"Signal","id":"B".repeat(22),"v":"pr-sync-check"});

    // 1. Open PR with APPROVED review but empty CI must NOT show green Checks passing / PR Sync: Clean
    write_task(vec![pr1])?;
    set_snap(
        pr1,
        json!({"state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","reviewDecision":"APPROVED","headRefOid":sha,"ci":""}),
    )?;
    let rows_html = client
        .post(format!("{base}/shards/tasks"))
        .header("x-topcoat-identity", &id)
        .json(&json!({"args":["","","Focus",{"t":"Signal","id":id,"v":"Focus"},sel],"signals":{}}))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        rows_html.contains("#101 · Approved")
            && !rows_html.contains("Checks passing")
            && !rows_html.contains("dot-live"),
        "empty CI must not render green Checks passing: {rows_html}"
    );
    let detail_html = client
        .post(format!("{base}/shards/detail"))
        .header("x-topcoat-identity", &id)
        .json(&json!({"args":["pr-sync-check",sel],"signals":{}}))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        detail_html.contains("PR Sync: Pending") && !detail_html.contains("PR Sync: Clean"),
        "empty CI must not render PR Sync: Clean: {detail_html}"
    );

    // 2. Two linked PRs where PR #1 has passing CI but PR #2 is unpolled must NOT show PR Sync: Clean
    write_task(vec![pr1, pr2])?;
    set_snap(
        pr1,
        json!({"state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","reviewDecision":"APPROVED","headRefOid":sha,"ci":"CI ✓"}),
    )?;
    let detail_partial = client
        .post(format!("{base}/shards/detail"))
        .header("x-topcoat-identity", &id)
        .json(&json!({"args":["pr-sync-check",sel],"signals":{}}))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        detail_partial.contains("PR Sync: Unpolled") && !detail_partial.contains("PR Sync: Clean"),
        "unpolled linked PR must not render PR Sync: Clean: {detail_partial}"
    );

    // 3. When ALL linked PRs have passing CI snapshots with no conflicts/drift, green states appear
    set_snap(
        pr2,
        json!({"state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","reviewDecision":"APPROVED","headRefOid":sha,"ci":"CI ✓"}),
    )?;
    let rows_clean = client
        .post(format!("{base}/shards/tasks"))
        .header("x-topcoat-identity", &id)
        .json(&json!({"args":["","","Focus",{"t":"Signal","id":id,"v":"Focus"},sel],"signals":{}}))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        rows_clean.contains("#101 · Checks passing") && rows_clean.contains("dot-live"),
        "explicit CI ✓ should show green Checks passing: {rows_clean}"
    );
    let detail_clean = client
        .post(format!("{base}/shards/detail"))
        .header("x-topcoat-identity", &id)
        .json(&json!({"args":["pr-sync-check",sel],"signals":{}}))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        detail_clean.contains("PR Sync: Clean") && detail_clean.contains("gate-pill ok"),
        "all polled passing PRs should show PR Sync: Clean: {detail_clean}"
    );

    server.abort();
    Ok(())
}

#[tokio::test]
async fn theme_first_paint() -> Result<()> {
    let (_tmp, mut app) = fixture()?;
    write::change(&app, &sample(), true)?;
    app.write = false;
    let (base, server) = serve(app).await?;
    let client = Client::new();
    let css = client
        .get(format!("{base}/theme.css"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    for selector in [
        "@media (prefers-color-scheme: dark)",
        "html.dark",
        "html.light",
        "html:not(.light):not(.dark)",
    ] {
        assert!(css.contains(selector));
    }
    for path in ["/", "/task?id=demo-test", "/tasks/demo-test"] {
        for (cookie, expected) in [
            (None, None),
            (Some("other=x; zstack_theme=light; foo=y"), Some("light")),
            (Some("zstack_theme=dark"), Some("dark")),
            (Some("zstack_theme=\"><script>"), None),
            (Some("zstack_theme=darkness"), None),
        ] {
            let mut req = client.get(format!("{base}{path}"));
            if let Some(value) = cookie {
                req = req.header("cookie", value);
            }
            let page = req.send().await?.error_for_status()?.text().await?;
            let root = page
                .split_once("<html ")
                .unwrap()
                .1
                .split_once('>')
                .unwrap()
                .0;
            assert_eq!(
                root.split_once("class=\"")
                    .map(|(_, v)| v.split('"').next().unwrap()),
                expected,
                "{path} {cookie:?} {root}"
            );
            assert!(!page.contains("<script>"));
            assert!(page.contains("id=\"theme-toggle\"") && page.contains("/theme.js"));
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn dashboard_url_first_paint() -> Result<()> {
    let (_tmp, app) = fixture()?;
    write::change(&app, &sample(), true)?;
    let (base, server) = serve(app).await?;
    let client = Client::new();
    for (slug, label) in [
        ("focus", "Focus"),
        ("needs-human", "Needs Human"),
        ("in-progress", "In Progress"),
        ("in-review", "In Review"),
        ("pending-release", "Pending Release"),
        ("backlog", "Backlog"),
        ("archived", "Archived"),
        ("all", "All"),
        ("triage", "Triage"),
    ] {
        let page = client
            .get(format!("{base}/?tab={slug}&project=demo&q=alpha"))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        assert!(page.contains(&format!("data-tab=\"{label}\"")));
        assert!(page.contains("data-project=\"demo\""));
        assert!(page.contains("aria-label=\"Search tasks\" value=\"alpha\""));
        let active = page
            .split_once("class=\"tab active\"")
            .or_else(|| page.split_once("class=\"slice-chip\""))
            .unwrap()
            .1;
        assert!(
            active
                .split_once("</button>")
                .unwrap()
                .0
                .contains(&format!(">{label}<"))
        );
        assert_eq!(
            page.contains("class=\"task-row"),
            matches!(slug, "focus" | "backlog" | "all"),
            "{slug}"
        );
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn dashboard_url_invalid_and_escaped_filters() -> Result<()> {
    let (_tmp, app) = fixture()?;
    let (base, server) = serve(app).await?;
    let client = Client::new();
    for invalid in ["%00", "%FF", "%ZZ", "a%0Ab", &"a".repeat(1025)] {
        let page = client
            .get(format!(
                "{base}/?tab=unknown&project=unknown&q={invalid}&extra=ignored"
            ))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        assert!(page.contains("data-tab=\"Focus\""));
        assert!(page.contains("data-project=\"\""));
        assert!(page.contains("data-q=\"\""));
    }
    let page = client
        .get(&base)
        .query(&[
            ("q", "\" onfocus=\"alert(1)&中文"),
            ("tab", "<script>"),
            ("project", "<script>"),
        ])
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(page.contains("value=\"&quot; onfocus=&quot;alert(1)&amp;中文\""));
    assert!(!page.contains(" onfocus=\"alert") && !page.contains("<script>"));
    server.abort();
    Ok(())
}
