use crate::{App, V, board, db, now, s, urls, write};
use anyhow::{Result, ensure};
use clap::{Args, Subcommand};
use serde_json::json;
use std::{collections::HashSet, path::PathBuf};

#[derive(Subcommand)]
pub enum Command {
    Active {
        #[arg(long)]
        live: bool,
    },
    Board,
    Reindex,
    BindThread {
        task_id: String,
        role: String,
        thread_id: String,
        provider_pos: Option<String>,
        model_pos: Option<String>,
        note_pos: Option<String>,
        #[command(flatten)]
        info: crate::workflow::Info,
    },
    ArchiveTask {
        task_id: String,
        reason: Vec<String>,
    },
    NextRequestId {
        task_id: String,
        step: String,
        key: String,
    },
    IngestReceipt(Box<crate::workflow::Ingest>),
    WaiveFinding {
        task_id: String,
        finding_id: String,
        #[arg(long)]
        reason: String,
        #[arg(long, default_value = "user")]
        approved_by: String,
    },
    CheckSecrets {
        paths: Vec<PathBuf>,
    },
    CheckReceipt {
        task_id: String,
        receipt: PathBuf,
        #[arg(long)]
        pinned_sha: Option<String>,
        #[arg(long)]
        role: Option<String>,
    },
    InitTask {
        task_id: String,
        project_slug: String,
        #[arg(required=true,num_args=1..)]
        title: Vec<String>,
        #[arg(long, default_value = "intake")]
        phase: String,
        #[command(flatten)]
        opts: Options,
    },
    SetPhase {
        task_id: String,
        phase: String,
        #[command(flatten)]
        opts: Options,
    },
    AppendEvent {
        task_id: String,
        event_type: String,
        #[arg(default_value = "{}")]
        payload: String,
    },
}
#[derive(Args, serde::Serialize)]
pub struct Options {
    #[arg(long,value_parser=["P0","P1","P2"])]
    priority: Option<String>,
    #[arg(long,value_parser=["feature","bug","release","review"])]
    kind: Option<String>,
    #[arg(long,value_parser=["P0","P1","P2","P3"])]
    severity: Option<String>,
    #[arg(long,value_parser=["me","team"])]
    owner: Option<String>,
    #[arg(long,value_parser=["must","maybe","team"])]
    bucket: Option<String>,
    #[arg(long)]
    source: Option<String>,
    #[arg(long)]
    release_id: Option<String>,
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
    lease_minutes: Option<u32>,
    #[arg(long,num_args=0..=1,default_missing_value="true")]
    has_migration: Option<bool>,
    #[arg(long, value_delimiter = ',')]
    depends_on: Vec<String>,
    #[arg(long = "pr")]
    pull_requests: Vec<String>,
    #[arg(long, alias = "next")]
    next_step: Option<String>,
}
impl Options {
    fn payload(self, id: &str, phase: &str) -> Result<V> {
        let mut v = serde_json::to_value(self)?;
        v.as_object_mut()
            .unwrap()
            .retain(|_, v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()));
        v["task_id"] = json!(id);
        v["phase"] = json!(phase);
        Ok(v)
    }
}
pub fn fields(t: &mut V, v: &V, event: &mut V, create: bool) {
    for k in [
        "kind",
        "severity",
        "priority",
        "owner",
        "source",
        "release_id",
        "lease_minutes",
        "has_migration",
        "bucket",
    ] {
        if let Some(value) = v.get(k) {
            t[k] = value.clone()
        }
    }
    if create {
        if t["kind"] == "bug" && t["severity"].is_null() {
            t["severity"] = t["priority"].clone()
        }
        if v["priority"].is_null() && t["severity"].is_string() {
            t["priority"] = if t["severity"] == "P3" {
                json!("P2")
            } else {
                t["severity"].clone()
            }
        }
        if t["phase"] == "backlog" && t["bucket"].is_null() {
            t["bucket"] = json!(if t["owner"] == "team" { "team" } else { "must" })
        }
        if t["bucket"] == "team" && v["owner"].is_null() {
            t["owner"] = json!("team")
        }
        if t["kind"] == "release" {
            t["checklist"] = checklist(s(&t["project_slug"]))
        }
        for k in ["kind", "priority", "owner", "severity", "bucket"] {
            if !t[k].is_null() {
                event[k] = t[k].clone()
            }
        }
    }
    for key in ["depends_on", "pull_requests"] {
        if !v[key].is_array() {
            continue;
        }
        let mut values = vec![];
        let mut seen = HashSet::new();
        let old = if key == "pull_requests" {
            db::list(&t[key])
        } else {
            &[]
        };
        for x in old.iter().chain(db::list(&v[key])) {
            let value = s(x).trim();
            if !value.is_empty() && seen.insert(value) {
                values.push(value)
            }
        }
        t[key] = json!(values);
    }
    let prs = db::list(&t["pull_requests"]);
    if v["pull_requests"].is_array() && prs.len() == 1 && t["pull_request"].is_null() {
        t["pull_request"] = json!({"url":prs[0],"head_sha":null})
    }
}

pub fn receipt_errors(r: &V, id: &str, sha: Option<&str>, role: Option<&str>) -> Vec<String> {
    let mut errors = vec![];
    for key in db::list(&crate::schema::RECEIPT["required"]).iter().map(s) {
        if r.get(key).is_none() {
            errors.push(format!("Missing required field: {key}"))
        }
    }
    if r["contract_version"] != "1.0" {
        errors.push(format!(
            "Expected contract_version \"1.0\", got {}",
            r["contract_version"]
        ))
    }
    if r["task_id"] != id {
        errors.push(format!(
            "Receipt task_id {} does not match \"{id}\"",
            r["task_id"]
        ))
    }
    if let Some(role) = role
        && r["role"] != role
    {
        errors.push(format!(
            "Receipt role {} does not match expected \"{role}\"",
            r["role"]
        ))
    }
    let ge = &r["git_evidence"];
    for k in ["head_sha", "base_sha"] {
        if s(&ge[k]).is_empty() {
            errors.push(format!("Missing git_evidence.{k}"))
        }
    }
    if let Some(pin) = sha
        && ge["head_sha"] != pin
    {
        errors.push(format!(
            "Stale/mismatched SHA: receipt head_sha {} !== pinned_sha \"{pin}\"",
            ge["head_sha"]
        ))
    }
    if r["role"] == "reviewer" && ge["working_tree_clean"] != true {
        errors.push("Reviewer receipt must confirm git_evidence.working_tree_clean === true".into())
    }
    let ee = &r["environment_evidence"];
    if r["role"] == "investigator"
        && (ee["read_only_confirmed"] != true || ee["mutations_performed"] != 0)
    {
        errors.push("Investigator receipt must confirm environment_evidence.read_only_confirmed === true and mutations_performed === 0".into())
    }
    if r["status"] == "pass" {
        let blocking = db::list(&r["findings"])
            .iter()
            .filter(|f| crate::gate::blocking(f))
            .count();
        if blocking > 0 {
            errors.push(format!(
                "Status is \"pass\" but {blocking} open blocker/major findings exist"
            ))
        }
        let failed = db::list(&r["checks"])
            .iter()
            .filter(|c| c["result"] == "fail" || c["failed"].as_f64().is_some_and(|n| n > 0.))
            .count();
        if failed > 0 {
            errors.push(format!("Status is \"pass\" but {failed} checks failed"))
        }
        for key in ["checks", "findings"] {
            if !r[key].is_array() {
                errors.push(format!("invalid {key}"))
            }
        }
    }
    errors
}
pub fn active(app: &App, id: &str) -> Result<V> {
    ensure!(write::valid(id), "invalid id");
    let t = db::state(&app.conn(), id)?;
    let file = app.root.join(format!("tasks/active/{id}/state.json"));
    ensure!(
        t == serde_json::from_str::<V>(&db::read(&file)?)? && t["task_id"] == id,
        "active task mismatch"
    );
    Ok(t)
}
impl Command {
    pub fn writes(&self) -> bool {
        !matches!(self, Self::Active { .. } | Self::CheckSecrets { .. })
    }
    pub fn run(self, app: &App) -> Result<V> {
        // Ingest reads potentially blocking stdin before taking its lock.
        let _lock = if matches!(self, Self::IngestReceipt(_)) {
            None
        } else {
            Some(app.sync_locked()?)
        };
        match self {
            Self::Active { live } => Ok(json!(
                board::rows(&app.conn())?
                    .iter()
                    .filter(|t| !live || t["phase"] != "backlog")
                    .map(board::summary)
                    .collect::<Vec<_>>()
            )),
            Self::CheckSecrets { .. } => unreachable!(),
            Self::Board => board::rebuild(app),
            Self::Reindex => crate::memory::reindex(&app.root),
            Self::BindThread {
                task_id,
                role,
                thread_id,
                provider_pos,
                model_pos,
                note_pos,
                mut info,
            } => {
                info.provider = info.provider.or(provider_pos);
                info.model = info.model.or(model_pos);
                info.note = info.note.or(note_pos);
                crate::workflow::bind(app, &task_id, &role, &thread_id, info)
            }
            Self::ArchiveTask { task_id, reason } => {
                crate::workflow::archive(app, &task_id, reason.join(" ").trim())
            }
            Self::NextRequestId { task_id, step, key } => {
                crate::workflow::issue(app, &task_id, &step, &key)
            }
            Self::IngestReceipt(opts) => opts.run(app),
            Self::WaiveFinding {
                task_id,
                finding_id,
                reason,
                approved_by,
            } => crate::workflow::waive(app, &task_id, &finding_id, &reason, &approved_by),
            Self::InitTask {
                task_id: id,
                project_slug,
                title,
                phase,
                opts,
            } => {
                ensure!((3..=81).contains(&id.len()), "invalid task id");
                let mut v = opts.payload(&id, &phase)?;
                v["project_slug"] = json!(project_slug);
                v["title"] = json!(title.join(" "));
                write::change_cli(app, &v, true)?;
                Ok(
                    json!({"ok":true,"task_id":id,"path":app.root.join(format!("tasks/active/{id}/state.json"))}),
                )
            }
            Self::SetPhase {
                task_id: id,
                phase,
                opts,
            } => {
                let t = active(app, &id)?;
                write::change_cli(app, &opts.payload(&id, &phase)?, false)?;
                Ok(json!({"ok":true,"task_id":id,"from":t["phase"],"to":phase}))
            }
            Self::AppendEvent {
                task_id: id,
                event_type,
                payload,
            } => {
                active(app, &id)?;
                let mut event: V = serde_json::from_str(&payload)?;
                ensure!(
                    event.is_object() && !event_type.trim().is_empty(),
                    "expected event type and JSON object"
                );
                event["ts"] = json!(now());
                event["type"] = json!(event_type);
                let file = format!("tasks/active/{id}/events.jsonl");
                let log = write::append(&app.root, &file, &event)?;
                write::project(&mut app.conn(), &app.root, vec![(file, log)], None)?;
                Ok(event)
            }
            Self::CheckReceipt {
                task_id: id,
                receipt,
                pinned_sha,
                role,
            } => {
                let mut t = active(app, &id)?;
                let r: V = serde_json::from_str(&db::read(&app.root.join(receipt))?)?;
                let errors = receipt_errors(&r, &id, pinned_sha.as_deref(), role.as_deref());
                if !errors.is_empty() {
                    return Ok(json!({"ok":false,"errors":errors}));
                }
                let ge = &r["git_evidence"];
                let prs = urls(&t);
                let url = t["pull_request"]["url"].as_str().or(match prs.as_slice() {
                    [u] => Some(*u),
                    [] => ge["pr_url"].as_str(),
                    _ => None,
                });
                if let Some(url) = url
                    && (ge["pr_url"].is_null() || ge["pr_url"] == url)
                    && t["pull_request"]["head_sha"] != ge["head_sha"]
                {
                    let url = json!(url);
                    t["pull_request"]["url"] = url;
                    t["pull_request"]["head_sha"] = ge["head_sha"].clone();
                    t["updated_at"] = json!(now());
                    write::project(
                        &mut app.conn(),
                        &app.root,
                        vec![(format!("tasks/active/{id}/state.json"), format!("{t:#}\n"))],
                        None,
                    )?;
                }
                Ok(
                    json!({"ok":true,"task_id":id,"role":r["role"],"status":r["status"],"head_sha":ge["head_sha"]}),
                )
            }
        }
    }
}
fn checklist(_slug: &str) -> V {
    let render = |items: [(&str, &str); 5]| {
        json!(items.map(|(id, label)| json!({"id":id,"label":label,"done":false})))
    };
    render([
        ("checks", "主干全量类型检查与核心测试通过"),
        ("tags", "按变更组件顺序打 tag 并等待镜像构建完成"),
        ("diff", "执行部署 diff 并记录当前回滚检查点"),
        ("staging", "预发 / UAT 冒烟验证通过"),
        ("prod-approval", "Prod 发布人工拍板确认"),
    ])
}
