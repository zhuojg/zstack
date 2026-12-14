use crate::{App, V, db, now, s, urls};
use anyhow::{Result, ensure};
use serde_json::json;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    time::Duration,
};
use tokio::{process::Command, time::timeout};

fn repository(url: &str) -> Option<&str> {
    let (repo, n) = url
        .strip_prefix("https://github.com/")?
        .trim_end_matches('/')
        .split_once("/pull/")?;
    let (owner, name) = repo.split_once('/')?;
    (n.parse::<u64>().ok()? > 0
        && [owner, name].iter().all(|v| {
            !matches!(*v, "" | "." | "..")
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        }))
    .then_some(repo)
}
fn key(url: &str) -> String {
    url.trim_end_matches('/').to_ascii_lowercase()
}

pub async fn refresh(app: &App, cfg: &V, exe: &Path) -> Result<()> {
    let rows = db::search(&app.conn(), "", "", false)?;
    let mut targets = BTreeSet::new();
    for t in &rows {
        if matches!(
            s(&t["phase"]),
            "closed" | "completed" | "merged_pending_release" | "archived"
        ) {
            continue;
        }
        for u in urls(t) {
            if let Some(repo) = repository(u)
                && (!cfg["repos"].is_array()
                    || db::list(&cfg["repos"]).iter().any(|r| {
                        crate::jobs::repo(s(r)).is_some_and(|v| v.eq_ignore_ascii_case(repo))
                    }))
            {
                targets.insert(key(u));
            }
        }
    }
    for url in targets {
        const FIELDS: &str = "state,mergeable,mergeStateStatus,reviewDecision,statusCheckRollup,headRefOid,updatedAt";
        let mut cmd = Command::new(exe);
        cmd.kill_on_drop(true)
            .env("GH_PROMPT_DISABLED", "1")
            .args(["pr", "view", &url, "--json", FIELDS]);
        let result = timeout(Duration::from_secs(12), cmd.output()).await;
        let out = match result {
            Ok(Ok(o)) if o.status.success() => o,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {
                eprintln!("PR refresh unavailable: {url}");
                continue;
            }
        };
        if let Err(e) = store(app, &url, &out.stdout) {
            eprintln!("PR snapshot: {e}")
        }
    }
    Ok(())
}
fn store(app: &App, url: &str, bytes: &[u8]) -> Result<()> {
    let mut data: V = serde_json::from_slice(bytes)?;
    let sha = s(&data["headRefOid"]);
    ensure!(
        matches!(s(&data["state"]), "OPEN" | "CLOSED" | "MERGED")
            && sha.len() == 40
            && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid PR result"
    );
    data["ci"] = json!(rollup(db::list(&data["statusCheckRollup"])));
    data.as_object_mut().unwrap().remove("statusCheckRollup");
    let _lock = app.lock()?;
    let c = app.conn();
    let raw = data.to_string();
    let changed = !c
        .prepare_cached("SELECT 1 FROM pr_snapshots WHERE url=? AND data=?")?
        .exists([url, &raw])?;
    c.execute(
        "INSERT OR REPLACE INTO pr_snapshots VALUES(?,?,?)",
        [url, &raw, &now()],
    )?;
    if changed {
        app.notify()
    }
    Ok(())
}

fn rollup(checks: &[V]) -> &'static str {
    let mut pending = false;
    for x in checks {
        let state = x["conclusion"].as_str().unwrap_or(s(&x["state"]));
        match state {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => {}
            "FAILURE" | "ERROR" | "TIMED_OUT" | "ACTION_REQUIRED" | "CANCELLED"
            | "STARTUP_FAILURE" | "STALE" => return "CI ✗",
            _ => pending = true,
        }
    }
    if checks.is_empty() {
        ""
    } else if pending {
        "CI ●"
    } else {
        "CI ✓"
    }
}
pub fn conflict(p: &V) -> bool {
    p["state"] == "OPEN" && (p["mergeable"] == "CONFLICTING" || p["mergeStateStatus"] == "DIRTY")
}
pub fn drift(t: &V, url: &str, p: &V) -> bool {
    let pin = &t["pull_request"];
    let sha = if key(s(&pin["url"])) == key(url) || s(&pin["url"]).is_empty() {
        s(&pin["head_sha"])
    } else {
        ""
    };
    let sha = if sha.is_empty() && urls(t).len() == 1 {
        s(&t["head_sha"])
    } else {
        sha
    };
    !sha.is_empty()
        && !s(&p["headRefOid"]).is_empty()
        && !sha.eq_ignore_ascii_case(s(&p["headRefOid"]))
}
pub fn enrich(c: &rusqlite::Connection, rows: &mut [V]) -> Result<()> {
    let cache = db::values(
        c,
        "SELECT json_set(data,'$.url',url,'$.fetched_at',fetched_at) FROM pr_snapshots",
        [],
    )?;
    let map: HashMap<_, _> = cache.iter().map(|p| (s(&p["url"]), p)).collect();
    for t in rows {
        let mut snaps = vec![];
        for url in urls(t) {
            if let Some(&p) = map.get(key(url).as_str()) {
                let mut snap = p.clone();
                snap["url"] = json!(url);
                snap["drift"] = json!(drift(t, url, p));
                snaps.push(snap);
            }
        }
        t["snapshots"] = json!(snaps);
    }
    Ok(())
}

#[test]
fn mixed_ci_and_conflict_states() {
    assert_eq!(rollup(&[]), "");
    assert_eq!(
        rollup(&[json!({"state":"SUCCESS"}), json!({"conclusion":"SKIPPED"})]),
        "CI ✓"
    );
    assert_eq!(
        rollup(&[json!({"status":"QUEUED","conclusion":null})]),
        "CI ●"
    );
    assert_eq!(
        rollup(&[json!({"state":"ERROR"}), json!({"state":"PENDING"})]),
        "CI ✗"
    );
    assert!(conflict(
        &json!({"state":"OPEN","mergeStateStatus":"DIRTY"})
    ));
    assert!(!conflict(
        &json!({"state":"MERGED","mergeStateStatus":"DIRTY"})
    ));
    assert!(repository("https://example.com/org/repo/pull/7").is_none());
    assert!(repository("https://github.com/owner/repo/pull/7?other").is_none());
}
