use crate::{App, V, db, now, s, write};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde_json::json;
use std::{collections::HashSet, sync::Mutex, time::Duration};

#[derive(Default)]
pub struct Outbox {
    // Unsigned Node entries already present at handoff may have been handled
    // elsewhere. Bridge actions have their own explicit resume contract.
    initial_queued: HashSet<String>,
    active: Mutex<HashSet<String>>,
    stopping: std::sync::atomic::AtomicBool,
}
impl Outbox {
    pub fn new(c: &rusqlite::Connection) -> Result<Self> {
        // Take the baseline once. A later restart must not swallow actions
        // appended while the server (or its webhook) was offline.
        c.execute(
            "INSERT OR IGNORE INTO meta SELECT 'initial-queued',json_group_array(id)
             FROM inbox_actions WHERE json_extract(data,'$.delivery')='queued'
             AND json_extract(data,'$.signature') IS NULL",
            [],
        )?;
        let ids: String = c.query_row(
            "SELECT value FROM meta WHERE key='initial-queued'",
            [],
            |r| r.get(0),
        )?;
        Ok(Self {
            initial_queued: serde_json::from_str(&ids)?,
            ..Self::default()
        })
    }
    pub fn stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::Acquire)
    }
    pub async fn drain(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
        // Let in-flight POSTs record their outcome before the runtime is dropped.
        while !self.active.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

struct Claim<'a>(&'a Outbox, &'a str);
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.0.active.lock().unwrap().remove(self.1);
    }
}

fn delays() -> Vec<i64> {
    let custom: Vec<_> = std::env::var("ZSTACK_WEBHOOK_RETRY_DELAYS_MS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|n| n.trim().parse::<i64>().ok())
        .filter(|n| (0..=86_400_000).contains(n))
        .collect();
    if custom.is_empty() {
        vec![2000, 5000, 15000, 30000, 60000]
    } else {
        custom
    }
}

pub fn handled(a: &V) -> bool {
    a["delivery"] == "t3-webhook" || matches!(s(&a["status"]), "dispatched" | "completed")
}

fn feedback(a: &V) -> bool {
    const KINDS: &[&str] = &[
        // Integrations with their own delivery lifecycle.
    ];
    KINDS.contains(&s(&a["kind"]))
}

fn due(a: &V, initial: bool) -> bool {
    if handled(a) {
        return false;
    }
    let attempts = a["delivery_attempts"].as_u64().unwrap_or_default() as usize;
    if feedback(a) {
        if attempts > 0 && a["next_retry_at"].is_null() {
            return false;
        }
    } else {
        if a["delivery"] == "queued" {
            if !a["signature"].is_string() {
                // Pick up newly appended external actions, never replay the
                // old Node queue or send an empty instruction.
                if initial || attempts != 0 || s(&a["copy_command"]).is_empty() {
                    return false;
                }
            } else if DateTime::parse_from_rfc3339(s(&a["ts"]))
                .is_ok_and(|ts| Utc::now() - ts.to_utc() < chrono::Duration::seconds(1))
            {
                // Give the originating RPC the first dispatch attempt.
                return false;
            }
        }
        if !DateTime::parse_from_rfc3339(s(&a["ts"]))
            .is_ok_and(|ts| Utc::now() - ts.to_utc() <= chrono::Duration::days(1))
        {
            return false;
        }
    }
    attempts <= delays().len()
        && DateTime::parse_from_rfc3339(s(&a["next_retry_at"])).map_or(true, |at| at <= Utc::now())
}

fn latest(app: &App, id: &str) -> Result<Option<V>> {
    let mut c = app.conn();
    write::refresh_inbox(app, &mut c)?;
    Ok(db::values(&c, "SELECT data FROM inbox_actions WHERE id=?", [id])?.pop())
}

async fn post(
    url: &str,
    secret: &str,
    action: &V,
    legacy_header: bool,
) -> Result<(Option<u16>, Option<String>)> {
    let body=json!({"source":"zstack-dashboard","action_id":action["id"],"ts":action["ts"],"action":action,"instruction":action["copy_command"]}).to_string();
    let ms = std::env::var("ZSTACK_WEBHOOK_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|ms| *ms >= 100)
        .unwrap_or(15000);
    let signature = write::sign(secret, &body);
    let mut request = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(ms))
        .build()?
        .post(url)
        .header("Content-Type", "application/json")
        .header("x-zstack-signature", &signature);
    if legacy_header {
        request = request.header("x-zstack-signature-256", signature);
    }
    let res = request.body(body).send().await;
    Ok(match res {
        Ok(r) if r.status().is_success() => (Some(r.status().as_u16()), None),
        Ok(mut r) => {
            let code = r.status().as_u16();
            let mut bytes = Vec::new();
            while bytes.len() < 720
                && let Ok(Some(chunk)) = r.chunk().await
            {
                bytes.extend_from_slice(&chunk[..chunk.len().min(720 - bytes.len())]);
            }
            let detail = String::from_utf8_lossy(&bytes)
                .replace(secret, "[redacted]")
                .replace(url, "[url]");
            (
                Some(code),
                Some(format!(
                    "HTTP {code}: {}",
                    detail.chars().take(180).collect::<String>()
                )),
            )
        }
        Err(e) if e.is_timeout() => (None, Some(format!("Timeout after {ms}ms (AbortError)"))),
        Err(e) => (
            None,
            Some(e.without_url().to_string().chars().take(160).collect()),
        ),
    })
}

pub fn lookup(app: &App, id: &str) -> Result<Option<V>> {
    let _lock = app.lock()?;
    latest(app, id)
}

pub async fn dispatch(app: &App, a: &V) -> Result<V> {
    deliver(app, a, false).await
}

pub async fn retry(app: &App, a: &V) -> Result<V> {
    deliver(app, a, true).await
}

async fn deliver(app: &App, a: &V, manual: bool) -> Result<V> {
    ensure!(app.write, "read-only");
    let id = s(&a["id"]);
    if !app.outbox.active.lock().unwrap().insert(id.to_owned()) {
        return lookup(app, id)?.context("unknown action");
    }
    let _guard = Claim(&app.outbox, id);
    ensure!(!app.outbox.stopping(), "shutting down");
    let mut row = lookup(app, id)?.context("unknown action")?;
    if handled(&row)
        || row["delivery_attempts"] != a["delivery_attempts"]
        || row["delivery"] != a["delivery"]
    {
        return Ok(row);
    }
    let cfg = write::config(app)?;
    let url = s(&cfg["webhook_url"]);
    let secret = s(&cfg["secret"]);
    let configured = !url.is_empty() && !secret.is_empty();
    let mut attempt = row["delivery_attempts"]
        .as_u64()
        .unwrap_or(0)
        .saturating_add(1);
    if manual {
        attempt = 1;
    }
    let signed = row
        .as_object_mut()
        .unwrap()
        .shift_remove("signature")
        .is_some();
    if manual || (signed && attempt > 1) {
        // Keep the signed request stable across retries, including after restart.
        row["delivery"] = json!("queued");
        row["delivery_error"] = V::Null;
        row["delivery_attempts"] = json!(0);
        row["next_retry_at"] = V::Null;
        row.as_object_mut().unwrap().shift_remove("delivery_status");
    }
    let (code, error) = if configured {
        post(
            url,
            secret,
            &row,
            !app.root.join(".zstack-cache/webhook.json").exists(),
        )
        .await?
    } else {
        (None, None)
    };
    let _lock = app.lock()?;
    let mut updated = latest(app, id)?.context("unknown action")?;
    let success = code.is_some_and(|n| (200..300).contains(&n));
    if handled(&updated) && !success {
        return Ok(updated);
    }
    updated.as_object_mut().unwrap().shift_remove("signature");
    let mut retry = V::Null;
    let mut delivery = if success {
        "t3-webhook"
    } else if !configured {
        "local-inbox"
    } else if code.is_none_or(|n| matches!(n, 408 | 429 | 500..))
        && let Some(delay) = delays().get(attempt as usize - 1)
    {
        retry = json!(
            (Utc::now() + chrono::Duration::milliseconds(*delay))
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        );
        "webhook-retrying"
    } else {
        "webhook-failed"
    };
    if feedback(&row) && !success {
        delivery = "queued";
        if !configured {
            attempt = 0;
        }
    }
    updated["delivery"] = json!(delivery);
    updated["delivery_status"] = json!(code);
    updated["delivery_attempts"] = json!(attempt);
    updated["delivery_error"] = json!(error);
    updated["next_retry_at"] = retry;
    if success {
        updated["delivered_at"] = json!(now());
    }
    write::record(app, &mut app.conn(), &updated)?;
    Ok(updated)
}

fn pending(app: &App) -> Result<Vec<V>> {
    let rows = db::values(
        &app.conn(),
        "SELECT data FROM inbox_actions WHERE json_extract(data,'$.delivery') IN ('queued','webhook-retrying') ORDER BY json_extract(data,'$.ts')",
        [],
    )?;
    Ok(rows
        .into_iter()
        .filter(|a| due(a, app.outbox.initial_queued.contains(s(&a["id"]))))
        .collect())
}

pub async fn run(app: App) {
    while !app.outbox.stopping() {
        if let Ok(cfg) = write::config(&app)
            && !s(&cfg["webhook_url"]).is_empty()
            && !s(&cfg["secret"]).is_empty()
        {
            match pending(&app) {
                Ok(rows) => {
                    for row in rows {
                        if let Err(e) = dispatch(&app, &row).await {
                            eprintln!("webhook delivery: {e}");
                        }
                    }
                }
                Err(e) => eprintln!("outbox: {e}"),
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_is_limited_to_unhandled_recent_work() {
        let retry = json!({"delivery":"webhook-retrying","ts":now(),"delivery_attempts":1,"next_retry_at":"2000-01-01T00:00:00Z"});
        assert!(due(&retry, true));
        for (field, val) in [
            ("status", json!("dispatched")),
            ("status", json!("completed")),
            ("ts", json!("2000-01-01T00:00:00Z")),
            ("delivery_attempts", json!(999)),
            ("next_retry_at", json!("2099-01-01T00:00:00Z")),
            ("delivery", json!("queued")),
            ("delivery", json!("t3-webhook")),
        ] {
            let mut changed = retry.clone();
            changed[field] = val;
            assert!(!due(&changed, true), "{changed}");
        }
    }
}
