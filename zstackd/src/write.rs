use crate::{App, Connection, PHASES, V, db, now, s};
use anyhow::{Context, Result, ensure};
use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use std::{fs, io::Write, path::Path};
use uuid::Uuid;

const JOURNAL: &str = ".zstack-cache/zstackd-undo.json";
const INBOX: &str = ".zstack-cache/inbox.jsonl";

pub fn cache_file(root: &Path, name: &str) -> Result<fs::File> {
    safe(root, name)?;
    fs::create_dir_all(root.join(".zstack-cache"))?;
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(options.open(root.join(name))?)
}

pub fn lock(root: &Path) -> Result<fs::File> {
    let lock = cache_file(root, ".zstack-cache/zstackd-write.lock")?;
    lock.lock()?;
    Ok(lock)
}

pub fn valid(id: &str) -> bool {
    (2..=101).contains(&id.len())
        && id.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || (i > 0 && matches!(b, b'-' | b'_'))
        })
}
pub fn save(file: &Path, data: &str) -> Result<()> {
    let dir = file.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(data.as_bytes())?;
    f.as_file().sync_all()?;
    f.persist(file)?;
    Ok(())
}
pub fn safe(root: &Path, rel: &str) -> Result<()> {
    let mut p = root.to_owned();
    for part in Path::new(rel).components() {
        ensure!(
            matches!(part, std::path::Component::Normal(_)),
            "invalid path"
        );
        p.push(part);
        ensure!(!p.is_symlink(), "unsafe path")
    }
    Ok(())
}
pub fn recover(c: &Connection, root: &Path) -> Result<()> {
    safe(root, JOURNAL)?;
    let path = root.join(JOURNAL);
    if !path.try_exists()? {
        return Ok(());
    }
    let undo: V = serde_json::from_str(&db::read(&path)?)?;
    if !c
        .prepare_cached("SELECT 1 FROM meta WHERE key='commit' AND value=?")?
        .exists([s(&undo["id"])])?
    {
        if let Some(dest) = undo["archive"].as_str() {
            safe(root, dest)?;
            let parts = dest.split('/').collect::<Vec<_>>();
            ensure!(
                matches!(parts.as_slice(),["tasks","archive",month,_] if month.len()==7 && month.bytes().all(|b| b.is_ascii_digit() || b==b'-')),
                "invalid archive path"
            );
            let id = s(&undo["task_id"]);
            ensure!(
                valid(id)
                    && (parts[3] == id
                        || parts[3]
                            .strip_prefix(&format!("{id}-"))
                            .is_some_and(|n| n.parse::<u32>().is_ok())),
                "invalid archived id"
            );
            let src = format!("tasks/active/{id}");
            safe(root, &src)?;
            if !root.join(&src).try_exists()? {
                fs::rename(root.join(dest), root.join(src))?;
            }
        }
        for (name, old) in undo["files"].as_object().context("invalid journal")? {
            safe(root, name)?;
            let parts: Vec<_> = name.split('/').collect();
            ensure!(
                matches!(name.as_str(), INBOX | "tasks/BOARD.md" | "tasks/BACKLOG.md")
                    || matches!(parts.as_slice(),["tasks","active",id,"receipts",file] if valid(id) && file.ends_with(".json"))
                    || matches!(parts.as_slice(),["tasks","active",id,"state.json"|"events.jsonl"] if valid(id)),
                "invalid journal target"
            );
            let file = root.join(name);
            if let Some(text) = old.as_str() {
                save(&file, text)?
            } else if file.exists() {
                fs::remove_file(file)?
            }
        }
        if let Some(id) = undo["new"].as_str().filter(|id| valid(id)) {
            let dir = root.join("tasks/active").join(id);
            safe(root, &format!("tasks/active/{id}"))?;
            let _ = fs::remove_dir(dir.join("receipts"));
            let _ = fs::remove_dir(dir);
        }
    }
    fs::remove_file(path)?;
    Ok(())
}
// Serialize with the watcher. A committed SQL marker distinguishes rollback from cleanup after a crash.
pub fn project(
    c: &mut Connection,
    root: &Path,
    files: Vec<(String, String)>,
    new: Option<&str>,
) -> Result<()> {
    commit(c, root, files, new, None)
}
pub fn commit(
    c: &mut Connection,
    root: &Path,
    files: Vec<(String, String)>,
    new: Option<&str>,
    archive: Option<(&str, &str)>,
) -> Result<()> {
    safe(root, JOURNAL)?;
    ensure!(!root.join(JOURNAL).exists(), "pending recovery");
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let id = Uuid::new_v4().to_string();
    let mut undo = json!({"id":id,"files":{},"new":new});
    if let Some((task, dest)) = archive {
        safe(root, dest)?;
        ensure!(!root.join(dest).try_exists()?, "archive destination exists");
        undo["archive"] = json!(dest);
        undo["task_id"] = json!(task);
    }
    for (name, _) in &files {
        safe(root, name)?;
        let file = root.join(name);
        undo["files"][name] = if file.try_exists()? {
            V::String(db::read(&file)?)
        } else {
            V::Null
        };
    }
    save(&root.join(JOURNAL), &undo.to_string())?;
    let result = (|| -> Result<()> {
        if let Some(id) = new {
            fs::create_dir_all(root.join(format!("tasks/active/{id}/receipts")))?
        }
        for (name, data) in &files {
            save(&root.join(name), data)?
        }
        if let Some((task, dest)) = archive {
            let target = root.join(dest);
            fs::create_dir_all(target.parent().unwrap())?;
            fs::rename(root.join("tasks/active").join(task), target)?;
        }
        if files.len() == 1 && files[0].0 == INBOX {
            db::inbox(&tx, root)?
        } else {
            db::import(&tx, root)?
        }
        tx.execute("INSERT OR REPLACE INTO meta VALUES('commit',?)", [id])?;
        tx.commit()?;
        Ok(())
    })();
    recover(c, root)?;
    result
}
pub fn append(root: &Path, path: &str, row: &V) -> Result<String> {
    safe(root, path)?;
    let mut raw = db::read(&root.join(path))?;
    if !raw.is_empty() && !raw.ends_with('\n') {
        raw.push('\n')
    }
    raw.push_str(&row.to_string());
    raw.push('\n');
    Ok(raw)
}

pub fn change(app: &App, v: &V, create: bool) -> Result<()> {
    ensure!(app.write, "read-only");
    let _lock = app.sync_locked()?;
    change_inner(app, v, create, false)?;
    Ok(())
}
pub fn change_cli(app: &App, v: &V, create: bool) -> Result<()> {
    change_inner(app, v, create, true)
}
fn change_inner(app: &App, v: &V, create: bool, cli: bool) -> Result<()> {
    ensure!(app.write, "read-only");
    let mut c = app.conn();
    let root = &app.root;
    let id = s(&v["task_id"]);
    ensure!(valid(id), "invalid task id");
    let phase = s(&v["phase"]);
    ensure!(PHASES.contains(&phase), "invalid phase");
    let now = now();
    let dir = format!("tasks/active/{id}");
    let state = format!("{dir}/state.json");
    let events = format!("{dir}/events.jsonl");
    safe(root, &state)?;
    let (mut t, mut event) = if create {
        ensure!(
            !root.join(&dir).try_exists()?
                && !c
                    .prepare_cached("SELECT 1 FROM tasks WHERE task_id=?")?
                    .exists([id])?,
            "duplicate id"
        );
        let slug = s(&v["project_slug"]);
        let title = s(&v["title"]).trim();
        ensure!(!title.is_empty(), "missing title");
        let policy: String =
            c.query_row("SELECT policy FROM projects WHERE slug=?", [slug], |r| {
                r.get(0)
            })?;
        let priority = match s(&v["priority"]) {
            "P0" | "P1" | "P2" => s(&v["priority"]),
            _ => "P1",
        };
        (
            json!({"schema_version":1,"task_id":id,"project_slug":slug,"title":title,"kind":"feature","owner":"me","priority":priority,"depends_on":[],"release_id":null,"lease_minutes":45,"created_at":now,
 "threads":{"implementer":null,"reviewers":[],"investigators":[],"merger":null},"pull_request":null,"pull_requests":[],"gates":{"independent_review_pass":{"satisfied":false,"verified_head_sha":null,"reviewer_thread_id":null,"receipt_path":null},"merge_authorization":{"policy":policy,"approved":false,"approved_by":null,"approved_at":null,"approved_head_sha":null},"deploy_authorization":{"policy":"forbidden_by_default","requested":false,"approved":false}},"idempotency_keys":{},"open_risks":[]}),
            json!({"type":"task_initialized","ts":now,"project_slug":slug,"title":title,"phase":phase,"owner":"me","kind":"feature","priority":priority,"merge_policy":policy}),
        )
    } else {
        let t: V = serde_json::from_str(&db::read(&root.join(&state))?)?;
        ensure!(t["task_id"] == id, "task mismatch");
        let e = json!({"type":"phase_updated","ts":now,"from":t["phase"],"to":phase,"next_step":v.get("next_step").unwrap_or(&t["next_step"])});
        (t, e)
    };
    t["phase"] = json!(phase);
    t["updated_at"] = json!(now);
    if create || v.get("next_step").is_some() {
        t["next_step"] = v["next_step"].clone()
    }
    if let Some(priority) = v.get("priority") {
        ensure!(
            matches!(s(priority), "P0" | "P1" | "P2"),
            "invalid priority"
        );
        t["priority"] = priority.clone();
    }
    if cli || create {
        crate::ops::fields(&mut t, v, &mut event, create)
    }
    let log = append(root, &events, &event)?;
    let mut files = vec![(events, log), (state, format!("{t:#}\n"))];
    if cli {
        let mut rows = crate::board::rows(&c)?;
        rows.retain(|x| x["task_id"] != id);
        rows.insert(0, t);
        let (docs, _) = crate::board::render(&c, rows)?;
        files.extend(docs);
    }
    project(&mut c, root, files, create.then_some(id))?;
    app.notify();
    Ok(())
}
pub fn record(app: &App, c: &mut Connection, a: &V) -> Result<()> {
    let cfg = config(app)?;
    let mut key = s(&cfg["secret"]).to_owned();
    if key.is_empty() {
        let name = ".zstack-cache/inbox.key";
        safe(&app.root, name)?;
        let path = app.root.join(name);
        key = db::read(&path)?;
        if key.is_empty() {
            key = format!("{}{}", Uuid::new_v4(), Uuid::new_v4());
            save(&path, &key)?;
        }
    }
    let mut signed = a.clone();
    signed["signature"] = json!(sign(&key, &a.to_string()));
    // Keep the inode stable for tail and external append-only status writers.
    // The fsynced log is authoritative if the SQLite projection is interrupted.
    safe(&app.root, INBOX)?;
    let path = app.root.join(INBOX);
    fs::create_dir_all(path.parent().unwrap())?;
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true).read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    use std::io::{Read, Seek, SeekFrom};
    let mut line = format!("{signed}\n");
    if file.metadata()?.len() > 0 {
        let mut last = [0];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            line.insert(0, '\n');
        }
    }
    file.write_all(line.as_bytes())?;
    file.sync_data()?;
    refresh_inbox(app, c)?;
    app.notify();
    Ok(())
}
pub fn refresh_inbox(app: &App, c: &mut Connection) -> Result<()> {
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    db::inbox(&tx, &app.root)?;
    tx.commit()?;
    Ok(())
}

pub fn controls(t: &V) -> Vec<(&'static str, &'static str)> {
    let mut actions = vec![("check_status", "Trigger Status Check")];
    if matches!(
        s(&t["phase"]),
        "in_review" | "reviewing" | "fixing" | "needs_human" | "ready_to_merge"
    ) && !crate::urls(t).is_empty()
    {
        actions.push(("review_pr", "Request Re-Review"));
        if matches!(
            s(&t["phase"]),
            "ready_to_merge" | "needs_human" | "reviewing" | "in_review"
        ) && !s(&t["pull_request"]["head_sha"]).is_empty()
        {
            actions.push(("approve_merge", "Approve & Merge"));
        }
    }
    if matches!(
        s(&t["phase"]),
        "completed" | "closed" | "merged_pending_release"
    ) {
        actions.push(("ready_to_archive", "Mark Ready to Archive"));
    }
    actions
}

// Dashboard actions without a drawer binding (including an external PR).
// Build both the instruction and the persisted fields here, never from a
// client-supplied copy_command, source, status or delivery record.
fn dashboard_action(a: &mut V, id: &str) -> Result<String> {
    let task = s(&a["task_id"]);
    ensure!(a["task_id"].is_null() || valid(task), "invalid task");
    let trimmed = |key: &str, limit| s(&a[key]).trim().chars().take(limit).collect::<String>();
    let title = trimmed("title", 200);
    let note = trimmed("note", 1000);
    let url = trimmed("pr_url", 300);
    let number = a["pr_number"]
        .as_u64()
        .or_else(|| s(&a["pr_number"]).parse().ok());
    let project = a["project_slug"]
        .as_str()
        .filter(|p| !p.is_empty())
        .unwrap_or("example");
    let priority = a["priority"].as_str().unwrap_or("P1");
    let mode = a["mode"].as_str().unwrap_or("implement");
    let investigate = mode == "investigate";
    let suffix = if note.is_empty() {
        String::new()
    } else {
        format!(" — {note}")
    };
    let task_label = if task.is_empty() {
        String::new()
    } else {
        format!("（task_id={task}）")
    };
    let message = match s(&a["kind"]) {
        "new_task" => {
            format!("新建任务{task_label}（{project} / {priority} / {mode}）：{title}{suffix}")
        }
        "start_backlog" => {
            let label = if investigate {
                "先做只读调研"
            } else {
                "立项开工"
            };
            format!("从 Backlog {label}{task_label}：{title}（{project}）{suffix}")
        }
        "triage_bug" => {
            let label = if investigate {
                "派只读排查 (Investigator)"
            } else {
                "派修 Bug (Implementer → Reviewer)"
            };
            let severity = a["severity"].as_str().unwrap_or(priority);
            let task = if task.is_empty() { "-" } else { task };
            format!("Bug {label}（task_id={task} / {project} / {severity}）：{title}{suffix}")
        }
        "thread_steer" => format!("针对任务 {task} 的指令：{note}"),
        "review_pr" => {
            let target = if url.is_empty() {
                format!("#{}", number.context("missing PR")?)
            } else {
                url.clone()
            };
            format!("复审 PR {target}{}", annotation(&note))
        }
        "decision" => {
            let pr = number.map(|n| format!("PR #{n}")).unwrap_or_else(|| {
                if url.is_empty() {
                    task.to_owned()
                } else {
                    url.clone()
                }
            });
            let extra = annotation(&note);
            match s(&a["decision"]) {
                "approve_pr" => format!("请核对最新复审对应的 PR head，并提交 Approve {pr}{extra}"),
                "request_changes" => format!("按最新复审意见在 {pr} 提交 Request Changes{extra}"),
                "continue_round" => {
                    format!("授权 {task} 继续推进当前待办，并保留后续审批关卡{extra}")
                }
                "custom" => format!("{task}: {note}"),
                _ => anyhow::bail!("invalid decision"),
            }
        }
        _ => anyhow::bail!("invalid action"),
    };
    let text = |v: String| (!v.is_empty()).then_some(v);
    *a = json!({"kind":a["kind"],"task_id":a["task_id"],"project_slug":project,
        "priority":priority,"severity":a["severity"],"mode":a["mode"],"title":text(title),
        "pr_url":text(url),"pr_number":number,"decision":a["decision"],"note":text(note)});
    Ok(format!("[看板动作 {id}] {message}"))
}

fn annotation(note: &str) -> String {
    if note.is_empty() {
        String::new()
    } else {
        format!("（备注：{note}）")
    }
}

fn instruction(c: &Connection, root: &Path, a: &mut V, id: &str) -> Result<String> {
    if matches!(
        s(&a["kind"]),
        "new_task" | "start_backlog" | "triage_bug" | "thread_steer" | "decision"
    ) || (a["kind"] == "review_pr" && a["task_id"].is_null())
    {
        return dashboard_action(a, id);
    }
    let task = s(&a["task_id"]).to_owned();
    ensure!(valid(&task), "invalid task");
    let path = format!("tasks/active/{task}/state.json");
    safe(root, &path)?;
    let t: V = serde_json::from_str(&db::read(&root.join(path))?)?;
    ensure!(
        t == db::state(c, &task)? && t["task_id"] == task && t["markdown_only"] != true,
        "task changed, sync first"
    );
    ensure!(
        controls(&t).iter().any(|(k, _)| *k == a["kind"]),
        "action unavailable for this phase"
    );
    a["project_slug"] = t["project_slug"].clone();
    let message = match s(&a["kind"]) {
        "check_status" => format!(
            "核对任务 {task}：用 t3_thread_read 核实当前绑定线程的真实状态，再用 zstack append-event 写入 heartbeat，记录核对结果。"
        ),
        "review_pr" => {
            a["pr_url"] = json!(crate::urls(&t)[0]);
            format!("复审 PR {}{}", s(&a["pr_url"]), annotation(s(&a["note"])))
        }
        "approve_merge" => {
            let sha = s(&t["pull_request"]["head_sha"]);
            ensure!(
                sha.len() == 40
                    && sha.bytes().all(|b| b.is_ascii_hexdigit())
                    && a["head_sha"] == sha
                    && a["pr_url"] == t["pull_request"]["url"]
                    && !s(&a["pr_url"]).is_empty(),
                "PR or pinned SHA changed"
            );
            let mut check = t.clone();
            crate::pr::enrich(c, std::slice::from_mut(&mut check))?;
            ensure!(
                !db::list(&check["snapshots"])
                    .iter()
                    .any(|p| p["drift"] == true || crate::pr::conflict(p)),
                "PR has conflict or SHA drift"
            );
            a["kind"] = json!("decision");
            a["decision"] = json!("approve_merge");
            a["note"] = json!(format!(
                "仅限 {} @ {sha}。先核对远端 head、CI、复审与 merge-gate，任何不一致即停止。未授权发布。",
                s(&a["pr_url"])
            ));
            format!("批准合并 {task}（备注：{}）", s(&a["note"]))
        }
        "ready_to_archive" => {
            a["kind"] = json!("decision");
            a["decision"] = json!("custom");
            a["note"] = json!("请核实交付与待回复项，标记可归档。");
            format!("{task}: {}", s(&a["note"]))
        }
        _ => anyhow::bail!("invalid action"),
    };
    let mut fields = json!({
        "kind":a["kind"],"task_id":task,"project_slug":t["project_slug"],
        "priority":t["priority"].as_str().unwrap_or("P1"),"severity":null,"mode":null,"title":null,
        "pr_url":a["pr_url"].as_str().filter(|url|!url.is_empty()),"pr_number":null,
        "decision":a["decision"],"note":a["note"]
    });
    if a["decision"] == "approve_merge" {
        fields["head_sha"] = a["head_sha"].clone();
    }
    *a = fields;
    Ok(format!("[看板动作 {id}] {message}"))
}
// A manual resend is another approval request. Recheck its original pin
// against the current task and snapshots, just as for the first submission.
pub fn validate_retry(app: &App, row: &V) -> Result<()> {
    if row["decision"] == "approve_merge" {
        let _lock = app.lock()?;
        let mut approval = row.clone();
        approval["kind"] = json!("approve_merge");
        instruction(&app.conn(), &app.root, &mut approval, s(&row["id"]))?;
    }
    Ok(())
}

fn action_id() -> String {
    let mut time = chrono::Utc::now().timestamp_millis();
    let mut digits = Vec::new();
    while time > 0 {
        digits.push(char::from_digit((time % 36) as u32, 36).unwrap());
        time /= 36;
    }
    format!(
        "act-{}-{:04x}",
        digits.into_iter().rev().collect::<String>(),
        Uuid::new_v4().as_u128() as u16
    )
}

pub fn enqueue(app: &App, mut a: V, quiet: bool) -> Result<Option<V>> {
    ensure!(app.write, "read-only");
    let _lock = app.lock()?;
    let mut c = app.conn();
    refresh_inbox(app, &mut c)?;
    if let Some(key) = a["event_key"].as_str()
        && c.prepare_cached("SELECT 1 FROM inbox_actions WHERE json_extract(data,'$.event_key')=?")?
            .exists([key])?
    {
        return Ok(None);
    }
    let id = loop {
        let id = action_id();
        if !c
            .prepare_cached("SELECT 1 FROM inbox_actions WHERE id=?")?
            .exists([&id])?
        {
            break id;
        }
    };
    let cmd = if a["source"] != "github-poller" {
        let key = a["event_key"].clone();
        let cmd = instruction(&c, &app.root, &mut a, &id)?;
        if key.is_string() {
            a["event_key"] = key;
        }
        cmd
    } else {
        let mut details = s(&a["pr_url"]).to_owned();
        if let Some(sha) = a["head_sha"].as_str() {
            details.push_str(&format!(" @ {sha}"));
        }
        if let Some(n) = a["comment_id"].as_u64() {
            details.push_str(&format!(" · {} #{n}", s(&a["comment_type"])));
        }
        format!(
            "[GitHub 自动事件 {id}] {} {details}。按 SOP 核对远端状态及 inbox。此事件仅用于复审或整理待办，不代表用户批准写入、合并或发布。",
            s(&a["kind"])
        )
    };
    let mut row = json!({"id":id,"ts":now()});
    row.as_object_mut()
        .unwrap()
        .extend(a.as_object().unwrap().clone());
    row["delivery"] = json!(if quiet { "quiet-sync" } else { "queued" });
    if quiet {
        row["status"] = json!("completed");
    }
    row["delivery_error"] = V::Null;
    row["delivery_attempts"] = json!(0);
    row["next_retry_at"] = V::Null;
    row["copy_command"] = json!(cmd);
    record(app, &mut c, &row)?;
    Ok(Some(row))
}
pub fn sign(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    format!("sha256={:x}", mac.finalize().into_bytes())
}
pub fn config(app: &App) -> Result<V> {
    safe(&app.root, ".zstack-cache/webhook.json")?;
    let path = app.root.join(".zstack-cache/webhook.json");
    let mut cfg = if path.try_exists()? {
        // Follow the dashboard's local-inbox fallback on a malformed config.
        let Ok(value @ V::Object(_)) = serde_json::from_str(&db::read(&path)?) else {
            return Ok(json!({}));
        };
        value
    } else {
        json!({})
    };
    for (env, key) in [
        ("ZSTACK_WEBHOOK_URL", "webhook_url"),
        ("ZSTACK_WEBHOOK_SECRET", "secret"),
    ] {
        if cfg[key].is_null()
            && let Ok(val) = std::env::var(env)
        {
            cfg[key] = json!(val)
        }
    }
    Ok(cfg)
}
