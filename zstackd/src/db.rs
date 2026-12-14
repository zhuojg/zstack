use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

pub fn s(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
pub fn list(v: &V) -> &[V] {
    v.as_array().map_or(&[], Vec::as_slice)
}
pub fn urls(v: &V) -> Vec<&str> {
    let mut u: Vec<_> = list(&v["pull_requests"])
        .iter()
        .filter_map(V::as_str)
        .collect();
    if u.is_empty()
        && let Some(x) = v["pull_request"]["url"].as_str()
    {
        u.push(x)
    }
    u
}
pub fn open(root: &Path, path: &Path) -> Result<Connection> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        ensure!(!path.is_symlink(), "refusing symlinked database");
        if !path.exists() {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
        }
    }
    let c = Connection::open(path)?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.execute_batch(include_str!("schema.sql"))?;
    let name = root.canonicalize()?.display().to_string();
    c.execute("INSERT OR IGNORE INTO meta VALUES('root',?)", [&name])?;
    ensure!(
        c.query_row("SELECT value FROM meta WHERE key='root'", [], |r| r
            .get::<_, String>(0))?
            == name,
        "database belongs to another root"
    );
    Ok(c)
}
fn files(path: &Path) -> Result<Vec<PathBuf>> {
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for e in fs::read_dir(path)? {
        let e = e?;
        if !e.file_type()?.is_symlink() {
            out.push(e.path())
        }
    }
    out.sort();
    Ok(out)
}
pub fn read(path: &Path) -> Result<String> {
    if !path.try_exists()? {
        return Ok(String::new());
    }
    ensure!(!path.is_symlink(), "symlink refused");
    fs::read_to_string(path).with_context(|| path.display().to_string())
}
fn projects(c: &Connection, root: &Path) -> Result<()> {
    c.execute("DELETE FROM projects", [])?;
    for dir in files(&root.join("projects"))? {
        let slug = dir.file_name().unwrap().to_string_lossy();
        let path = dir.join("project.yaml");
        if slug.starts_with('_') || !path.is_file() {
            continue;
        }
        let raw = read(&path)?;
        let mut policy = "human_approval_required";
        let mut repo = "";
        let mut depth = None;
        for line in raw.lines() {
            let l = line.split('#').next().unwrap().trim_end();
            if l.is_empty() {
                continue;
            }
            let n = l.len() - l.trim_start().len();
            if depth.is_some_and(|x| n <= x) {
                depth = None
            }
            if let Some((k, v)) = l.trim().split_once(':') {
                let val = v.trim().trim_matches(['"', '\'']);
                match k {
                    "merge" => depth = Some(n),
                    "policy" if depth.is_some() => policy = val,
                    "canonical" => repo = val,
                    _ => {}
                }
            }
        }
        c.execute(
            "INSERT INTO projects VALUES(?,?,?)",
            params![slug.as_ref(), policy, repo],
        )?;
    }
    Ok(())
}
fn insert(c: &Connection, t: &V, arch: bool, stamp: &str) -> Result<()> {
    let id = s(&t["task_id"]);
    ensure!(!id.is_empty(), "missing task_id");
    c.execute("DELETE FROM tasks WHERE task_id=?", [id])?;
    c.execute(
        "INSERT INTO tasks VALUES(?,?,?,?,?,?,?,?,?,?)",
        params![
            id,
            s(&t["title"]),
            s(&t["project_slug"]),
            s(&t["phase"]),
            s(&t["next_step"]),
            urls(t).join(" "),
            arch,
            s(&t["updated_at"]),
            t.to_string(),
            stamp
        ],
    )?;
    Ok(())
}
fn json_lines(raw: &str) -> impl Iterator<Item = serde_json::Result<V>> + '_ {
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
}
fn task(
    c: &Connection,
    root: &Path,
    dir: &Path,
    arch: bool,
    seen: &mut HashSet<String>,
    fingerprint: &str,
) -> Result<()> {
    let source = dir.to_str().context("invalid task path")?;
    if !fingerprint.is_empty()
        && let Some(id) = c
            .prepare_cached("SELECT task_id FROM task_sources WHERE path=? AND fingerprint=?")?
            .query_row([source, fingerprint], |r| r.get::<_, String>(0))
            .optional()?
    {
        ensure!(seen.insert(id.clone()), "duplicate task {id}");
        return Ok(());
    }
    let path = dir.join("state.json");
    if !path.is_file() {
        return Ok(());
    }
    let state = read(&path)?;
    let t: V = serde_json::from_str(&state)?;
    let id = s(&t["task_id"]);
    ensure!(seen.insert(id.into()), "duplicate task {id}");
    let events = read(&dir.join("events.jsonl"))?;
    let mut hash = Sha256::new();
    hash.update(dir.as_os_str().as_encoded_bytes());
    hash.update(&state);
    hash.update(&events);
    let mut receipts = vec![];
    for file in files(&dir.join("receipts"))? {
        if file.extension().is_some_and(|e| e == "json") {
            let data = read(&file)?;
            let name = file.strip_prefix(root)?.display().to_string();
            hash.update(&name);
            hash.update(&data);
            let modified = chrono::DateTime::<chrono::Utc>::from(file.metadata()?.modified()?)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            hash.update(&modified);
            receipts.push((name, data, modified));
        }
    }
    let stamp = format!("{:x}", hash.finalize());
    if !c
        .prepare_cached("SELECT 1 FROM tasks WHERE task_id=? AND stamp=?")?
        .exists([id, &stamp])?
    {
        insert(c, &t, arch, &stamp)?;
        let mut stmt = c.prepare_cached("INSERT INTO task_events VALUES(?,?)")?;
        for event in json_lines(&events) {
            stmt.execute([id, &event?.to_string()])?;
        }
        for (name, data, modified) in receipts {
            serde_json::from_str::<V>(&data).context("invalid receipt")?;
            c.execute(
                "INSERT INTO task_receipts VALUES(?,?,?,?)",
                params![id, name, data, modified],
            )?;
        }
    } else if fingerprint.is_empty() {
        // A forced content check matched. Keep the last incremental fingerprint.
        return Ok(());
    }
    c.execute(
        "INSERT OR REPLACE INTO task_sources VALUES(?,?,?)",
        [source, id, fingerprint],
    )?;
    Ok(())
}
fn backlog(c: &Connection, root: &Path, seen: &mut HashSet<String>) -> Result<()> {
    for line in read(&root.join("tasks/BACKLOG.md"))?.lines() {
        let Some(r) = line.strip_prefix("| [`") else {
            continue;
        };
        let Some((id, _)) = r.split_once("`]") else {
            continue;
        };
        let cols: Vec<_> = line
            .split('|')
            .map(|v| v.trim().trim_matches('`'))
            .collect();
        if cols.len() < 6 || !seen.insert(id.into()) {
            continue;
        }
        let t = json!({"task_id":id,"project_slug":cols[2],"priority":cols[3],"title":cols[4],"next_step":cols[5],"phase":"backlog","markdown_only":true});
        if !c
            .prepare_cached("SELECT 1 FROM tasks WHERE task_id=? AND stamp='md' AND state=?")?
            .exists([id, &t.to_string()])?
        {
            insert(c, &t, false, "md")?;
        }
    }
    Ok(())
}
pub fn inbox(c: &Connection, root: &Path) -> Result<()> {
    let raw = read(&root.join(".zstack-cache/inbox.jsonl"))?;
    let stamp = format!("{:x}", Sha256::digest(&raw));
    if c.prepare_cached("SELECT 1 FROM meta WHERE key='inbox' AND value=?")?
        .exists([&stamp])?
    {
        return Ok(());
    }
    // Node appends partial status changes. JSON merge-patch would delete explicit
    // nulls (notably next_retry_at) and recursively merge nested objects.
    let mut actions = std::collections::BTreeMap::<String, V>::new();
    for (index, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<V>(line) else {
            eprintln!("inbox.jsonl:{}: skipping malformed JSON", index + 1);
            continue;
        };
        let Some(id) = row["id"].as_str().filter(|id| !id.trim().is_empty()) else {
            eprintln!("inbox.jsonl:{}: skipping missing or invalid id", index + 1);
            continue;
        };
        let entry = actions.entry(id.to_owned()).or_insert_with(|| json!({}));
        entry
            .as_object_mut()
            .unwrap()
            .extend(row.as_object().unwrap().clone());
    }
    c.execute("DELETE FROM inbox_actions", [])?;
    let mut q = c.prepare("INSERT INTO inbox_actions VALUES(?,?)")?;
    for (id, row) in actions {
        q.execute([id, row.to_string()])?;
    }
    c.execute("INSERT OR REPLACE INTO meta VALUES('inbox',?)", [stamp])?;
    Ok(())
}
fn directories(root: &Path) -> Result<Vec<(PathBuf, bool)>> {
    let mut dirs = files(&root.join("tasks/active"))?
        .into_iter()
        .filter(|p| p.is_dir())
        .map(|p| (p, false))
        .collect::<Vec<_>>();
    let mut stack = vec![root.join("tasks/archive")];
    while let Some(parent) = stack.pop() {
        for dir in files(&parent)? {
            if !dir.is_dir() {
                continue;
            }
            if dir.join("state.json").try_exists()? {
                dirs.push((dir, true))
            } else {
                stack.push(dir)
            }
        }
    }
    Ok(dirs)
}

fn metadata(hash: &mut Sha256, path: &Path) -> Result<()> {
    hash.update(path.as_os_str().as_encoded_bytes());
    if path.try_exists()? {
        let m = path.metadata()?;
        hash.update(m.len().to_le_bytes());
        hash.update(
            m.modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
    }
    Ok(())
}

// Commit the scan cursor with the projection. Failed reads are retried on the next tick.
pub fn incremental(app: &crate::App) -> Result<bool> {
    let _lock = app.lock()?;
    let root = &app.root;
    let mut hash = Sha256::new();
    let mut entries = vec![];
    for (dir, arch) in directories(root)? {
        let mut local = Sha256::new();
        for file in ["state.json", "events.jsonl"] {
            metadata(&mut local, &dir.join(file))?
        }
        for p in files(&dir.join("receipts"))? {
            if p.extension().is_some_and(|e| e == "json") {
                metadata(&mut local, &p)?
            }
        }
        let stamp = format!("{:x}", local.finalize());
        hash.update(&stamp);
        entries.push((dir, arch, stamp));
    }
    for p in files(&root.join("projects"))? {
        if p.is_dir() {
            metadata(&mut hash, &p.join("project.yaml"))?
        }
    }
    for name in ["tasks/BACKLOG.md", ".zstack-cache/inbox.jsonl"] {
        metadata(&mut hash, &root.join(name))?
    }
    let cursor = format!("{:x}", hash.finalize());
    let mut c = app.conn();
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        !root.join(".zstack-cache/zstackd-undo.json").try_exists()?,
        "pending recovery"
    );
    if tx
        .prepare_cached("SELECT 1 FROM meta WHERE key='scan' AND value=?")?
        .exists([&cursor])?
    {
        return Ok(false);
    }
    projects(&tx, root)?;
    let mut seen = HashSet::new();
    for (dir, arch, stamp) in entries {
        task(&tx, root, &dir, arch, &mut seen, &stamp)?
    }
    finish(&tx, root, &mut seen)?;
    tx.execute("INSERT OR REPLACE INTO meta VALUES('scan',?)", [cursor])?;
    tx.commit()?;
    Ok(true)
}

pub fn import(c: &Connection, root: &Path) -> Result<()> {
    c.execute("DELETE FROM meta WHERE key='scan'", [])?;
    projects(c, root)?;
    let mut seen = HashSet::new();
    for (dir, arch) in directories(root)? {
        task(c, root, &dir, arch, &mut seen, "")?
    }
    finish(c, root, &mut seen)
}
fn finish(c: &Connection, root: &Path, seen: &mut HashSet<String>) -> Result<()> {
    backlog(c, root, seen)?;
    for id in strings(c, "SELECT task_id FROM tasks", [])? {
        if !seen.contains(&id) {
            c.execute("DELETE FROM tasks WHERE task_id=?", [id])?;
        }
    }
    inbox(c, root)
}
pub fn sync(c: &mut Connection, root: &Path) -> Result<()> {
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        !root.join(".zstack-cache/zstackd-undo.json").try_exists()?,
        "unfinished projection, restart original writer for recovery"
    );
    import(&tx, root)?;
    tx.commit()?;
    Ok(())
}
pub fn strings(c: &Connection, sql: &str, args: impl rusqlite::Params) -> Result<Vec<String>> {
    Ok(c.prepare(sql)?
        .query_map(args, |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
pub fn values(c: &Connection, sql: &str, args: impl rusqlite::Params) -> Result<Vec<V>> {
    strings(c, sql, args)?
        .into_iter()
        .map(|x| Ok(serde_json::from_str(&x)?))
        .collect()
}
pub fn state(c: &Connection, id: &str) -> Result<V> {
    let data: String = c
        .query_row("SELECT state FROM tasks WHERE task_id=?", [id], |r| {
            r.get(0)
        })
        .optional()?
        .context("unknown task")?;
    Ok(serde_json::from_str(&data)?)
}
pub fn search(c: &Connection, q: &str, project: &str, archive: bool) -> Result<Vec<V>> {
    let expr = q
        .split_whitespace()
        .take(12)
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");
    values(
        c,
        "SELECT json_set(state,'$.in_archive',archived) FROM tasks WHERE (?1 OR NOT archived) AND (?2='' OR project_slug=?2) AND (?3='' OR task_id IN (SELECT task_id FROM tasks_fts WHERE tasks_fts MATCH ?3)) ORDER BY archived,updated DESC,task_id",
        params![archive, project, expr],
    )
}
