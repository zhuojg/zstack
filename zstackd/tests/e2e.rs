mod common;
use anyhow::{Context, Result, ensure};
use common::*;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{Value as V, json};
use sha2::Sha256;
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Child, Stdio},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(root: &TempDir, hook: Option<String>) -> Result<(Server, String)> {
    let mut cmd = rust(root);
    cmd.args([
        "serve",
        "--port",
        "0",
        "--host",
        "127.0.0.1",
        "--no-github-poll",
    ])
    .env_remove("ZSTACK_WEBHOOK_URL")
    .env_remove("ZSTACK_WEBHOOK_SECRET");
    if let Some(url) = hook {
        cmd.arg("--write")
            .env("ZSTACK_WEBHOOK_URL", url)
            .env("ZSTACK_WEBHOOK_SECRET", "fixture-key")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1");
    } else {
        cmd.arg("--read-only");
    }
    let mut server = Server(cmd.stderr(Stdio::piped()).spawn()?);
    let mut lines = BufReader::new(server.0.stderr.take().unwrap()).lines();
    let url = lines.next().context("no server address")??;
    ensure!(url.starts_with("http://127.0.0.1:"), "{url}");
    Ok((server, url))
}

fn seed() -> Result<TempDir> {
    let root = fixture()?;
    let init = rust(&root)
        .args([
            "init-task",
            "demo-e2e",
            "example",
            "InitialQuasar",
            "--phase",
            "in_review",
            "--pr",
            PR,
        ])
        .output()?;
    ensure!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let file = root.path().join("tasks/active/demo-e2e/state.json");
    let mut t: V = serde_json::from_slice(&fs::read(&file)?)?;
    t["pull_request"]["head_sha"] = json!(SHA);
    fs::write(file, t.to_string())?;
    Ok(root)
}

#[tokio::test]
async fn readonly_ssr_and_live_websocket() -> Result<()> {
    let root = seed()?;
    let (_server, url) = serve(&root, None)?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let html = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        html.contains("InitialQuasar")
            && html.contains("/shards/tasks")
            && !html.contains("app.js")
    );
    for asset in ["/theme.css", "/topcoat.js"] {
        assert!(html.contains(asset));
        let r = client.get(format!("{url}{asset}")).send().await?;
        assert_eq!(r.status(), 200);
        assert!(!r.bytes().await?.is_empty());
    }
    for (path, args) in actions() {
        let res = client
            .post(format!("{url}/rpc/{path}"))
            .json(&args)
            .send()
            .await?;
        assert_eq!(res.status(), 403);
    }
    assert!(!root.path().join(".zstack-cache/inbox.jsonl").exists());
    let mut request = url.replacen("http", "ws", 1).into_client_request()?;
    request.headers_mut().insert("origin", url.parse()?);
    request
        .headers_mut()
        .insert("sec-websocket-protocol", "topcoat-runtime".parse()?);
    let (mut socket, response) = connect_async(request).await?;
    assert_eq!(response.status(), 101);
    assert_eq!(
        response.headers()["sec-websocket-protocol"],
        "topcoat-runtime"
    );
    let body = json!({"args":["","","Focus",{"t":"Signal","id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","v":"Focus"},{"t":"Signal","id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","v":""}],"signals":{}});
    let run = json!({"run":1,"method":"POST","path":"/shards/tasks","headers":{"Content-Type":"application/json","X-Topcoat-Identity":"AAAAAAAAAAAAAAAAAAAAAA"},"body":body.to_string()});
    socket.send(Message::text(run.to_string())).await?;
    for expected in ["InitialQuasar", "ChangedNebula"] {
        if expected == "ChangedNebula" {
            let file = root.path().join("tasks/active/demo-e2e/state.json");
            let mut t: V = serde_json::from_slice(&fs::read(&file)?)?;
            t["title"] = json!(expected);
            fs::write(file, t.to_string())?;
        }
        timeout(Duration::from_secs(6), async {
            loop {
                let msg = socket.next().await.context("socket closed")??;
                if let Message::Text(text) = msg {
                    ensure!(!text.contains("\"error\""), "shard failed: {text}");
                    if text.contains(expected) {
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            }
        })
        .await
        .with_context(|| format!("missing {expected}"))??;
    }
    socket.close(None).await?;
    let detail = client
        .post(format!("{url}/shards/detail"))
        .header("x-topcoat-identity", "AAAAAAAAAAAAAAAAAAAAAA")
        .json(&json!({
            "args": [
                "demo-e2e",
                {"t": "Signal", "id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "v": "demo-e2e"}
            ],
            "signals": {}
        }))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(
        detail.contains("ChangedNebula")
            && detail.contains("Merge Gate:")
            && detail.contains("<details class=\"disclosure\"")
            && detail.contains("Threads &amp; Diagnostics")
            && detail.contains("Receipts")
            && detail.contains("Timeline")
            && !detail.contains("<iframe")
    );
    Ok(())
}
fn actions() -> [(&'static str, V); 2] {
    [
        ("request_check", json!(["demo-e2e"])),
        ("task_action", json!(["demo-e2e", "approve_merge", PR, SHA])),
    ]
}
fn signature(bytes: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(b"fixture-key").unwrap();
    mac.update(bytes);
    format!("sha256={:x}", mac.finalize().into_bytes())
}
async fn receive(listener: &TcpListener) -> Result<V> {
    let (stream, _) = listener.accept().await?;
    let mut io = tokio::io::BufReader::new(stream);
    let mut line = String::new();
    io.read_line(&mut line).await?;
    ensure!(line.starts_with("POST /hook "));
    let mut length = None;
    let mut sig = None;
    loop {
        line.clear();
        ensure!(io.read_line(&mut line).await? > 0);
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').context("header")?;
        match key.to_ascii_lowercase().as_str() {
            "content-length" => length = Some(value.trim().parse::<usize>()?),
            "x-zstack-signature-256" => sig = Some(value.trim().to_string()),
            _ => {}
        }
    }
    let mut body = vec![0; length.context("missing content length")?];
    io.read_exact(&mut body).await?;
    assert_eq!(sig.context("missing signature")?, signature(&body));
    io.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
        .await?;
    Ok(serde_json::from_slice(&body)?)
}

#[tokio::test]
async fn signed_action_roundtrip() -> Result<()> {
    let root = seed()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (_server, url) = serve(
        &root,
        Some(format!("http://{}/hook", listener.local_addr()?)),
    )?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    for (i, (path, args)) in actions().into_iter().enumerate() {
        let post = client.post(format!("{url}/rpc/{path}")).json(&args).send();
        let (result, payload) = timeout(Duration::from_secs(6), async {
            tokio::join!(post, receive(&listener))
        })
        .await?;
        let data = payload?;
        let result: V = result?.error_for_status()?.json().await?;
        assert!(
            result["ok"]
                .as_str()
                .unwrap()
                .contains("delivery=t3-webhook")
        );
        if i == 0 {
            assert_eq!(data["action"]["kind"], "check_status")
        } else {
            assert_eq!(data["action"]["decision"], "approve_merge");
            assert_eq!(data["action"]["head_sha"], SHA);
        }
        let log = fs::read_to_string(root.path().join(".zstack-cache/inbox.jsonl"))?;
        assert!(log.ends_with('\n'));
        let mut rows = log
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<V>, _>>()?;
        assert_eq!(rows.len(), 2 * i + 2);
        for row in &mut rows[2 * i..] {
            let sig = row.as_object_mut().unwrap().remove("signature").unwrap();
            assert_eq!(sig, signature(&serde_json::to_vec(row)?));
            assert_eq!(row["id"], data["action_id"]);
        }
        assert_eq!(rows[2 * i], data["action"]);
        assert_eq!(rows[2 * i + 1]["delivery_status"], 204);
        assert_eq!(rows[2 * i + 1]["delivery"], "t3-webhook");
    }
    Ok(())
}
