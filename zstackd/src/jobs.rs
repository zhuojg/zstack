use crate::{App, V, db, s, urls, write};
use crate::{
    github::{Counts, Github},
    now,
};
use anyhow::Context;
use anyhow::{Result, ensure};
use chrono::Utc;
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::sleep;

pub fn watch(app: App) -> Result<Option<notify::RecommendedWatcher>> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let tasks = app.root.join("tasks");
    let inbox = app.root.join(".zstack-cache/inbox.jsonl");
    let watcher = notify::recommended_watcher(move |e: notify::Result<notify::Event>| match e {
        Ok(e)
            if !e.kind.is_access()
                && e.paths.iter().any(|p| {
                    p.starts_with(&tasks) || p == &inbox || p.ends_with("project.yaml")
                }) =>
        {
            let _ = tx.try_send(());
        }
        Err(err) => eprintln!("watch: {err}"),
        _ => {}
    });
    // Include the parent so creation of a previously absent cache is observable.
    let watcher = watcher
        .and_then(|mut watcher| {
            watcher.watch(&app.root, RecursiveMode::Recursive)?;
            Ok(watcher)
        })
        .map_err(|e| eprintln!("notify unavailable: {e}"))
        .ok();
    db::incremental(&app)?;
    tokio::spawn(async move {
        let period = Duration::from_millis(1500);
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                Some(())=rx.recv()=> sleep(Duration::from_millis(120)).await,
                _=ticks.tick()=>{}
            }
            while rx.try_recv().is_ok() {}
            let job = app.clone();
            match tokio::task::spawn_blocking(move || db::incremental(&job)).await {
                Ok(Ok(true)) => app.notify(),
                Ok(Ok(false)) => {}
                Ok(Err(e)) => eprintln!("sync: {e}"),
                Err(e) => eprintln!("worker: {e}"),
            }
        }
    });
    Ok(watcher)
}
fn quiet(t: &V, author: &str, login: &str) -> bool {
    if t["owner"] != "me"
        || s(&t["kind"]).is_empty()
        || t["kind"] == "review"
        || author.is_empty()
        || !author.eq_ignore_ascii_case(login)
    {
        return false;
    }
    let threads = &t["threads"];
    let imp = &threads["implementer"];
    let w = match s(&t["phase"]) {
        "in_progress" | "implementing" => imp,
        "reviewing" | "in_review" => db::list(&threads["reviewers"])
            .last()
            .filter(|v| !v.is_null())
            .unwrap_or(imp),
        "merging" => &threads["merger"],
        _ => return false,
    };
    if s(&w["thread_id"]).is_empty()
        || w["settled"] == true
        || !s(&w["settled_at"]).is_empty()
        || w["callback_expected"] == false
        || !matches!(
            s(&w["status"]),
            "" | "running" | "waiting" | "queued" | "starting" | "preparing"
        )
    {
        return false;
    }
    let time = t["updated_at"]
        .as_str()
        .filter(|x| !x.is_empty())
        .unwrap_or(s(&w["bound_at"]));
    chrono::DateTime::parse_from_rfc3339(time).is_ok_and(|ts| {
        (chrono::Utc::now() - ts.to_utc()).num_minutes()
            < t["lease_minutes"].as_i64().filter(|x| *x > 0).unwrap_or(45)
    })
}
pub(crate) fn repo(v: &str) -> Option<String> {
    let lower = v.to_ascii_lowercase();
    let name = lower
        .strip_prefix("https://github.com/")
        .or_else(|| lower.strip_prefix("github.com/"))
        .unwrap_or(&lower);
    let name = name.strip_suffix(".git").unwrap_or(name);
    let (a, b) = name.split_once('/')?;
    [a, b]
        .iter()
        .all(|p| {
            !p.is_empty()
                && *p != ".."
                && *p != "."
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        .then(|| name.to_ascii_lowercase())
}

const WATCH: &str = ".zstack-cache/github-watch.json";
const CURSOR: &str = ".zstack-cache/github-cursor.json";

fn settings(app: &App, mut cfg: V) -> Result<V> {
    for (key, value) in cfg.as_object().context("invalid github-watch.json")? {
        ensure!(
            match key.as_str() {
                "enabled"
                | "watchReviewRequested"
                | "watchTrackedPrPush"
                | "watchTrackedPrComments" => value.is_boolean(),
                "intervalSeconds" => value.as_u64().is_some_and(|n| (1..=86400).contains(&n)),
                "login" => crate::github::valid_login(s(value)),
                "repos" => value.is_array() && db::list(value).iter().all(|v| repo(s(v)).is_some()),
                _ => false,
            },
            "invalid GitHub config field: {key}"
        );
    }
    let mut projects = BTreeMap::new();
    for v in db::values(
        &app.conn(),
        "SELECT json_object('slug',slug,'repo',repo) FROM projects ORDER BY slug",
        [],
    )? {
        if let Some(name) = repo(s(&v["repo"])) {
            projects.insert(name, v["slug"].clone());
        }
    }
    let mut seen = HashSet::new();
    let repos: Vec<String> = if cfg["repos"].is_array() {
        db::list(&cfg["repos"])
            .iter()
            .filter_map(|v| repo(s(v)))
            .filter(|r| seen.insert(r.clone()))
            .collect()
    } else {
        projects.keys().cloned().collect()
    };
    cfg["repos"] = json!(repos);
    cfg["projectByRepo"] = json!(projects);
    for key in [
        "enabled",
        "watchReviewRequested",
        "watchTrackedPrPush",
        "watchTrackedPrComments",
    ] {
        if cfg[key].is_null() {
            cfg[key] = json!(true);
        }
    }
    if cfg["intervalSeconds"].is_null() {
        cfg["intervalSeconds"] = json!(60);
    }
    Ok(cfg)
}

fn read_config(app: &App) -> Result<V> {
    write::safe(&app.root, WATCH)?;
    let path = app.root.join(WATCH);
    if path.try_exists()? {
        Ok(serde_json::from_str(&db::read(&path)?)?)
    } else {
        Ok(json!({}))
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Cursor {
    login: String,
    authenticated_login: String,
    last_sync_at: Option<String>,
    last_attempt_at: Option<String>,
    last_error: Option<String>,
    etags: BTreeMap<String, V>,
    seen_events: BTreeMap<String, String>,
    pr_heads: BTreeMap<String, String>,
    review_requests: BTreeMap<String, V>,
    pr_closed: BTreeMap<String, bool>,
    pr_latest_comment_id: BTreeMap<String, u64>,
    baselines: BTreeMap<String, bool>,
    recent_events: Vec<V>,
    stats: Counts,
}

impl Cursor {
    fn load(app: &App) -> Result<Self> {
        let mut cursor: Self = if let Some(data) = db::strings(
            &app.conn(),
            "SELECT value FROM meta WHERE key='github-cursor'",
            [],
        )?
        .pop()
        {
            serde_json::from_str(&data)?
        } else {
            write::safe(&app.root, CURSOR)?;
            let path = app.root.join(CURSOR);
            if path.try_exists()? {
                let mut value: V = serde_json::from_str(&db::read(&path)?)
                    .context("invalid github-cursor.json")?;
                if value["login"].is_null() && value.is_object() {
                    value["login"] = json!("");
                }
                serde_json::from_value(value)?
            } else {
                Self::default()
            }
        };
        for action in db::values(
            &app.conn(),
            "SELECT data FROM inbox_actions WHERE json_extract(data,'$.event_key') IS NOT NULL",
            [],
        )? {
            cursor
                .seen_events
                .entry(s(&action["event_key"]).to_owned())
                .or_insert_with(|| s(&action["ts"]).to_owned());
        }
        Ok(cursor)
    }

    fn account(&mut self, login: &str, authenticated: &str) {
        if (!self.login.is_empty() && !self.login.eq_ignore_ascii_case(login))
            || (!self.authenticated_login.is_empty()
                && !self.authenticated_login.eq_ignore_ascii_case(authenticated))
        {
            *self = Self::default();
        }
        self.login = login.into();
        self.authenticated_login = authenticated.into();
    }

    fn save(&self, app: &App) -> Result<()> {
        let _lock = app.lock()?;
        let raw = serde_json::to_string(self)?;
        write::safe(&app.root, CURSOR)?;
        write::save(&app.root.join(CURSOR), &raw)?;
        app.conn().execute(
            "INSERT OR REPLACE INTO meta VALUES('github-cursor',?)",
            [raw],
        )?;
        Ok(())
    }

    async fn notify(
        &mut self,
        app: &App,
        event: V,
        baseline: bool,
        silent: bool,
        counts: &mut Counts,
    ) -> Result<()> {
        let id = s(&event["event_key"]).to_owned();
        if self.seen_events.contains_key(&id) {
            return Ok(());
        }
        let ts = now();
        if !baseline && let Some(action) = write::enqueue(app, event.clone(), silent)? {
            let delivery = if silent {
                action
            } else {
                crate::outbox::dispatch(app, &action).await?
            };
            let mut recent = event;
            recent["ts"] = json!(ts);
            recent["delivery"] = delivery["delivery"].clone();
            self.recent_events.insert(0, recent);
            self.recent_events.truncate(20);
            counts.events += 1;
        }
        self.seen_events.insert(id, ts);
        Ok(())
    }
}

fn sha(pr: &V) -> Option<&str> {
    pr["head"]["sha"]
        .as_str()
        .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn number(v: &V) -> Option<u64> {
    v.as_u64().filter(|n| *n <= 9_007_199_254_740_991)
}

struct Tracked<'a> {
    active: HashSet<String>,
    tasks: BTreeMap<String, Vec<&'a V>>,
}
impl<'a> Tracked<'a> {
    fn new(rows: &'a [V], cfg: &V) -> Self {
        let mut tracked = Self {
            active: HashSet::new(),
            tasks: BTreeMap::new(),
        };
        for t in rows {
            for raw in urls(t) {
                let url = raw.to_ascii_lowercase();
                let Some((name, n)) = url
                    .strip_prefix("https://github.com/")
                    .and_then(|p| p.split_once("/pull/"))
                else {
                    continue;
                };
                let n = n.strip_suffix('/').unwrap_or(n);
                if n.starts_with('0')
                    || n.is_empty()
                    || !n.bytes().all(|b| b.is_ascii_digit())
                    || repo(name).is_none()
                {
                    continue;
                }
                let key = format!("{name}#{n}");
                tracked.active.insert(key.clone());
                if !matches!(
                    s(&t["phase"]),
                    "done" | "completed" | "merged_pending_release"
                ) && write::valid(s(&t["task_id"]))
                    && db::list(&cfg["repos"]).iter().any(|r| r == name)
                {
                    tracked.tasks.entry(key).or_default().push(t);
                }
            }
        }
        tracked
    }
}

enum Watch<'a> {
    Review(&'a str),
    Head(&'a str),
    Comment(&'a str, &'static str),
}
struct Cycle<'a> {
    app: &'a App,
    cfg: &'a V,
    gh: &'a mut Github,
    tracked: Tracked<'a>,
    cursor: Cursor,
}

impl Cycle<'_> {
    async fn check(&mut self, watch: Watch<'_>) -> Result<()> {
        let (stream, url) = match watch {
            Watch::Review(repo) => (
                format!("review:{repo}"),
                format!("repos/{repo}/pulls?state=open&per_page=100"),
            ),
            Watch::Head(key) => {
                let (repo, n) = key.split_once('#').unwrap();
                (format!("head:{key}"), format!("repos/{repo}/pulls/{n}"))
            }
            Watch::Comment(key, kind) => {
                let (repo, n) = key.split_once('#').unwrap();
                let path = match kind {
                    "issue" => format!("issues/{n}/comments"),
                    "review_comment" => format!("pulls/{n}/comments"),
                    _ => format!("pulls/{n}/reviews"),
                };
                (
                    format!("comment:{key}:{kind}"),
                    format!("repos/{repo}/{path}?per_page=100"),
                )
            }
        };
        let c = &mut self.cursor;
        let page = self.gh.stream(url, &c.etags).await?;
        if self.app.poller.is_paused() {
            return Ok(());
        }
        let baseline = c.baselines.get(&stream) != Some(&true);
        let login = c.login.clone();
        let counts = &mut self.gh.counts;
        for item in page.items {
            if self.app.poller.is_paused() || self.app.outbox.stopping() {
                return Ok(());
            }
            match watch {
                Watch::Review(repo) => {
                    let (Some(n), Some(sha)) = (number(&item["number"]), sha(&item)) else {
                        continue;
                    };
                    let key = format!("{repo}#{n}");
                    let active = self.tracked.active.contains(&key);
                    let includes = |k: &str| {
                        db::list(&item[k])
                            .iter()
                            .any(|v| s(&v["login"]).eq_ignore_ascii_case(&login))
                    };
                    let requested = includes("requested_reviewers");
                    let author = s(&item["user"]["login"]);
                    let ready = item["draft"] != true
                        && !author.is_empty()
                        && !author.eq_ignore_ascii_case(&login);
                    let prior = c.review_requests.get(&key);
                    let new_request = requested && !prior.is_some_and(|v| v["requested"] == true);
                    let round = prior.and_then(|v| v["round"].as_u64()).unwrap_or(0)
                        + u64::from(new_request);
                    if (requested || includes("assignees") || ready) && (!active || new_request) {
                        let suffix = if (active && prior.is_some() && new_request)
                            || (requested && round > 1)
                        {
                            format!("{key}:request:{round}")
                        } else {
                            format!("{key}@{sha}")
                        };
                        let event = json!({"kind":"github_pr_review_requested","source":"github-poller","event_key":format!("github_pr_review_requested:{suffix}"),"pr_url":format!("https://github.com/{repo}/pull/{n}"),"pr_number":n,"head_sha":sha,"project_slug":self.cfg["projectByRepo"][repo]});
                        c.notify(self.app, event, baseline, false, counts).await?;
                    }
                    c.review_requests
                        .insert(key, json!({"requested":requested,"round":round}));
                }
                Watch::Head(key) => {
                    let (repo, n) = key.split_once('#').unwrap();
                    let n = n.parse::<u64>()?;
                    let open = item["state"] == "open";
                    if open {
                        c.pr_closed.remove(key);
                    } else if item["state"].is_string() {
                        c.pr_closed.insert(key.into(), true);
                    }
                    let Some(sha) = sha(&item) else { continue };
                    let url = format!("https://github.com/{repo}/pull/{n}");
                    let cache = json!({"state":item["state"],"draft":item["draft"],"head_sha":sha});
                    {
                        let _lock = self.app.lock()?;
                        self.app.conn().execute(
                            "INSERT OR REPLACE INTO github_pr_cache VALUES(?,?)",
                            [&url, &cache.to_string()],
                        )?;
                    }
                    for t in &self.tracked.tasks[key] {
                        let id = s(&t["task_id"]);
                        let task_key = format!("{id}:{key}");
                        let previous = c.pr_heads.get(&task_key);
                        if previous.is_some_and(|old| old == sha) {
                            continue;
                        }
                        let event = json!({"kind":"github_pr_synchronized","source":"github-poller","event_key":format!("github_pr_synchronized:{id}@{sha}"),"pr_url":url,"pr_number":n,"task_id":id,"project_slug":t["project_slug"],"head_sha":sha});
                        c.notify(
                            self.app,
                            event,
                            previous.is_none() || !open,
                            quiet(t, s(&item["user"]["login"]), &login),
                            counts,
                        )
                        .await?;
                        c.pr_heads.insert(task_key, sha.into());
                    }
                }
                Watch::Comment(key, kind) => {
                    let Some(id) = number(&item["id"]) else {
                        continue;
                    };
                    let author = s(&item["user"]["login"]);
                    if author.is_empty()
                        || (kind == "review"
                            && (s(&item["submitted_at"]).is_empty()
                                || s(&item["body"]).trim().is_empty()))
                    {
                        continue;
                    }
                    let (repo, n) = key.split_once('#').unwrap();
                    let n = n.parse::<u64>()?;
                    let t = self.tracked.tasks[key][0];
                    let event = json!({"kind":"github_pr_commented","source":"github-poller","event_key":format!("github_pr_commented:{key}:{kind}:{id}"),"pr_url":format!("https://github.com/{repo}/pull/{n}"),"pr_number":n,"task_id":t["task_id"],"project_slug":t["project_slug"],"comment_id":id,"comment_type":kind});
                    c.notify(
                        self.app,
                        event,
                        baseline || author.eq_ignore_ascii_case(&login),
                        false,
                        counts,
                    )
                    .await?;
                    let last = c.pr_latest_comment_id.entry(stream.clone()).or_default();
                    *last = (*last).max(id);
                }
            }
        }
        // A failed page or enqueue must never consume that stream's validator.
        let changed = baseline || !page.validators.is_empty();
        c.etags.extend(page.validators);
        c.baselines.insert(stream, true);
        // Keep a completed first baseline across shutdown during a later stream.
        if changed {
            c.save(self.app)?;
        }
        Ok(())
    }
}

pub fn seed(app: &App) -> Result<()> {
    let _lock = app.lock()?;
    // Seed before the first request, even if gh is temporarily offline.
    if !app
        .conn()
        .prepare_cached("SELECT 1 FROM meta WHERE key='github-cursor'")?
        .exists([])?
    {
        let raw = serde_json::to_string(&Cursor::load(app)?)?;
        app.conn().execute(
            "INSERT OR IGNORE INTO meta VALUES('github-cursor',?)",
            [raw],
        )?;
    }
    Ok(())
}

async fn scan(app: &App, cfg: &V, gh: &mut Github) -> Result<()> {
    gh.login().await?;
    let login = cfg["login"]
        .as_str()
        .unwrap_or(&gh.authenticated)
        .to_ascii_lowercase();
    let mut cursor = Cursor::load(app)?;
    cursor.account(&login, &gh.authenticated);
    let rows = db::search(&app.conn(), "", "", false)?;
    let tracked = Tracked::new(&rows, cfg);
    let mut watches = Vec::new();
    if cfg["watchReviewRequested"] == true {
        watches.extend(db::list(&cfg["repos"]).iter().map(|r| Watch::Review(s(r))));
    }
    let keys: Vec<_> = tracked.tasks.keys().cloned().collect();
    for key in &keys {
        if cfg["watchTrackedPrPush"] == true {
            watches.push(Watch::Head(key));
        }
        if cfg["watchTrackedPrComments"] == true {
            for kind in ["issue", "review_comment", "review"] {
                watches.push(Watch::Comment(key, kind));
            }
        }
    }
    let mut cycle = Cycle {
        app,
        cfg,
        gh,
        tracked,
        cursor,
    };
    let mut errors = vec![];
    for watch in watches {
        if app.outbox.stopping() {
            return Ok(());
        }
        if app.poller.is_paused() || cycle.gh.retry_at > Utc::now().timestamp_millis() {
            break;
        }
        if let Watch::Comment(key, _) = watch
            && cycle.cursor.pr_closed.get(key) == Some(&true)
        {
            continue;
        }
        if let Err(e) = cycle.check(watch).await {
            errors.push(e.to_string());
        }
    }
    let c = &mut cycle.cursor;
    c.last_attempt_at = Some(now());
    c.last_error = errors.first().cloned();
    if errors.is_empty() {
        c.last_sync_at = c.last_attempt_at.clone();
    }
    c.stats.events += cycle.gh.counts.events;
    c.stats.responses += cycle.gh.counts.responses;
    c.stats.not_modified += cycle.gh.counts.not_modified;
    c.save(app)?;
    if let Some(error) = errors.first() {
        anyhow::bail!("{error}")
    }
    Ok(())
}

#[derive(Default)]
pub struct Poller {
    pub enabled: bool,
    paused: std::sync::atomic::AtomicBool,
    github: tokio::sync::Mutex<Github>,
    status: std::sync::Mutex<V>,
    wake: tokio::sync::Notify,
}
pub fn status(app: &App) -> Result<V> {
    let mut cfg = settings(app, read_config(app)?)?;
    cfg.as_object_mut().unwrap().shift_remove("projectByRepo");
    let cursor = db::values(
        &app.conn(),
        "SELECT value FROM meta WHERE key='github-cursor'",
        [],
    )?
    .pop()
    .unwrap_or_default();
    for key in [
        "lastSyncAt",
        "lastAttemptAt",
        "lastError",
        "stats",
        "recentEvents",
        "login",
    ] {
        if cfg[key].is_null() {
            cfg[key] = cursor[key].clone();
        }
    }
    if let Some(fields) = app.poller.status.lock().unwrap().as_object() {
        cfg.as_object_mut().unwrap().extend(fields.clone());
    }
    if cfg["running"].is_null() {
        cfg["running"] = json!(false);
    }
    if !app.poller.enabled {
        cfg["enabled"] = json!(false);
    }
    if cfg["enabled"] == false {
        cfg["nextSyncAt"] = V::Null;
    }
    cfg["state"] = json!(if cfg["enabled"] == false {
        "paused"
    } else if !cfg["lastError"].is_null() {
        "degraded"
    } else if cfg["lastSyncAt"].is_null() {
        "starting"
    } else {
        "active"
    });
    cfg["pid"] = json!(std::process::id());
    cfg["launchd"] = json!({"managed":cfg!(target_os = "macos") && std::env::var("ZSTACK_LAUNCHD_LABEL").as_deref() == Ok("dev.zstack.daemon")});
    Ok(cfg)
}

pub fn update(app: &App, patch: V) -> Result<V> {
    let _lock = app.lock()?;
    let mut cfg = read_config(app)?;
    ensure!(cfg.is_object(), "invalid GitHub config");
    for (key, val) in patch.as_object().context("invalid patch")? {
        ensure!(
            matches!(key.as_str(), "enabled" | "intervalSeconds"),
            "invalid patch field"
        );
        cfg[key] = val.clone();
    }
    settings(app, cfg.clone())?;
    write::save(&app.root.join(WATCH), &cfg.to_string())?;
    app.poller.paused.store(
        cfg["enabled"] == false,
        std::sync::atomic::Ordering::Release,
    );
    app.poller.wake.notify_one();
    status(app)
}

fn timestamp(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|ts| ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

pub async fn sync(app: &App) -> Result<V> {
    let mut gh = app.poller.github.lock().await;
    let cfg = settings(app, read_config(app)?)?;
    let mut report = json!(Counts::default());
    if app.poller.enabled && cfg["enabled"] == true && Utc::now().timestamp_millis() >= gh.retry_at
    {
        // A manual sync does not reschedule the background poll.
        let next = app.poller.status.lock().unwrap()["nextSyncAt"].clone();
        *app.poller.status.lock().unwrap() =
            json!({"running":true,"nextSyncAt":next,"lastAttemptAt":now()});
        app.poller
            .paused
            .store(false, std::sync::atomic::Ordering::Release);
        gh.counts = Counts::default();
        let events = async {
            if app.write {
                scan(app, &cfg, &mut gh).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, snapshots) = tokio::join!(
            events,
            crate::pr::refresh(app, &cfg, std::path::Path::new("gh"))
        );
        if let Err(e) = snapshots {
            eprintln!("PR snapshot: {e}");
        }
        let err = result.err().map(|e| e.to_string());
        if let Some(e) = &err {
            eprintln!("GitHub poll: {e}");
        }
        let retry = (gh.retry_at > Utc::now().timestamp_millis()).then(|| timestamp(gh.retry_at));
        *app.poller.status.lock().unwrap() = json!({"running":false,"nextSyncAt":next,"lastError":err,"lastAttemptAt":now(),"retryAt":retry});
        report = json!(gh.counts);
    }
    let state = status(app)?;
    report["state"] = state["state"].clone();
    report["error"] = state["lastError"].clone();
    report["allNotModified"] =
        json!(report["notModified"] != 0 && report["responses"] == 0 && report["error"].is_null());
    Ok(report)
}

pub async fn poll(app: App) {
    let mut failures = 0u32;
    loop {
        let interval = match sync(&app).await {
            Ok(result) => {
                if result["error"].is_null() {
                    failures = 0
                } else {
                    failures = (failures + 1).min(6);
                }
                read_config(&app)
                    .ok()
                    .and_then(|v| v["intervalSeconds"].as_u64())
                    .unwrap_or(60)
            }
            Err(e) => {
                eprintln!("GitHub poll: {e}");
                60
            }
        }
        .clamp(1, 86400);
        let backoff = (interval << failures).min(interval.max(300));
        let retry = app.poller.github.lock().await.retry_at;
        let current = Utc::now().timestamp_millis();
        let next = (current + (backoff * 1000) as i64).max(retry);
        app.poller.status.lock().unwrap()["nextSyncAt"] = json!(timestamp(next));
        tokio::select! {
            _=sleep(Duration::from_millis((next-current) as u64))=>{},
            _=app.poller.wake.notified()=>{},
        }
    }
}
#[test]
fn callback_requires_live_worker() {
    let mut t = json!({"owner":"me","kind":"feature","phase":"reviewing","updated_at":crate::now(),"threads":{"reviewers":[{"thread_id":"worker","status":"running"}]}});
    assert!(quiet(&t, "ME", "me"));
    assert!(!quiet(&t, "", "me"));
    assert!(!quiet(&t, "other", "me"));
    t["threads"]["reviewers"][0]["settled"] = json!(true);
    assert!(!quiet(&t, "me", "me"));
    t["threads"]["reviewers"][0]["settled"] = json!(false);
    t["updated_at"] = json!("2000-01-01T00:00:00Z");
    assert!(!quiet(&t, "me", "me"));
}

#[cfg(unix)]
#[tokio::test]
async fn poller_baseline_push_and_etag() -> Result<()> {
    use std::{fs, os::unix::fs::PermissionsExt};
    let (_tmp, app) = crate::tests::fixture()?;
    let dir = app.root.join("tasks/active/demo-task");
    fs::create_dir(&dir)?;
    fs::write(dir.join("state.json"),json!({"task_id":"demo-task","project_slug":"demo","phase":"implementing","kind":"feature","owner":"me","updated_at":crate::now(),"threads":{"implementer":{"thread_id":"active"}},"pull_requests":["https://github.com/example/project/pull/2"]}).to_string())?;
    db::sync(&mut app.conn(), &app.root)?;
    let exe = app.root.join("fake-gh");
    fs::write(
        &exe,
        r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
test "$1 $2 $3" = "api --hostname github.com"
case "$4" in
user) echo me; exit;;
esac
test "$4" = "--include"
case "$5" in
repos/example/project/pulls/2) printf 'HTTP/2 200 OK\r\n\r\n'; cat pr;;
repos/example/project/pulls\?*)
    if [ "${7:-}" = "If-None-Match: second" ]; then
        touch conditional
        printf 'HTTP/2 304 Not Modified\r\n\r\n'
    else
        printf 'HTTP/2 200 OK\r\nETag: %s\r\n\r\n' "$(cat tag)"
        cat pr
    fi;;
*) exit 1;;
esac
"#,
    )?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    let mut gh = Github {
        executable: Some(exe),
        ..Default::default()
    };
    let cfg = json!({"repos":["example/project"],"watchTrackedPrComments":false});
    for (tag, sha) in [("first", "a"), ("second", "b"), ("second", "b")] {
        fs::write(app.root.join("tag"), tag)?;
        fs::write(app.root.join("pr"),json!([{"number":2,"user":{"login":"me"},"state":"open","head":{"sha":sha.repeat(40)}}]).to_string())?;
        scan(&app, &settings(&app, cfg.clone())?, &mut gh).await?;
        if tag == "first" {
            assert!(!app.root.join(".zstack-cache/inbox.jsonl").exists())
        }
    }
    assert!(app.root.join("conditional").exists());
    let actions = db::values(&app.conn(), "SELECT data FROM inbox_actions", [])?;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["delivery"], "quiet-sync");
    assert_eq!(actions[0]["kind"], "github_pr_synchronized");
    Ok(())
}

impl Poller {
    fn is_paused(&self) -> bool {
        self.paused.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Default::default()
        }
    }
}
