use crate::{
    App, PHASES, V, board, db, now,
    ops::{active, receipt_errors},
    s, schema, write,
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use serde_json::json;
use std::{fs, io, path::PathBuf};

fn persist(
    app: &App,
    mut t: V,
    mut event: V,
    receipt: Option<(String, String)>,
    archive: Option<&str>,
) -> Result<()> {
    let ts = now();
    event["ts"] = json!(ts);
    t["updated_at"] = json!(ts);
    if archive.is_some() {
        t["archived_at"] = json!(ts)
    }
    let id = s(&t["task_id"]).to_string();
    let dir = format!("tasks/active/{id}");
    let log = format!("{dir}/events.jsonl");
    let mut files = vec![
        (format!("{dir}/state.json"), format!("{t:#}\n")),
        (log.clone(), write::append(&app.root, &log, &event)?),
    ];
    files.extend(receipt);
    let mut c = app.conn();
    if event["type"] != "idempotency_key_issued" {
        let mut rows = board::rows(&c)?;
        rows.retain(|r| r["task_id"] != id);
        let archived = if archive.is_some() {
            Some(t)
        } else {
            rows.insert(0, t);
            None
        };
        files.extend(board::render_with_archive(&c, rows, archived)?.0);
    }
    write::commit(
        &mut c,
        &app.root,
        files,
        None,
        archive.map(|dest| (id.as_str(), dest)),
    )
}

pub fn issue(app: &App, id: &str, step: &str, key: &str) -> Result<V> {
    ensure!(!step.is_empty() && !key.is_empty(), "missing step or key");
    let mut t = active(app, id)?;
    let lookup = format!("{step}:{key}");
    let keys = t["idempotency_keys"]
        .as_object_mut()
        .context("missing idempotency_keys")?;
    if let Some(value) = keys.get(&lookup) {
        return Ok(json!({"client_request_id":value,"reused":true}));
    }
    let request = format!("{id}:{lookup}:1");
    keys.insert(lookup.clone(), json!(request));
    persist(
        app,
        t,
        json!({"type":"idempotency_key_issued","lookup_key":lookup,"client_request_id":request}),
        None,
        None,
    )?;
    Ok(json!({"client_request_id":request,"reused":false}))
}

pub fn archive(app: &App, id: &str, reason: &str) -> Result<V> {
    let mut t = active(app, id)?;
    let reason = if reason.is_empty() {
        "completed"
    } else {
        reason
    };
    t["phase"] = json!("archived");
    t["archive_reason"] = json!(reason);
    let base = format!("tasks/archive/{}/{id}", chrono::Utc::now().format("%Y-%m"));
    let mut dest = base.clone();
    let mut suffix = 2;
    while app.root.join(&dest).try_exists()? {
        dest = format!("{base}-{suffix}");
        suffix += 1
    }
    persist(
        app,
        t,
        json!({"type":"task_archived","reason":reason}),
        None,
        Some(&dest),
    )?;
    Ok(json!({"ok":true,"task_id":id,"archived_to":dest}))
}

#[derive(Args, serde::Serialize)]
pub struct Info {
    #[arg(long)]
    pub provider: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub note: Option<String>,
}
impl Info {
    fn bind(&self, t: &mut V, role: &str, thread: &str) -> Result<(V, bool)> {
        ensure!(!thread.is_empty(), "missing thread id");
        if !t["threads"].is_object() {
            t["threads"] =
                json!({"implementer":null,"reviewers":[],"investigators":[],"merger":null})
        }
        let threads = &mut t["threads"];
        let record = match role {
            "implementer" | "merger" => &mut threads[role],
            "reviewer" | "investigator" => {
                let arr = &mut threads[format!("{role}s")];
                if !arr.is_array() {
                    *arr = json!([])
                }
                let list = arr.as_array_mut().unwrap();
                let index = list
                    .iter()
                    .position(|x| x["thread_id"] == thread)
                    .unwrap_or_else(|| {
                        list.push(V::Null);
                        list.len() - 1
                    });
                &mut list[index]
            }
            _ => anyhow::bail!("invalid role"),
        };
        let existing = record["thread_id"] == thread;
        if !existing {
            *record = json!({"thread_id":thread})
        }
        if record["callback_expected"] == false {
            record.as_object_mut().unwrap().remove("callback_expected");
        }
        for (k, v) in serde_json::to_value(self)?.as_object().unwrap() {
            if !v.is_null() {
                record[k] = v.clone()
            }
        }
        record["bound_at"] = json!(now());
        Ok((record.clone(), existing))
    }
}
pub fn bind(app: &App, id: &str, role: &str, thread: &str, info: Info) -> Result<V> {
    let mut t = active(app, id)?;
    let (record, existing) = info.bind(&mut t, role, thread)?;
    let mut event = serde_json::to_value(info)?;
    event.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    event["type"] = json!("thread_bound");
    event["role"] = json!(role);
    event["thread_id"] = json!(thread);
    persist(app, t, event, None, None)?;
    Ok(
        json!({"ok":true,"task_id":id,"role":role,"thread_id":thread,"updated_existing":existing,"record":record}),
    )
}

#[derive(Args)]
pub struct Ingest {
    task_id: String,
    step: String,
    #[arg(long)]
    from_file: Option<PathBuf>,
    #[arg(long)]
    head_sha: Option<String>,
    #[arg(long)]
    pr_url: Option<String>,
    #[arg(long)]
    phase: Option<String>,
    #[arg(long)]
    next_step: Option<String>,
    #[arg(long)]
    bind_role: Option<String>,
    #[arg(long)]
    thread_id: Option<String>,
    #[arg(long)]
    reviewer_thread_id: Option<String>,
    #[arg(long)]
    role: Option<String>,
    #[command(flatten)]
    info: Info,
}

impl Ingest {
    pub fn run(self, app: &App) -> Result<V> {
        let id = &self.task_id;
        let step = &self.step;
        ensure!(
            (1..=120).contains(&step.len())
                && !step.starts_with('.')
                && step
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)),
            "invalid step"
        );
        ensure!(
            self.bind_role.is_some() == self.thread_id.is_some()
                && (self.bind_role.is_some()
                    || (self.info.provider.is_none()
                        && self.info.model.is_none()
                        && self.info.note.is_none())),
            "binding requires role and thread"
        );
        ensure!(
            self.phase.as_deref().is_none_or(|p| PHASES.contains(&p)),
            "invalid phase"
        );
        let input: V = match self.from_file {
            Some(file) => serde_json::from_reader(fs::File::open(file)?)?,
            None => serde_json::from_reader(io::stdin().lock())?,
        };
        let _lock = app.sync_locked()?;
        let mut t = active(app, id)?;
        let raw = input
            .get("output")
            .filter(|x| !x.is_null())
            .or_else(|| {
                input
                    .pointer("/structuredContent/output")
                    .filter(|x| !x.is_null())
            })
            .unwrap_or(&input);
        let r = if let Some(text) = raw.as_str() {
            serde_json::from_str(text)?
        } else {
            raw.clone()
        };
        schema::validate(&r, &schema::RECEIPT, "receipt")?;
        ensure!(r["step_id"] == *step, "step mismatch");
        let review = r["role"] == "reviewer";
        let pin = self.head_sha.as_deref().or_else(|| {
            if review {
                t["pull_request"]["head_sha"].as_str()
            } else {
                None
            }
        });
        ensure!(
            !review
                || pin.is_some_and(|p| p.len() == 40 && p.bytes().all(|b| b.is_ascii_hexdigit())),
            "reviewer requires pinned SHA"
        );
        let errors = receipt_errors(&r, id, pin, self.role.as_deref());
        if !errors.is_empty() {
            return Ok(json!({"ok":false,"errors":errors}));
        }
        let path = format!("tasks/active/{id}/receipts/{step}.json");
        write::safe(&app.root, &path)?;
        let dest = app.root.join(&path);
        if dest.try_exists()? {
            ensure!(
                serde_json::from_str::<V>(&db::read(&dest)?)? == r,
                "different receipt for same step"
            );
            let seen = app
                .conn()
                .prepare(
                    "SELECT 1 FROM task_events WHERE task_id=?
                 AND json_extract(data,'$.type')='receipt_ingested'
                 AND json_extract(data,'$.receipt_path')=?",
                )?
                .exists([id, &path])?;
            if seen {
                board::rebuild(app)?;
                return Ok(json!({"ok":true,"receipt_path":path,"already_ingested":true}));
            }
        }
        let head = &r["git_evidence"]["head_sha"];
        let old = t["pull_request"]["url"].clone();
        let original = t["threads"]["implementer"]["thread_id"].clone();
        let url = self
            .pr_url
            .as_deref()
            .or_else(|| old.as_str())
            .or_else(|| r["git_evidence"]["pr_url"].as_str())
            .filter(|u| !u.is_empty());
        let update = review || self.head_sha.is_some() || self.pr_url.is_some();
        ensure!(
            t["gates"].is_object() || t["gates"].is_null(),
            "invalid gates"
        );
        if t["gates"].is_null() {
            t["gates"] = json!({})
        }
        if update {
            let url = url.context("missing PR URL")?;
            ensure!(
                r["git_evidence"]["pr_url"].is_null() || r["git_evidence"]["pr_url"] == url,
                "receipt PR mismatch"
            );
            ensure!(
                t["pull_request"].is_object() || t["pull_request"].is_null(),
                "invalid PR"
            );
            t["pull_request"]["url"] = json!(url);
            t["pull_request"]["head_sha"] = head.clone();
            let mut prs = db::list(&t["pull_requests"]).to_vec();
            if !prs.contains(&json!(url)) {
                prs.push(json!(url))
            }
            t["pull_requests"] = V::Array(prs);
            if let Some(gate) = t["gates"].get_mut("independent_review_pass")
                && gate.is_object()
                && (old != url || gate["verified_head_sha"] != *head)
            {
                gate["satisfied"] = json!(false)
            }
        }
        if let (Some(role), Some(thread)) = (&self.bind_role, &self.thread_id) {
            self.info.bind(&mut t, role, thread)?;
        }
        if review {
            let implementer = t["threads"]["implementer"]["thread_id"].clone();
            let reviewers = t["threads"]["reviewers"]
                .as_array_mut()
                .context("missing reviewers")?;
            let reviewer = self
                .reviewer_thread_id
                .or_else(|| {
                    self.thread_id
                        .clone()
                        .filter(|_| self.bind_role.as_deref() == Some("reviewer"))
                })
                .or_else(|| {
                    (reviewers.len() == 1).then(|| s(&reviewers[0]["thread_id"]).to_owned())
                })
                .context("identify reviewer")?;
            ensure!(
                !reviewer.is_empty() && original != reviewer && implementer != reviewer,
                "reviewer must be independent"
            );
            let record = reviewers
                .iter_mut()
                .find(|x| x["thread_id"] == reviewer)
                .context("unbound reviewer")?;
            record["callback_expected"] = json!(false);
            t["gates"]["independent_review_pass"] = json!({"satisfied":r["status"]=="pass","verified_head_sha":head,"reviewer_thread_id":reviewer,"receipt_path":path});
        }
        if let Some(p) = self.phase {
            t["phase"] = json!(p)
        }
        if let Some(n) = self.next_step {
            t["next_step"] = json!(n)
        }
        let mut event = json!({"type":"receipt_ingested","step_id":step,"role":r["role"],"status":r["status"],"head_sha":head,"phase":t["phase"],"receipt_path":path});
        if let Some(thread) = self.thread_id {
            event["bound_thread_id"] = json!(thread)
        }
        persist(
            app,
            t,
            event,
            Some((path.clone(), format!("{r:#}\n"))),
            None,
        )?;
        Ok(json!({"ok":true,"receipt_path":path,"head_sha":head,"status":r["status"]}))
    }
}

pub fn waive(app: &App, id: &str, finding: &str, reason: &str, approved: &str) -> Result<V> {
    ensure!(
        !finding.is_empty() && !reason.trim().is_empty(),
        "missing finding or reason"
    );
    let mut t = active(app, id)?;
    let head = t["pull_request"]["head_sha"].clone();
    let gate = &t["gates"]["independent_review_pass"];
    ensure!(
        !s(&head).is_empty() && gate["verified_head_sha"] == head,
        "missing or stale review"
    );
    let path = s(&gate["receipt_path"]).trim_start_matches("./");
    let receipts = db::values(
        &app.conn(),
        "SELECT data FROM task_receipts WHERE task_id=? AND path=?",
        [id, path],
    )?;
    let r = receipts.first().context("missing review receipt")?;
    ensure!(
        r["role"] == "reviewer" && r["git_evidence"]["head_sha"] == head && r["task_id"] == id,
        "mismatched review"
    );
    let findings = db::list(&r["findings"]);
    let disposition = matches!(s(&r["status"]), "changes_requested" | "needs_human");
    ensure!(
        findings.iter().any(|f| f["id"] == finding) || (findings.is_empty() && disposition),
        "unknown finding"
    );
    let entry = json!({"finding_id":finding,"head_sha":head,"reason":reason,"approved_by":approved,"waived_at":now()});
    let waivers = &mut t["gates"]["review_waivers"];
    if waivers.is_null() {
        *waivers = json!([])
    }
    let list = waivers.as_array_mut().context("invalid review_waivers")?;
    if let Some(old) = list
        .iter_mut()
        .find(|w| w["head_sha"] == head && w["finding_id"] == finding)
    {
        *old = entry.clone()
    } else {
        list.push(entry.clone())
    }
    let remaining = findings
        .iter()
        .filter(|f| {
            crate::gate::blocking(f)
                && !list
                    .iter()
                    .any(|w| w["head_sha"] == head && w["finding_id"] == f["id"])
        })
        .count();
    if remaining == 0 && (disposition || r["status"] == "pass") {
        t["gates"]["independent_review_pass"]["satisfied"] = json!(true);
        t["phase"] = json!("ready_to_merge");
        t["next_step"] = json!(format!(
            "Finding/Disposition {finding} 已获批豁免，准备执行 merge-gate 并合并"
        ));
    }
    let result = json!({"ok":true,"waiver":entry,"remaining_open_blocking":remaining,"gate_satisfied":t["gates"]["independent_review_pass"]["satisfied"]});
    let mut event = entry;
    event["type"] = json!("finding_waived");
    persist(app, t, event, None, None)?;
    Ok(result)
}
