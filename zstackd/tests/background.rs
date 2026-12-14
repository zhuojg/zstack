#![cfg(unix)]
use anyhow::{Context, Result, ensure};
use hmac::{Hmac, Mac};
use serde_json::{Value as V, json};
use sha2::Sha256;
use std::{fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{sleep, timeout},
};

struct Root(TempDir);
impl Root {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        for path in ["tasks/active/demo-task", "projects/demo", ".zstack-cache"] {
            fs::create_dir_all(dir.path().join(path))?;
        }
        let r = Self(dir);
        r.write(
            "projects/demo/project.yaml",
            "repository:\n  canonical: 'github.com/Owner/Repo.git'\n",
        )?;
        r.write("tasks/active/demo-task/state.json",&json!({"task_id":"demo-task","project_slug":"demo","phase":"in_review","pull_request":{"url":"https://github.com/owner/repo/pull/2","head_sha":"a".repeat(40)}}).to_string())?;
        r.write(
            ".zstack-cache/github-watch.json",
            r#"{"intervalSeconds":3600}"#,
        )?;
        r.write(
            "gh",
            r#"#!/bin/sh
set -eu
echo "$@" >> calls
if [ "$1" = pr ]; then
    test "$2" = view
    /bin/cat snapshot
    exit
fi
test "$1 $2 $3" = "api --hostname github.com"
if [ "$4" = user ]; then
    test "$5 $6" = "--jq .login"
    echo ME
    exit
fi
test "$4" = "--include"
case "$5" in
    'repos/owner/repo/pulls?state=open&per_page=100') file=list;;
    'repos/owner/repo/pulls?page=2') file=next;;
    'repos/owner/repo/pulls/2') file=head;;
    'repos/owner/repo/issues/2/comments?per_page=100') file=issue;;
    'repos/owner/repo/pulls/2/comments?per_page=100') file=inline;;
    'repos/owner/repo/pulls/2/reviews?per_page=100') file=review;;
    *) exit 1;;
esac
if [ "$file" = issue ] && [ -f fail-once ]; then
    /bin/rm fail-once
    printf 'HTTP/2 503\r\n\r\n'
    exit 1
fi
tag=$(/bin/cat "$file.etag")
if [ "${7:-}" = "If-None-Match: $tag" ]; then
    printf 'HTTP/2 304 Not Modified\r\n\r\n'
    exit 1
fi
printf 'HTTP/2 200 OK\r\nETag: %s\r\n' "$tag"
if [ "$file" = list ]; then
    printf 'Link: <https://api.github.com/repos/owner/repo/pulls?page=2>; rel="next"\r\n'
fi
printf '\r\n'
/bin/cat "$file"
"#,
        )?;
        fs::set_permissions(r.0.path().join("gh"), fs::Permissions::from_mode(0o700))?;
        r.write(
            "snapshot",
            &json!({"state":"OPEN","headRefOid":"a".repeat(40)}).to_string(),
        )?;
        r.page("list",json!([{"number":1,"head":{"sha":"a".repeat(40)},"requested_reviewers":[{"login":"me"}]}]))?;
        r.page("next", json!([]))?;
        r.page(
            "head",
            json!({"state":"open","head":{"sha":"a".repeat(40)}}),
        )?;
        r.page("issue", json!([comment(10, "other"), comment(11, "other")]))?;
        r.page("inline", json!([]))?;
        r.page("review", json!([]))?;
        Ok(r)
    }
    fn page(&self, file: &str, data: V) -> Result<()> {
        let body = data.to_string();
        self.write(file, &body)?;
        self.write(
            &format!("{file}.etag"),
            &format!("{:x}", <Sha256 as sha2::Digest>::digest(body)),
        )?;
        Ok(())
    }
    fn write(&self, file: &str, data: &str) -> Result<()> {
        Ok(fs::write(self.0.path().join(file), data)?)
    }
    fn inbox(&self) -> Result<Vec<V>> {
        fs::read_to_string(self.0.path().join(".zstack-cache/inbox.jsonl"))?
            .lines()
            .map(|l| Ok(serde_json::from_str(l)?))
            .collect()
    }
    fn binary(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_zstackd"));
        c.current_dir(self.0.path())
            .env_clear()
            .env("PATH", self.0.path())
            .env("HOME", self.0.path())
            .env("ZSTACK_BOARD_PORT", "0")
            .env("ZSTACK_WEBHOOK_RETRY_DELAYS_MS", "1500,1500")
            .env("ZSTACK_GITHUB_RETRY_DELAY_MS", "0");
        c
    }
    fn cmd(&self) -> Command {
        let mut c = self.binary();
        c.arg("daemon");
        c
    }
    fn run(&self, args: &[&str]) -> Result<V> {
        let result = self.cmd().args(args).output()?;
        ensure!(
            result.status.success(),
            "daemon {args:?}: {} {:?}",
            String::from_utf8_lossy(&result.stderr),
            fs::read_to_string(self.0.path().join(".zstack-cache/zstackd-daemon.log"))
        );
        Ok(serde_json::from_slice(&result.stdout)?)
    }
    fn start(&self) -> Result<String> {
        let state = self.run(&["start", "--port", "0", "--write"])?;
        ensure!(state["running"] == true && state["health"]["ok"] == true);
        Ok(format!("http://127.0.0.1:{}", state["port"]))
    }
    async fn receiver(&self) -> Result<TcpListener> {
        let l = TcpListener::bind("127.0.0.1:0").await?;
        self.write(".zstack-cache/webhook.json",&json!({"webhook_url":format!("http://{}/hook",l.local_addr()?),"secret":"fixture-key"}).to_string())?;
        Ok(l)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = self.cmd().arg("stop").output();
    }
}
fn comment(id: u64, login: &str) -> V {
    json!({"id":id,"user":{"login":login},"body":"untrusted comment text"})
}
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap()
}
async fn sync(base: &str) -> Result<V> {
    let data: V = client()
        .post(format!("{base}/api/github/sync"))
        .json(&json!({}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    ensure!(data["error"].is_null(), "{data}");
    Ok(data)
}

async fn receive(l: &TcpListener, code: u16) -> Result<V> {
    receive_before_reply(l, code, async { Ok(()) }).await
}

async fn receive_before_reply(
    l: &TcpListener,
    code: u16,
    before: impl Future<Output = Result<()>>,
) -> Result<V> {
    timeout(Duration::from_secs(8), async {
        let (socket, _) = l.accept().await?;
        let mut io = BufReader::new(socket);
        let mut line = String::new();
        io.read_line(&mut line).await?;
        ensure!(line.starts_with("POST /hook "));
        let mut headers = std::collections::HashMap::new();
        loop {
            line.clear();
            ensure!(io.read_line(&mut line).await? > 0);
            if line == "\r\n" {
                break;
            }
            let (k, v) = line.split_once(':').context("header")?;
            headers.insert(k.to_lowercase(), v.trim().to_owned());
        }
        ensure!(headers["content-type"] == "application/json");
        assert!(!headers.contains_key("x-zstack-signature-256"));
        let mut bytes = vec![0; headers["content-length"].parse()?];
        io.read_exact(&mut bytes).await?;
        let mut mac = Hmac::<Sha256>::new_from_slice(b"fixture-key")?;
        mac.update(&bytes);
        assert_eq!(
            headers["x-zstack-signature"],
            format!("sha256={:x}", mac.finalize().into_bytes())
        );
        let raw = String::from_utf8(bytes)?;
        assert!(raw.starts_with(r#"{"source":"zstack-dashboard","action_id":"act-"#));
        assert!(!raw.contains("untrusted comment text"));
        let v: V = serde_json::from_str(&raw)?;
        assert_eq!(v["action"]["id"], v["action_id"]);
        assert_eq!(v["action"]["ts"], v["ts"]);
        assert_eq!(v["action"]["copy_command"], v["instruction"]);
        assert!(v["action"].get("signature").is_none());
        before.await?;
        io.write_all(
            format!("HTTP/1.1 {code} mock\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
        Ok(v)
    })
    .await?
}

#[test]
fn write_daemon_hands_off_to_restart_and_immediate_cli_write() -> Result<()> {
    let r = Root::new()?;
    let started = r.run(&["start", "--port", "0", "--write", "--no-github-poll"])?;
    let restarted = r.run(&["restart", "--write"])?;
    assert_ne!(started["pid"], restarted["pid"]);
    assert_eq!(restarted["health"]["write"], true);
    let root = fs::File::open(r.0.path().join(".zstack-cache/zstackd-serve.lock"))?;
    assert!(matches!(
        root.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));

    assert_eq!(r.run(&["stop"])?["running"], false);
    // No sleep or retry: stop is the synchronization point for the next writer.
    root.try_lock()?;
    drop(root);
    let result = Command::new(env!("CARGO_BIN_EXE_zstackd"))
        .current_dir(r.0.path())
        .env_clear()
        .args(["append-event", "demo-task", "heartbeat"])
        .output()?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let event: V = serde_json::from_slice(&fs::read(
        r.0.path().join("tasks/active/demo-task/events.jsonl"),
    )?)?;
    assert_eq!(event["type"], "heartbeat");
    Ok(())
}

#[test]
fn inbox_import_warns_and_preserves_valid_rows_around_bad_lines() -> Result<()> {
    let r = Root::new()?;
    let raw = concat!(
        "{\"id\":\"act-a\",\"kind\":\"check_status\",\"delivery\":\"queued\"}\n",
        "\n",
        "{broken-private-content\n",
        "{\"kind\":\"missing-id\"}\n",
        "{\"id\":\"\"}\n",
        "{\"id\":\"act-a\",\"delivery\":\"t3-webhook\"}\n",
        "{\"id\":\"act-b\",\"delivery\":\"quiet-sync\"}\n",
    );
    r.write(".zstack-cache/inbox.jsonl", raw)?;
    let state = r.run(&["start", "--port", "0", "--write", "--no-poll"])?;
    assert_eq!(state["health"]["ok"], true);
    let log = String::from_utf8(r.cmd().arg("logs").output()?.stdout)?;
    assert!(log.contains("inbox.jsonl:3: skipping malformed JSON"));
    for n in [4, 5] {
        assert!(log.contains(&format!("inbox.jsonl:{n}: skipping missing or invalid id")));
    }
    assert!(!log.contains("private-content"));
    let db = rusqlite::Connection::open(r.0.path().join(".zstack-cache/zstack.db"))?;
    let rows = db
        .prepare("SELECT data FROM inbox_actions ORDER BY id")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        serde_json::from_str::<V>(&rows[0])?,
        json!({"id":"act-a","kind":"check_status","delivery":"t3-webhook"})
    );
    assert_eq!(
        serde_json::from_str::<V>(&rows[1])?,
        json!({"id":"act-b","delivery":"quiet-sync"})
    );
    assert_eq!(
        fs::read_to_string(r.0.path().join(".zstack-cache/inbox.jsonl"))?,
        raw
    );
    Ok(())
}

#[test]
fn daemon_lifecycle_and_disabled_poller() -> Result<()> {
    let r = Root::new()?;
    let st = r.run(&["start", "--no-poll"])?;
    assert_eq!(st["health"]["pid"], st["pid"]);
    assert!(st["port"].as_u64().unwrap() > 0);
    assert!(
        !r.cmd()
            .args(["start", "--no-poll"])
            .output()?
            .status
            .success()
    );
    assert_eq!(r.run(&["status"])?["pid"], st["pid"]);
    let next = r.run(&["restart"])?;
    assert_ne!(next["pid"], st["pid"]);
    assert_eq!(next["port"], st["port"]);
    assert!(String::from_utf8(r.cmd().arg("logs").output()?.stdout)?.contains("http://127.0.0.1:"));
    assert_eq!(r.run(&["stop"])?["running"], false);
    assert_eq!(r.run(&["status"])?["running"], false);
    assert!(!r.0.path().join("calls").exists());
    Ok(())
}

#[tokio::test]
async fn node_cutover_imports_cursor_and_inbox_without_replaying() -> Result<()> {
    let r = Root::new()?;
    let key = "owner/repo#2";
    let sha = "a".repeat(40);
    r.page("inline", json!([comment(12, "other")]))?;
    let mut review = comment(13, "other");
    review["submitted_at"] = json!("2026-01-01T00:00:00Z");
    r.page("review", json!([review]))?;
    let mut cursor = json!({"login":"me","authenticatedLogin":"me","etags":{"repos/owner/repo/pulls/2":{"etag":"old-node-tag","next":null}},
      "seenEvents":{format!("github_pr_review_requested:owner/repo#1@{sha}"):"2026-01-01T00:00:00Z","github_pr_commented:owner/repo#2:issue:10":"2026-01-01T00:00:00Z"},
      "reviewRequests":{"owner/repo#1":{"requested":true,"round":1}},
      "prHeads":{format!("demo-task:{key}"):sha},"prClosed":{},"prLatestCommentId":{format!("comment:{key}:issue"):11},
      "baselines":{"review:owner/repo":true,format!("head:{key}"):true,format!("comment:{key}:issue"):true,format!("comment:{key}:review_comment"):true,format!("comment:{key}:review"):true},
      "stats":{"notModified":0,"responses":0,"events":7},"recentEvents":[]});
    for suffix in ["review_comment:12", "review:13"] {
        cursor["seenEvents"][format!("github_pr_commented:{key}:{suffix}")] =
            json!("2026-01-01T00:00:00Z");
    }
    r.write(".zstack-cache/github-cursor.json", &cursor.to_string())?;
    let historic = json!({"id":"act-old","ts":"2026-01-01T00:00:00Z","delivery":"queued","event_key":"github_pr_commented:owner/repo#2:issue:11"});
    r.write(".zstack-cache/inbox.jsonl", &format!("{historic}\n"))?;
    let l = r.receiver().await?;
    let base = r.start()?;
    assert_eq!(sync(&base).await?["events"], 0);
    assert_eq!(r.inbox()?, vec![historic]);
    assert!(fs::read_to_string(r.0.path().join("calls"))?.contains("If-None-Match: old-node-tag"));
    assert!(
        timeout(Duration::from_millis(80), l.accept())
            .await
            .is_err()
    );
    let c = rusqlite::Connection::open(r.0.path().join(".zstack-cache/zstack.db"))?;
    let raw: String = c.query_row(
        "SELECT value FROM meta WHERE key='github-cursor'",
        [],
        |r| r.get(0),
    )?;
    let saved: V = serde_json::from_str(&raw)?;
    assert!(saved["seenEvents"]["github_pr_commented:owner/repo#2:issue:11"].is_string());
    assert_eq!(saved["stats"]["events"], 7);
    assert_eq!(
        c.query_row("SELECT count(*) FROM pr_snapshots", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    // A new event during the handoff must not be swallowed as a new baseline.
    r.run(&["stop"])?;
    r.write(".zstack-cache/github-cursor.json", "{}")?;
    r.page("issue", json!([comment(9, "teammate")]))?;
    r.start()?;
    let a = receive(&l, 202).await?;
    assert_eq!(
        a["action"]["event_key"],
        "github_pr_commented:owner/repo#2:issue:9"
    );
    Ok(())
}

#[tokio::test]
async fn poller_all_streams_pagination_and_signed_delivery() -> Result<()> {
    let r = Root::new()?;
    let l = r.receiver().await?;
    let base = r.start()?;
    assert_eq!(sync(&base).await?["events"], 0);
    assert!(!r.0.path().join(".zstack-cache/inbox.jsonl").exists());
    r.page(
        "next",
        json!([
            {"number":3,"head":{"sha":"c".repeat(40)},"requested_reviewers":[{"login":"me"}]},
            {"number":4,"head":{"sha":"c".repeat(40)},"draft":true,"user":{"login":"author"}},
            {"number":5,"head":{"sha":"c".repeat(40)},"user":{"login":"Me"}}
        ]),
    )?;
    r.page(
        "head",
        json!({"state":"open","head":{"sha":"b".repeat(40)},"user":{"login":"other"}}),
    )?;
    r.page(
        "issue",
        json!([
            comment(10, "other"),
            comment(12, "Me"),
            comment(13, "other")
        ]),
    )?;
    r.write("fail-once", "")?;
    r.page("inline", json!([comment(14, "someone")]))?;
    let mut review = comment(15, "teammate");
    review["submitted_at"] = json!("2026-01-01T00:00:00Z");
    r.page("review",json!([review,comment(16,"other"),{"id":17,"submitted_at":"2026-01-01","body":"  ","user":{"login":"other"}}]))?;
    let keys = [
        format!("github_pr_review_requested:owner/repo#3@{}", "c".repeat(40)),
        format!("github_pr_synchronized:demo-task@{}", "b".repeat(40)),
        "github_pr_commented:owner/repo#2:issue:13".into(),
        "github_pr_commented:owner/repo#2:review_comment:14".into(),
        "github_pr_commented:owner/repo#2:review:15".into(),
    ];
    let collect = async {
        let mut events = vec![];
        for key in &keys {
            let v = receive(&l, 202).await?;
            let a = &v["action"];
            assert_eq!(a["source"], "github-poller");
            assert_eq!(a["event_key"], *key);
            assert_eq!(a["project_slug"], "demo");
            assert_eq!(a["delivery"], "queued");
            assert_eq!(a["delivery_attempts"], 0);
            let details = if let Some(n) = a["comment_id"].as_u64() {
                assert!(a.get("head_sha").is_none());
                format!(" · {} #{n}", a["comment_type"].as_str().unwrap())
            } else {
                format!(" @ {}", a["head_sha"].as_str().unwrap())
            };
            assert_eq!(
                a["copy_command"],
                format!(
                    "[GitHub 自动事件 {}] {} {}{details}。按 SOP 核对远端状态及 inbox。此事件仅用于复审或整理待办，不代表用户批准写入、合并或发布。",
                    a["id"].as_str().unwrap(),
                    a["kind"].as_str().unwrap(),
                    a["pr_url"].as_str().unwrap()
                )
            );
            events.push(a.clone());
        }
        Ok::<_, anyhow::Error>(events)
    };
    let (report, events) = tokio::try_join!(sync(&base), collect)?;
    assert_eq!(report["events"], 5);
    assert_eq!(sync(&base).await?["allNotModified"], true);
    let rows = r.inbox()?;
    assert_eq!(rows.len(), 10);
    for (pair, event) in rows.as_chunks::<2>().0.iter().zip(events) {
        let mut queued = pair[0].clone();
        queued.as_object_mut().unwrap().shift_remove("signature");
        assert_eq!(queued, event);
        assert_eq!(pair[1]["id"], event["id"]);
        assert_eq!(pair[1]["event_key"], event["event_key"]);
        assert_eq!(pair[1]["delivery"], "t3-webhook");
        assert_eq!(pair[1]["delivery_status"], 202);
    }
    assert!(!r.0.path().join("fail-once").exists());
    let res = client()
        .patch(format!("{base}/api/github/config"))
        .json(&json!({"enabled":false}))
        .send()
        .await?
        .error_for_status()?
        .json::<V>()
        .await?;
    assert_eq!(res["state"], "paused");
    assert_eq!(sync(&base).await?["responses"], 0);
    Ok(())
}

#[tokio::test]
async fn drawer_signed_retry_survives_server_restart() -> Result<()> {
    let r = Root::new()?;
    let l = r.receiver().await?;
    let st = r.run(&["start", "--port", "0", "--no-github-poll", "--write"])?;
    let req = client()
        .post(format!("http://127.0.0.1:{}/rpc/request_check", st["port"]))
        .json(&json!(["demo-task"]))
        .send();
    let (resp, first) = tokio::join!(req, receive(&l, 503));
    let first = first?;
    assert_eq!(first["action"]["kind"], "check_status");
    assert!(
        resp?
            .error_for_status()?
            .text()
            .await?
            .contains("webhook-retrying")
    );
    let rows = r.inbox()?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["delivery_status"], 503);
    assert_eq!(rows[1]["delivery_attempts"], 1);
    assert!(rows[1]["next_retry_at"].is_string());
    assert!(rows[1]["delivery_error"].is_string());
    let next = r.run(&["restart"])?;
    assert_ne!(next["pid"], st["pid"]);
    let second = receive(&l, 202).await?;
    assert_eq!(first.to_string(), second.to_string());
    timeout(Duration::from_secs(3), async {
        loop {
            let rows = r.inbox()?;
            if rows.len() >= 3 {
                assert_eq!(rows.len(), 3);
                assert_eq!(rows[2]["delivery"], "t3-webhook");
                assert_eq!(rows[2]["delivery_status"], 202);
                assert_eq!(rows[2]["delivery_attempts"], 2);
                assert!(rows[2]["delivered_at"].is_string());
                assert_eq!(rows[2]["next_retry_at"], V::Null);
                assert_eq!(rows[2]["delivery_error"], V::Null);
                break Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert!(!r.0.path().join("calls").exists());
    Ok(())
}

#[tokio::test]
async fn node_retry_respects_handled_marker_and_terminal_http_status() -> Result<()> {
    let r = Root::new()?;
    let l = r.receiver().await?;
    let a = json!({"id":"act-legacy","ts":chrono::Utc::now().to_rfc3339(),"kind":"check_status","task_id":"demo-task","delivery":"webhook-retrying","delivery_attempts":1,"copy_command":"check demo-task","next_retry_at":"2000-01-01T00:00:00Z"});
    let mut b = a.clone();
    b["id"] = json!("act-handled");
    let dispatched = json!({"id":"act-handled","status":"dispatched"});
    r.write(
        ".zstack-cache/inbox.jsonl",
        &format!("{a}\n{b}\n{dispatched}\n"),
    )?;
    r.run(&["start", "--write", "--port", "0", "--no-github-poll"])?;
    assert_eq!(receive(&l, 400).await?["action_id"], "act-legacy");
    r.run(&["stop"])?;
    let rows = r.inbox()?;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[3]["delivery"], "webhook-failed");
    assert_eq!(rows[3]["delivery_attempts"], 2);
    assert_eq!(rows[3]["delivery_status"], 400);
    assert_eq!(rows[3]["next_retry_at"], V::Null);
    assert!(
        timeout(Duration::from_millis(100), l.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn action_key_deduplicates_and_rejects_stale_approval() -> Result<()> {
    let r = Root::new()?;
    let l = r.receiver().await?;
    let st = r.run(&["start", "--port", "0", "--no-poll", "--write"])?;
    let url = format!("http://127.0.0.1:{}/api/actions", st["port"]);
    let post = |v: V| client().post(&url).header("x-zstackd", "1").json(&v).send();
    let mut v = json!({"kind":"approve_merge","task_id":"demo-task","pr_url":"https://github.com/owner/repo/pull/2","head_sha":"b".repeat(40),"event_key":"ui-123"});
    assert_eq!(post(v.clone()).await?.status(), 400);
    v["head_sha"] = json!("a".repeat(40));
    let (first, payload) = tokio::join!(post(v.clone()), receive(&l, 202));
    let payload = payload?;
    assert_eq!(payload["action"]["decision"], "approve_merge");
    assert_eq!(payload["action"]["head_sha"], "a".repeat(40));
    let first = first?.error_for_status()?.json::<V>().await?;
    let again = post(v).await?.error_for_status()?.json::<V>().await?;
    assert_eq!(first["id"], again["id"]);
    assert_eq!(r.inbox()?.len(), 2);
    assert!(
        timeout(Duration::from_millis(100), l.accept())
            .await
            .is_err()
    );
    let request = json!({"kind":"decision","decision":"approve_merge","task_id":"demo-task",
        "pr_url":"https://github.com/owner/repo/pull/2","head_sha":"a".repeat(40)});
    let (failed, hook) = tokio::join!(post(request), receive(&l, 400));
    failed?.error_for_status()?;
    let retry = format!("{url}/{}/retry", hook?["action_id"].as_str().unwrap());
    let changed = r
        .binary()
        .args(["set-phase", "demo-task", "closed"])
        .output()?;
    ensure!(changed.status.success());
    assert_eq!(
        client().post(retry).json(&json!({})).send().await?.status(),
        400
    );
    Ok(())
}

#[tokio::test]
async fn tracked_review_rounds_and_closed_pr_suppression() -> Result<()> {
    let r = Root::new()?;
    let base = r.start()?;
    sync(&base).await?;
    let change = |requested: bool| {
        r.page("list",json!([{"number":2,"head":{"sha":"a".repeat(40)},"user":{"login":"other"},"requested_reviewers":if requested{json!([{"login":"me"}])}else{json!([])}}]))
    };
    for round in 1..=2 {
        change(false)?;
        assert_eq!(sync(&base).await?["events"], 0);
        change(true)?;
        assert_eq!(sync(&base).await?["events"], 1);
        let rows = r.inbox()?;
        assert_eq!(
            rows.last().unwrap()["event_key"],
            format!("github_pr_review_requested:owner/repo#2:request:{round}")
        );
    }
    r.page(
        "head",
        json!({"state":"closed","head":{"sha":"b".repeat(40)}}),
    )?;
    r.page("issue", json!([comment(89, "other")]))?;
    assert_eq!(sync(&base).await?["events"], 0);
    assert_eq!(r.inbox()?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn concurrent_cli_and_rpc_writes_are_visible_before_and_after_restart() -> Result<()> {
    let r = Root::new()?;
    let base = r.start()?;
    sync(&base).await?;
    let cli = |args: &[&str]| {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_zstackd"));
        cmd.current_dir(r.0.path()).env_clear().args(args);
        async move {
            let output = cmd.output().await?;
            ensure!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok::<V, anyhow::Error>(serde_json::from_slice(&output.stdout)?)
        }
    };
    cli(&["init-task", "parallel-task", "demo", "Parallel"]).await?;
    let url = format!("{base}/rpc/update_task");
    let rpc = |n| {
        let req =
            client()
                .post(&url)
                .json(&json!(["parallel-task", "reviewing", format!("ui-{n}")]));
        async move {
            let v = req.send().await?.error_for_status()?.json::<V>().await?;
            ensure!(v["ok"] == "Saved", "{v}");
            Ok::<_, anyhow::Error>(())
        }
    };
    let mut writes = vec![];
    for n in 0..6 {
        let phase = cli(&[
            "set-phase",
            "parallel-task",
            "implementing",
            "--next",
            &format!("cli-{n}"),
        ]);
        let event = cli(&[
            "append-event",
            "parallel-task",
            "heartbeat",
            &json!({"n":n}).to_string(),
        ]);
        let update = rpc(n);
        writes.push(async move {
            let (phase, event, ()) = tokio::try_join!(phase, event, update)?;
            ensure!(phase["ok"] == true && event["n"] == n);
            Ok::<_, anyhow::Error>(())
        });
    }
    r.write("receipt.json",&json!({"contract_version":"1.0","task_id":"parallel-task","step_id":"build","role":"implementer","status":"pass",
        "git_evidence":{"repo":"demo","head_sha":"a".repeat(40),"base_sha":"b".repeat(40),"changed_files":[],"working_tree_clean":true},
        "checks":[],"findings":[],"open_risks":[],"next_recommendation":"review"}).to_string())?;
    let ingest = cli(&[
        "ingest-receipt",
        "parallel-task",
        "build",
        "--from-file",
        "receipt.json",
    ]);
    let (_, result) = tokio::try_join!(futures_util::future::try_join_all(writes), ingest)?;
    assert_eq!(result["ok"], true);
    let detail =
        |base: String| async move {
            let data = client()
                .get(format!("{base}/api/detail?id=parallel-task"))
                .send()
                .await?
                .error_for_status()?
                .json::<V>()
                .await?;
            let rows = data["timeline"].as_array().context("timeline")?;
            assert_eq!(rows.len(), 21);
            assert_eq!(data["receipts"][0]["step"], "build");
            assert!(rows.iter().any(|e| e["type"] == "receipt_ingested"));
            for n in 0..6 {
                assert!(rows.iter().any(|e| e["type"] == "heartbeat" && e["n"] == n));
                for source in ["cli", "ui"] {
                    assert!(rows.iter().any(|e| e["type"] == "phase_updated"
                        && e["next_step"] == format!("{source}-{n}")));
                }
            }
            Ok::<V, anyhow::Error>(data)
        };
    let before = detail(base).await?;
    let disk: V = serde_json::from_slice(&fs::read(
        r.0.path().join("tasks/active/parallel-task/state.json"),
    )?)?;
    assert_eq!(before["task"]["next_step"], disk["next_step"]);
    let restarted = r.run(&["restart", "--port", "0"])?;
    assert_eq!(
        detail(format!("http://127.0.0.1:{}", restarted["port"])).await?,
        before
    );
    Ok(())
}

#[tokio::test]
async fn direct_serve_excludes_second_server_and_drains_external_post_on_term() -> Result<()> {
    use std::{io::Write, process::Stdio};
    let r = Root::new()?;
    let receiver = r.receiver().await?;
    let mut entry = json!({"id":"act-old","kind":"check_status","task_id":"demo-task",
        "ts":chrono::Utc::now().to_rfc3339(),"delivery":"queued","copy_command":"check demo-task"});
    r.write(".zstack-cache/inbox.jsonl", &format!("{entry}\n"))?;
    let direct = || {
        let mut cmd = tokio::process::Command::from(r.binary());
        cmd.arg("--root")
            .arg(r.0.path())
            .args(["serve", "--host", "127.0.0.1", "--port", "0", "--write"])
            .kill_on_drop(true)
            .stderr(Stdio::piped());
        cmd
    };
    let mut child = direct().spawn()?;
    let mut log = BufReader::new(child.stderr.take().unwrap()).lines();
    let base = timeout(Duration::from_secs(5), log.next_line())
        .await??
        .context("missing URL")?;
    ensure!(base.starts_with("http://127.0.0.1:"), "{base}");
    sync(&base).await?;
    let duplicate = timeout(Duration::from_secs(4), direct().output()).await??;
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("write server already running"));
    assert!(
        !r.cmd()
            .args(["start", "--write", "--port", "0"])
            .output()?
            .status
            .success()
    );
    entry["id"] = json!("act-external");
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(r.0.path().join(".zstack-cache/inbox.jsonl"))?,
        "{entry}"
    )?;
    let hook = receive_before_reply(&receiver, 202, async {
        // No writer lock is held over the network, even during shutdown.
        let result = r
            .binary()
            .args(["append-event", "demo-task", "heartbeat"])
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let pid = child.id().unwrap();
        ensure!(
            Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .status()?
                .success()
        );
        sleep(Duration::from_millis(120)).await;
        assert!(child.try_wait()?.is_none());
        Ok(())
    })
    .await?;
    assert_eq!(hook["action"], entry);
    assert_eq!(
        timeout(Duration::from_secs(5), child.wait()).await??.code(),
        Some(0)
    );
    let rows = r.inbox()?;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2]["id"], "act-external");
    assert_eq!(rows[2]["delivery"], "t3-webhook");
    fs::File::open(r.0.path().join(".zstack-cache/zstackd-serve.lock"))?.try_lock()?;
    entry["id"] = json!("act-offline");
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(r.0.path().join(".zstack-cache/inbox.jsonl"))?,
        "{entry}"
    )?;
    r.run(&["start", "--write", "--port", "0", "--no-github-poll"])?;
    assert_eq!(receive(&receiver, 202).await?["action"], entry);
    Ok(())
}

#[tokio::test]
async fn dashboard_action_kinds_and_manual_retry() -> Result<()> {
    let r = Root::new()?;
    let l = r.receiver().await?;
    let state = r.run(&["start", "--port", "0", "--write", "--no-github-poll"])?;
    let url = format!("http://127.0.0.1:{}/api/actions", state["port"]);
    let post = |url: &str, v: V| client().post(url).json(&v).send();
    for (input, expected) in [
        (
            json!({"kind":"new_task","project_slug":"demo","title":"  Example  ","copy_command":"ignored"}),
            "新建任务（demo / P1 / implement）：Example",
        ),
        (
            json!({"kind":"start_backlog","task_id":"demo-task","title":"Example","project_slug":"demo","mode":"investigate"}),
            "从 Backlog 先做只读调研（task_id=demo-task）：Example（demo）",
        ),
        (
            json!({"kind":"triage_bug","project_slug":"demo","severity":"P0","title":"Example"}),
            "Bug 派修 Bug (Implementer → Reviewer)（task_id=- / demo / P0）：Example",
        ),
        (
            json!({"kind":"review_pr","pr_number":42,"note":"check"}),
            "复审 PR #42（备注：check）",
        ),
        (
            json!({"kind":"decision","task_id":"demo-task","decision":"custom","note":"check"}),
            "demo-task: check",
        ),
        (
            json!({"kind":"thread_steer","task_id":"demo-task","note":"check"}),
            "针对任务 demo-task 的指令：check",
        ),
    ] {
        let (resp, payload) = tokio::join!(post(&url, input), receive(&l, 202));
        let row = resp?.error_for_status()?.json::<V>().await?;
        let payload = payload?;
        assert_eq!(row["ok"], true);
        assert_eq!(payload["action_id"], row["action"]["id"]);
        assert_eq!(
            payload["instruction"],
            format!("[看板动作 {}] {expected}", row["id"].as_str().unwrap())
        );
        assert_eq!(row["action"]["delivery"], "t3-webhook");
        assert_eq!(row["copy_command"], payload["instruction"]);
    }
    let data = json!({"kind":"check_status","task_id":"demo-task"});
    assert_eq!(
        client()
            .post(&url)
            .header("sec-fetch-site", "cross-site")
            .json(&data)
            .send()
            .await?
            .status(),
        403
    );
    let (resp, first) = tokio::join!(post(&url, data), receive(&l, 400));
    let row = resp?.error_for_status()?.json::<V>().await?;
    assert_eq!(row["action"]["delivery"], "webhook-failed");
    let retry = format!("{url}/{}/retry", row["id"].as_str().unwrap());
    let (resp, second) = tokio::join!(post(&retry, json!({})), receive(&l, 202));
    assert_eq!(second?, first?);
    let row = resp?.error_for_status()?.json::<V>().await?;
    assert_eq!(row["action"]["delivery"], "t3-webhook");
    assert_eq!(row["action"]["delivery_attempts"], 1);
    assert_eq!(post(&retry, json!({})).await?.status(), 409);
    Ok(())
}

#[test]
fn daemon_install_dry_run_renders_loopback_plist_without_registering() -> Result<()> {
    let r = Root::new()?;
    let out = r
        .cmd()
        .args(["install", "--port", "4398", "--dry-run"])
        .output()?;
    assert!(out.status.success(), "{out:?}");
    let plist = String::from_utf8(out.stdout)?;
    for required in [
        "dev.zstack.daemon",
        "<key>KeepAlive</key><true/>",
        "<key>RunAtLoad</key><true/>",
        "127.0.0.1",
        "4398",
        "daemon.log",
        "<key>HOME</key>",
        "<key>PATH</key>",
        "--root",
        "--write",
        "<string>serve</string>",
    ] {
        assert!(plist.contains(required), "{required}");
    }
    assert!(!r.0.path().join("Library").exists());
    if cfg!(target_os = "macos") {
        let file = r.0.path().join("test.plist");
        fs::write(&file, plist)?;
        assert!(
            Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(file)
                .output()?
                .status
                .success()
        );
    }
    Ok(())
}

#[tokio::test]
async fn completed_tasks_stop_polling_and_manual_failure_keeps_next_sync() -> Result<()> {
    let r = Root::new()?;
    r.write("tasks/active/demo-task/state.json",&json!({"task_id":"demo-task","project_slug":"demo","phase":"completed","pull_request":{"url":"https://github.com/owner/repo/pull/2","head_sha":"a".repeat(40)}}).to_string())?;
    let base = r.start()?;
    sync(&base).await?;
    let calls = fs::read_to_string(r.0.path().join("calls"))?;
    assert!(
        !calls.contains("issues/2/") && !calls.contains("pulls/2/"),
        "{calls}"
    );
    let status = || async {
        Ok::<V, anyhow::Error>(
            client()
                .get(format!("{base}/api/github/status"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?,
        )
    };
    let next = status().await?["nextSyncAt"].clone();
    assert!(next.is_string());
    fs::remove_file(r.0.path().join("list.etag"))?;
    let failed = client()
        .post(format!("{base}/api/github/sync"))
        .json(&json!({}))
        .send()
        .await?
        .error_for_status()?
        .json::<V>()
        .await?;
    assert_eq!(failed["state"], "degraded", "{failed}");
    assert!(failed["error"].is_string());
    let after = status().await?;
    assert_eq!(after["nextSyncAt"], next);
    r.page("list", json!([]))?;
    assert_eq!(sync(&base).await?["state"], "active");
    Ok(())
}
