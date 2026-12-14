use crate::{
    PHASES, V, db, group, s, urls,
    web::{edit_task_rpc, request_check_rpc, set_phase_rpc, task_action_rpc},
};
use chrono::{DateTime, Datelike, Utc};
use topcoat::{
    Result,
    context::Cx,
    icon::{IconData, icon},
    runtime::{Event, Signal, signal},
    view::{View, class, component, svg::ViewBox, view},
};

const VB24: ViewBox = ViewBox::new(0.0, 0.0, 24.0, 24.0);

pub const ICON_SEARCH: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<circle cx="11" cy="11" r="7" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="m20 20-3.5-3.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const ICON_PLUS: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<path d="M12 5v14M5 12h14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
);
pub const ICON_CLOSE: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<path d="M6 6l12 12M18 6 6 18" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>"#,
);
pub const ICON_SUN: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<circle cx="12" cy="12" r="4" fill="currentColor"/><path d="M12 2v2.5M12 19.5V22M2 12h2.5M19.5 12H22M4.9 4.9l1.8 1.8M17.3 17.3l1.8 1.8M4.9 19.1l1.8-1.8M17.3 6.7l1.8-1.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const ICON_MOON: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8Z" fill="currentColor"/>"#,
);
pub const ICON_CHEVRON: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<path d="m9 6 6 6-6 6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const ICON_PR: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<circle cx="6" cy="6" r="2.5" fill="none" stroke="currentColor" stroke-width="1.8"/><circle cx="18" cy="18" r="2.5" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M6 8.5V19M13 6h2.5a2.5 2.5 0 0 1 2.5 2.5v7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const ICON_EXTERNAL: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<path d="M14 5h5v5M10 14 19 5M19 14v4a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const ICON_LOCK: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<rect x="5" y="11" width="14" height="9" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8 11V8a4 4 0 0 1 8 0v3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const ICON_REFRESH: IconData = IconData::unescaped_unchecked(
    VB24,
    r#"<path d="M20 12a8 8 0 1 1-2.3-5.6L20 8.5M20 4v4.5h-4.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub const TAB_NAMES: [&str; 6] = [
    "Needs Human",
    "In Progress",
    "In Review",
    "Pending Release",
    "Backlog",
    "Archived",
];

pub fn tab_name(t: &V) -> &'static str {
    if t["in_archive"] == 1 {
        "Archived"
    } else {
        match group(t) {
            3 => "Needs Human",
            4 | 5 => "In Progress",
            i => crate::GROUPS[i],
        }
    }
}

pub fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

pub fn pr_label(url: &str) -> String {
    url.rsplit_once("/pull/")
        .map_or_else(|| "PR".to_string(), |(_, n)| format!("#{n}"))
}

pub fn repo_from_pr(url: &str) -> String {
    url.strip_prefix("https://github.com/")
        .and_then(|rest| rest.split("/pull/").next())
        .unwrap_or(url)
        .to_string()
}

pub fn active_model(t: &V) -> String {
    let threads = &t["threads"];
    let phase = s(&t["phase"]);
    let pick = |v: &V| -> Option<String> {
        let m = s(&v["model"]);
        (!m.is_empty()).then(|| m.to_string())
    };
    if let Some(m) = pick(&threads["merger"]) {
        return m;
    }
    if matches!(phase, "in_review" | "reviewing")
        && let Some(last) = db::list(&threads["reviewers"]).last()
        && let Some(m) = pick(last)
    {
        return m;
    }
    if let Some(m) = pick(&threads["implementer"]) {
        return m;
    }
    if let Some(last) = db::list(&threads["reviewers"]).last()
        && let Some(m) = pick(last)
    {
        return m;
    }
    if let Some(last) = db::list(&threads["investigators"]).last()
        && let Some(m) = pick(last)
    {
        return m;
    }
    String::new()
}

pub fn freshness(ts: &str) -> String {
    let Ok(dt) = DateTime::parse_from_rfc3339(ts) else {
        return ts.chars().take(10).collect();
    };
    let mins = Utc::now()
        .signed_duration_since(dt.with_timezone(&Utc))
        .num_minutes();
    if mins < 1 {
        "just now".to_string()
    } else if mins < 60 {
        format!("{mins}m ago")
    } else if mins < 60 * 24 {
        format!("{}h ago", mins / 60)
    } else if mins < 60 * 24 * 30 {
        format!("{}d ago", mins / (60 * 24))
    } else {
        dt.format("%Y-%m-%d").to_string()
    }
}

pub fn compact_age(ts: &str) -> String {
    let Ok(dt) = DateTime::parse_from_rfc3339(ts) else {
        return ts.chars().take(10).collect();
    };
    let now = Utc::now();
    let mins = now
        .signed_duration_since(dt.with_timezone(&Utc))
        .num_minutes();
    if mins < 1 {
        "now".to_string()
    } else if mins < 60 {
        format!("{mins}m")
    } else if mins < 60 * 24 {
        format!("{}h", mins / 60)
    } else if mins < 60 * 24 * 30 {
        format!("{}d", mins / (60 * 24))
    } else if dt.year() == now.year() {
        dt.format("%b %d").to_string()
    } else {
        dt.format("%Y-%m-%d").to_string()
    }
}

pub fn is_stale_lease(t: &V) -> bool {
    if t["in_archive"] == 1 {
        return false;
    }
    let phase = s(&t["phase"]);
    if !matches!(
        phase,
        "in_progress"
            | "implementing"
            | "fixing"
            | "investigating"
            | "in_review"
            | "reviewing"
            | "merging"
    ) {
        return false;
    }

    let Ok(dt) = DateTime::parse_from_rfc3339(s(&t["updated_at"])) else {
        return false;
    };
    Utc::now().signed_duration_since(dt.with_timezone(&Utc)) > chrono::Duration::minutes(45)
}

pub fn needs_attention(t: &V) -> bool {
    matches!(tab_name(t), "Needs Human" | "In Progress" | "In Review")
        && (tab_name(t) == "Needs Human"
            || is_stale_lease(t)
            || db::list(&t["snapshots"]).iter().any(|p| {
                crate::pr::conflict(p)
                    || p["drift"] == true
                    || p["ci"] == "CI ✗"
                    || p["reviewDecision"] == "CHANGES_REQUESTED"
            }))
}

fn priority_dot_class(p: &str) -> &'static str {
    match p {
        "P0" => "dot dot-p0",
        "P1" => "dot dot-p1",
        _ => "dot dot-p2",
    }
}

fn phase_pill_class(t: &V) -> &'static str {
    if t["in_archive"] == 1 {
        return "micro";
    }
    match s(&t["phase"]) {
        "needs_human" => "micro micro-amber",
        "blocked" | "blocked_dispatch" | "blocked_provider" => "micro micro-red",
        "in_review" | "reviewing" | "ready_to_merge" | "merging" => "micro micro-sky",
        "merged_pending_release" | "completed" => "micro micro-green",
        _ => "micro",
    }
}

fn priority_class(p: &str) -> &'static str {
    match p {
        "P0" => "micro micro-p0",
        "P1" => "micro micro-p1",
        _ => "micro",
    }
}

fn compact_phase_label(phase: &str, archived: bool) -> String {
    if archived {
        return "archived".to_string();
    }
    match phase {
        "needs_human" => "needs human".to_string(),
        "in_progress" => "in progress".to_string(),
        "in_review" => "in review".to_string(),
        "ready_to_merge" => "ready to merge".to_string(),
        "merged_pending_release" => "pending release".to_string(),
        "blocked_dispatch" | "blocked_provider" => "blocked".to_string(),
        other => other.replace('_', " "),
    }
}

fn compact_next(t: &V) -> String {
    s(&t["next_step"])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn pr_dot_info(task: &V, pr_url: &str) -> (&'static str, String) {
    let norm = pr_url.trim_end_matches('/').to_ascii_lowercase();
    let snap = db::list(&task["snapshots"])
        .iter()
        .find(|p| s(&p["url"]).trim_end_matches('/').to_ascii_lowercase() == norm);
    let label = pr_label(pr_url);
    match snap {
        Some(p) if crate::pr::conflict(p) => {
            ("dot dot-danger", format!("{label} · Merge conflict"))
        }
        Some(p) if s(&p["ci"]) == "CI ✗" => ("dot dot-danger", format!("{label} · CI failing")),
        Some(p) if s(&p["reviewDecision"]) == "CHANGES_REQUESTED" => {
            ("dot dot-danger", format!("{label} · Changes requested"))
        }
        Some(p) if p["drift"] == true => ("dot dot-warn", format!("{label} · Head SHA drift")),
        Some(p) if s(&p["ci"]) == "CI ●" || s(&p["reviewDecision"]) == "REVIEW_REQUIRED" => (
            "dot dot-warn",
            format!("{label} · Checks or review pending"),
        ),
        Some(p) if s(&p["state"]) == "MERGED" => ("dot dot-live", format!("{label} · Merged")),
        Some(p) if s(&p["ci"]) == "CI ✓" => ("dot dot-live", format!("{label} · Checks passing")),
        Some(p) if s(&p["reviewDecision"]) == "APPROVED" => ("dot", format!("{label} · Approved")),
        Some(_) => ("dot", format!("{label} · Open")),
        None => ("dot", format!("{label} · Open on GitHub")),
    }
}

fn pr_sync_summary(prs: &[V]) -> (&'static str, &'static str, &'static str) {
    if prs.is_empty() {
        return ("gate-pill muted", "dot", "PR Sync: No PR");
    }
    let snaps: Vec<&V> = prs
        .iter()
        .filter_map(|pr| pr["snapshot"].is_object().then_some(&pr["snapshot"]))
        .collect();
    if snaps.is_empty() {
        ("gate-pill muted", "dot", "PR Sync: Unpolled")
    } else if snaps.iter().any(|p| crate::pr::conflict(p)) {
        ("gate-pill err", "dot dot-danger", "PR Sync: Conflict")
    } else if snaps.iter().any(|p| s(&p["ci"]) == "CI ✗") {
        ("gate-pill err", "dot dot-danger", "PR Sync: CI ✗")
    } else if snaps
        .iter()
        .any(|p| s(&p["reviewDecision"]) == "CHANGES_REQUESTED")
    {
        ("gate-pill err", "dot dot-danger", "PR Sync: Changes Req")
    } else if snaps.iter().any(|p| p["drift"] == true) {
        ("gate-pill warn", "dot dot-warn", "PR Sync: SHA drift")
    } else if snaps.len() < prs.len() {
        ("gate-pill muted", "dot", "PR Sync: Unpolled")
    } else if snaps
        .iter()
        .any(|p| s(&p["ci"]) == "CI ●" || s(&p["reviewDecision"]) == "REVIEW_REQUIRED")
    {
        ("gate-pill warn", "dot dot-warn", "PR Sync: Pending")
    } else if snaps
        .iter()
        .all(|p| s(&p["state"]) == "MERGED" || s(&p["ci"]) == "CI ✓")
    {
        ("gate-pill ok", "dot dot-live", "PR Sync: Clean")
    } else {
        ("gate-pill muted", "dot", "PR Sync: Pending")
    }
}

#[component]
pub async fn task_row(cx: &Cx, task: V, selected: Signal<String>) -> Result<impl View> {
    let id = s(&task["task_id"]).to_string();
    let id_click = id.clone();
    let id_sel = id.clone();
    let title = s(&task["title"]).to_string();
    let project = s(&task["project_slug"]).to_string();
    let phase = s(&task["phase"]).to_string();
    let priority = s(&task["priority"]).to_string();
    let prio_label = if priority.is_empty() {
        "P2".to_string()
    } else {
        priority
    };
    let archived = task["in_archive"] == 1;
    let is_human = !archived && tab_name(&task) == "Needs Human";
    let age = compact_age(s(&task["updated_at"]));
    let updated_raw = s(&task["updated_at"]).to_string();
    let decision = if is_human {
        let n = compact_next(&task);
        if n.is_empty() || n == "-" {
            None
        } else {
            Some(n)
        }
    } else {
        None
    };
    let first_pr = urls(&task)
        .into_iter()
        .find(|u| u.starts_with("https://github.com/"))
        .map(str::to_string);
    let pr_meta = first_pr.as_ref().map(|u| pr_dot_info(&task, u));
    let phase_text = compact_phase_label(&phase, archived);

    let accent = if archived {
        "archived"
    } else if is_human {
        "needs-human"
    } else {
        ""
    };

    Ok(view! {
        <article
            id=(format!("task-{id}"))
            class=(class!("task-row", accent))
            :data-selected=$(selected.get() == id_sel)
            tabindex="0"
            role="button"
            aria-label=(title.clone())
            @click=$(|_e| selected.set(id_click.clone()))
            @keydown=$(|e: Event| {
                if e.key == "Enter" {
                    e.prevent_default();
                    selected.set(id_click.clone());
                } else if e.key == " " {
                    e.prevent_default();
                    selected.set(id_click.clone());
                }
            })
        >
            <div class="row-main">
                <div class="row-left">
                    <span class=(priority_dot_class(&prio_label)) title=(prio_label)></span>
                    <span class="task-title">(title)</span>
                    if !project.is_empty() {
                        <span class="proj-pill">(project)</span>
                    }
                </div>
                <div class="row-right">
                    if let (Some(pr_url), Some((pr_dot, pr_tip))) = (first_pr, pr_meta) {
                        <a
                            class="pr-pill"
                            href=(pr_url.clone())
                            target="_blank"
                            rel="noopener noreferrer"
                            title=(pr_tip)
                            @click=$(|e: Event| e.stop_propagation())
                            @keydown=$(|e: Event| e.stop_propagation())
                        >
                            <span class=(pr_dot)></span>
                            (pr_label(&pr_url))
                        </a>
                    }
                    <span class=(phase_pill_class(&task)) title=(phase)>(phase_text)</span>
                    if !age.is_empty() {
                        <span class="row-time" title=(updated_raw)>(age)</span>
                    }
                </div>
            </div>
            if let Some(sub) = decision {
                <div class="row-decision">(sub)</div>
            }
        </article>
    })
}

struct ThreadChip {
    role: String,
    model: String,
    thread_id: String,
    link: Option<String>,
}

fn collect_threads(t: &V) -> Vec<ThreadChip> {
    let mut out = Vec::new();
    let th = &t["threads"];
    let mut push_one = |role: String, v: &V| {
        if !v.is_object() {
            return;
        }
        let tid = s(&v["thread_id"]).to_string();
        let link = s(&v["t3_link"]);
        let link = if link.starts_with("http://") || link.starts_with("https://") {
            Some(link.to_string())
        } else {
            None
        };
        if tid.is_empty() && link.is_none() {
            return;
        }
        out.push(ThreadChip {
            role,
            model: s(&v["model"]).to_string(),
            thread_id: tid,
            link,
        });
    };
    push_one("orchestrator".to_string(), &th["orchestrator"]);
    push_one("implementer".to_string(), &th["implementer"]);
    for (i, r) in db::list(&th["reviewers"]).iter().enumerate() {
        push_one(format!("reviewer R{}", i + 1), r);
    }
    for (i, inv) in db::list(&th["investigators"]).iter().enumerate() {
        push_one(format!("investigator {}", i + 1), inv);
    }
    push_one("merger".to_string(), &th["merger"]);
    out
}

fn timeline_summary(e: &V) -> (&'static str, String, String) {
    if !s(&e["path"]).is_empty() {
        let status = s(&e["status"]);
        let tone = match status {
            "pass" => "pass",
            "changes_requested" => "warn",
            "blocked" => "danger",
            _ => "",
        };
        let label = format!(
            "receipt · {} · {}",
            s(&e["step"]),
            if s(&e["role"]).is_empty() {
                "worker"
            } else {
                s(&e["role"])
            }
        );
        let body = format!("status={status} · {}", s(&e["path"]));
        return (tone, label, body);
    }
    let kind = s(&e["kind"]);
    if !kind.is_empty() {
        let delivery = s(&e["delivery"]);
        let tone = match delivery {
            "t3-webhook" | "quiet-sync" => "pass",
            "webhook-failed" => "danger",
            _ => "warn",
        };
        let label = format!("action · {kind} · {delivery}");
        let body = if !s(&e["copy_command"]).is_empty() {
            s(&e["copy_command"]).to_string()
        } else {
            s(&e["delivery_error"]).to_string()
        };
        return (tone, label, body);
    }
    let ty = s(&e["type"]);
    match ty {
        "phase_updated" => {
            let to = s(&e["to"]);
            let tone = match to {
                "needs_human" => "warn",
                "blocked" | "blocked_dispatch" | "blocked_provider" => "danger",
                "merged_pending_release" | "completed" => "pass",
                _ => "sky",
            };
            let label = format!("phase · {} -> {to}", s(&e["from"]));
            (tone, label, s(&e["next_step"]).to_string())
        }
        "thread_bound" => (
            "sky",
            format!("thread bound · {}", s(&e["role"])),
            format!("{} {}", s(&e["model"]), s(&e["note"]))
                .trim()
                .to_string(),
        ),
        "receipt_ingested" => {
            let st = s(&e["status"]);
            let tone = if st == "pass" { "pass" } else { "warn" };
            (
                tone,
                format!(
                    "receipt ingested · {} ({})",
                    s(&e["step_id"]),
                    s(&e["role"])
                ),
                format!("status={st} · sha={}", short_sha(s(&e["head_sha"]))),
            )
        }
        "task_initialized" => (
            "sky",
            format!("initialized · {}", s(&e["phase"])),
            s(&e["title"]).to_string(),
        ),
        other => {
            let label = if other.is_empty() {
                "event".to_string()
            } else {
                other.replace('_', " ")
            };
            let body = if !s(&e["note"]).is_empty() {
                s(&e["note"]).to_string()
            } else if !s(&e["model"]).is_empty() {
                format!("{} · {}", s(&e["provider"]), s(&e["model"]))
            } else {
                String::new()
            };
            ("", label, body)
        }
    }
}

#[component]
#[allow(clippy::too_many_arguments)]
async fn drawer_controls(
    cx: &Cx,
    task_id: String,
    initial_phase: String,
    initial_next: String,
    editable: bool,
    archived: bool,
    markdown_only: bool,
    first_pr: Option<String>,
    task: V,
    gate_strip_review: (&'static str, &'static str, String),
    gate_strip_merge: (&'static str, &'static str, String),
    gate_strip_pr: (&'static str, &'static str, &'static str),
) -> Result<impl View> {
    let quick_phase = signal(cx, || initial_phase.clone());
    let draft_phase = signal(cx, || initial_phase);
    let next_step = signal(cx, || initial_next);
    let priority = signal(cx, || task["priority"].as_str().unwrap_or("P1").to_owned());
    let saving = signal(cx, || false);
    let status_msg = signal(cx, String::new);
    let status_err = signal(cx, || false);

    let tid_check = task_id.clone();
    let tid_phase = task_id.clone();
    let tid_save = task_id.clone();
    let extra_actions: Vec<(&'static str, &'static str)> = crate::write::controls(&task)
        .into_iter()
        .filter(|(k, _)| *k != "check_status")
        .collect();

    Ok(view! {
        <div class="action-row">
            if let Some(pr_url) = first_pr {
                <a
                    class="btn btn-sm"
                    href=(pr_url.clone())
                    target="_blank"
                    rel="noopener noreferrer"
                >
                    icon(data: ICON_PR, size: 12)
                    "Open "(pr_label(&pr_url))
                    icon(data: ICON_EXTERNAL, size: 11)
                </a>
            }
            if editable {
                <button
                    type="button"
                    class="btn btn-sm"
                    :disabled=$(saving.get())
                    @click=$(async |_e| {
                        saving.set(true);
                        status_msg.set("Requesting check…".to_owned());
                        status_err.set(false);
                        let res = request_check_rpc(tid_check.clone()).await;
                        saving.set(false);
                        status_err.set(res.is_err());
                        if res.is_ok() {
                            status_msg.set(res.unwrap());
                        } else {
                            status_msg.set(res.unwrap_err());
                        }
                    })
                >
                    "Request Check"
                </button>
                for (kind, label) in extra_actions {
                    let action = kind.to_owned();
                    let tid = task_id.clone();
                    let sha = s(&task["pull_request"]["head_sha"]).to_owned();
                    let url = s(&task["pull_request"]["url"]).to_owned();
                    let busy = saving.clone();
                    let msg = status_msg.clone();
                    let err = status_err.clone();
                    <button
                        type="button"
                        class="btn btn-sm"
                        :disabled=$(busy.get())
                        @click=$(async |_e| {
                            busy.set(true);
                            msg.set("Queueing…".to_owned());
                            let res = task_action_rpc(tid.clone(), action.clone(), url.clone(), sha.clone()).await;
                            busy.set(false);
                            err.set(res.is_err());
                            if res.is_ok() {
                                msg.set(res.unwrap());
                            } else {
                                msg.set(res.unwrap_err());
                            }
                        })
                    >
                        (label)
                    </button>
                }
                <select
                    class="phase-select"
                    aria-label="Phase"
                    title="Change task phase"
                    :value=$(quick_phase.get())
                    :disabled=$(saving.get())
                    @change=$(async |e: Event| {
                        let prev_phase = quick_phase.get();
                        let next_phase = e.target.value;
                        quick_phase.set(next_phase.clone());
                        saving.set(true);
                        status_msg.set("Updating phase…".to_owned());
                        status_err.set(false);
                        let res = set_phase_rpc(tid_phase.clone(), next_phase.clone()).await;
                        saving.set(false);
                        if res.is_ok() {
                            draft_phase.set(next_phase);
                            status_msg.set("Phase updated".to_owned());
                            status_err.set(false);
                        } else {
                            quick_phase.set(prev_phase);
                            status_msg.set(res.unwrap_err());
                            status_err.set(true);
                        }
                    })
                >
                    for p in PHASES {
                        <option value=(*p) selected=(*p == quick_phase.get_untracked())>(*p)</option>
                    }
                </select>
            } else {
                <button
                    type="button"
                    class="btn btn-sm"
                    disabled=(true)
                    title="Requires an active task and --write"
                >
                    "Request Check"
                </button>
                for (_, label) in extra_actions {
                    <button
                        type="button"
                        class="btn btn-sm"
                        disabled=(true)
                        title="Requires an active task and --write"
                    >
                        (label)
                    </button>
                }
                <span class="ro-inline" title="Controls disabled">
                    icon(data: ICON_LOCK, size: 11)
                    if archived {
                        "Archived · Controls disabled"
                    } else if markdown_only {
                        "BACKLOG.md · Controls disabled"
                    } else {
                        "Read-only · Controls disabled"
                    }
                </span>
            }
        </div>

        <div
            :hidden=$(status_msg.get().is_empty())
            :class=$(if status_err.get() { "feedback err" } else { "feedback ok" })
        >
            $(status_msg.get())
        </div>

        <div class="gate-strip" aria-label="Merge gate status">
            <span class=(gate_strip_review.0)>
                <span class=(gate_strip_review.1)></span>
                (gate_strip_review.2)
            </span>
            <span class=(gate_strip_merge.0)>
                <span class=(gate_strip_merge.1)></span>
                (gate_strip_merge.2)
            </span>
            <span class=(gate_strip_pr.0)>
                <span class=(gate_strip_pr.1)></span>
                (gate_strip_pr.2)
            </span>
        </div>

        if editable {
            <details class="disclosure">
                <summary class="disclosure-summary">
                    <span class="disclosure-left">
                        <span class="disclosure-chevron" aria-hidden="true">
                            icon(data: ICON_CHEVRON, size: 13)
                        </span>
                        <span>"Edit Next Step"</span>
                    </span>
                    <span class="disclosure-count">"Priority · Phase"</span>
                </summary>
                <div class="disclosure-body">
                    <div class="field-row">
                        <div class="field">
                            <label class="eyebrow">"Priority"</label>
                            <select
                                class="input mono"
                                :value=$(priority.get())
                                @change=$(|e: Event| priority.set(e.target.value))
                            >
                                for value in ["P0", "P1", "P2"] {
                                    <option value=(value) selected=(value == priority.get_untracked())>(value)</option>
                                }
                            </select>
                        </div>
                        <div class="field">
                            <label class="eyebrow">"Phase"</label>
                            <select
                                class="input mono"
                                :value=$(draft_phase.get())
                                @change=$(|e: Event| draft_phase.set(e.target.value))
                            >
                                for p in PHASES {
                                    <option value=(*p) selected=(*p == draft_phase.get_untracked())>(*p)</option>
                                }
                            </select>
                        </div>
                    </div>
                    <div class="field">
                        <label class="eyebrow">"Next Step"</label>
                        <textarea
                            class="input"
                            :value=$(next_step.get())
                            @input=$(|e: Event| next_step.set(e.target.value))
                        ></textarea>
                    </div>
                    <div class="action-row">
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            :disabled=$(saving.get())
                            @click=$(async |_e| {
                                saving.set(true);
                                status_msg.set("Saving…".to_owned());
                                status_err.set(false);
                                let saved_phase = draft_phase.get();
                                let res = edit_task_rpc(
                                    tid_save.clone(),
                                    saved_phase.clone(),
                                    next_step.get(),
                                    priority.get(),
                                )
                                .await;
                                saving.set(false);
                                if res.is_ok() {
                                    quick_phase.set(saved_phase);
                                    status_msg.set("Saved · SQLite & files synced".to_owned());
                                    status_err.set(false);
                                } else {
                                    status_msg.set(res.unwrap_err());
                                    status_err.set(true);
                                }
                            })
                        >
                            "Save changes"
                        </button>
                    </div>
                </div>
            </details>
        }
    })
}

#[component]
pub async fn task_detail_body(
    cx: &Cx,
    detail: V,
    selected: Option<Signal<String>>,
) -> Result<impl View> {
    let t = &detail["task"];
    let task_id = s(&t["task_id"]).to_string();
    let title = s(&t["title"]).to_string();
    let project = s(&t["project_slug"]).to_string();
    let phase = s(&t["phase"]).to_string();
    let priority = s(&t["priority"]).to_string();
    let owner = s(&t["owner"]).to_string();
    let updated_at = s(&t["updated_at"]).to_string();
    let updated_age = freshness(&updated_at);
    let next_step = s(&t["next_step"]).to_string();
    let editable = detail["editable"] == true;
    let archived = t["in_archive"] == 1 || detail["archived"] == true;
    let markdown_only = t["markdown_only"] == true;
    let is_human = !archived && tab_name(t) == "Needs Human";
    let stale = is_stale_lease(t);
    let model = active_model(t);
    let head_sha = s(&t["pull_request"]["head_sha"]).to_string();

    let gate = &detail["gate"];
    let eligible = gate["eligible"] == true;
    let gate_errors: Vec<String> = db::list(&gate["errors"])
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let policy = s(&t["gates"]["merge_authorization"]["policy"]);
    let policy = if policy.is_empty() {
        "human_approval_required".to_string()
    } else {
        policy.to_string()
    };
    let phase_badge = phase_pill_class(t);
    let phase_text = compact_phase_label(&phase, archived);
    let rev_ok = t["gates"]["independent_review_pass"]["satisfied"] == true;
    let rev_sha = short_sha(s(
        &t["gates"]["independent_review_pass"]["verified_head_sha"],
    ));
    let approved = t["gates"]["merge_authorization"]["approved"] == true;
    let approved_by = s(&t["gates"]["merge_authorization"]["approved_by"]).to_string();

    let prs = db::list(&detail["prs"]).to_vec();
    let first_pr = prs
        .first()
        .map(|p| s(&p["url"]).to_string())
        .filter(|u| !u.is_empty());
    let threads = collect_threads(t);
    let receipts = db::list(&detail["receipts"]).to_vec();
    let timeline = db::list(&detail["timeline"]).to_vec();
    let open_risks: Vec<String> = db::list(&t["open_risks"])
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let standalone_url = format!("/task?id={task_id}");

    let gate_strip_review = if rev_ok {
        let txt = if rev_sha.is_empty() {
            "Review: Pass".to_string()
        } else {
            format!("Review: Pass @ {rev_sha}")
        };
        ("gate-pill ok", "dot dot-live", txt)
    } else {
        ("gate-pill muted", "dot", "Review: Pending".to_string())
    };
    let gate_strip_merge = if eligible {
        (
            "gate-pill ok",
            "dot dot-live",
            "Merge Gate: Ready".to_string(),
        )
    } else if gate_errors.is_empty() {
        (
            "gate-pill warn",
            "dot dot-warn",
            "Merge Gate: Blocked".to_string(),
        )
    } else {
        (
            "gate-pill warn",
            "dot dot-warn",
            format!("Merge Gate: {} blocked", gate_errors.len()),
        )
    };
    let gate_strip_pr = pr_sync_summary(&prs);

    let edit_task = t.clone();
    let updated_at_head = updated_at.clone();
    let diag_count = threads.len() + prs.len();
    let diag_has_warn = stale
        || !gate_errors.is_empty()
        || !open_risks.is_empty()
        || db::list(&t["snapshots"])
            .iter()
            .any(|p| crate::pr::conflict(p) || p["drift"] == true || s(&p["ci"]) == "CI ✗");

    Ok(view! {
        <div class="drawer-head">
            <div style="min-width:0;flex:1">
                <h2 class="drawer-title">(title)</h2>
                <div class="drawer-meta">
                    <span class="drawer-id">(task_id.clone())</span>
                    if !priority.is_empty() {
                        <span class=(priority_class(&priority))>(priority)</span>
                    }
                    if !project.is_empty() {
                        <span class="proj-pill">(project)</span>
                    }
                    <span class=(phase_badge) title=(phase.clone())>(phase_text)</span>
                    if markdown_only {
                        <span class="micro micro-amber">"BACKLOG.md"</span>
                    }
                    if !updated_age.is_empty() {
                        <span class="drawer-age" title=(updated_at_head)>(updated_age)</span>
                    }
                </div>
            </div>
            <div class="drawer-head-actions">
                if selected.is_some() {
                    <a
                        class="btn btn-icon"
                        href=(standalone_url)
                        target="_blank"
                        rel="noopener"
                        aria-label="Open standalone view"
                        title="Open standalone view"
                    >
                        icon(data: ICON_EXTERNAL, size: 13)
                    </a>
                }
                if let Some(sel) = selected {
                    <button
                        type="button"
                        class="btn btn-icon"
                        aria-label="Close drawer"
                        title="Close (ESC)"
                        @click=$(|_e| sel.set("".to_owned()))
                    >
                        icon(data: ICON_CLOSE, size: 14)
                    </button>
                }
            </div>
        </div>

        <div class="drawer-body">
            <section class=(class!("focus-card", "warn" if is_human))>
                <span class="eyebrow">
                    (if is_human { "Decision Needed" } else { "Current Focus" })
                </span>
                if !next_step.is_empty() && next_step != "-" {
                    <div class="focus-text">(next_step.clone())</div>
                } else {
                    <div class="focus-empty">"No next step recorded."</div>
                }
            </section>

            #[key(task_id.clone())]
            for _ in [()] {
                drawer_controls(
                    task_id: task_id.clone(),
                    initial_phase: phase.clone(),
                    initial_next: next_step.clone(),
                    editable: editable,
                    archived: archived,
                    markdown_only: markdown_only,
                    first_pr: first_pr.clone(),
                    task: edit_task.clone(),
                    gate_strip_review: gate_strip_review.clone(),
                    gate_strip_merge: gate_strip_merge.clone(),
                    gate_strip_pr: gate_strip_pr,
                )
            }

            <div class="drawer-accordion">
                <details class="disclosure">
                    <summary class="disclosure-summary">
                        <span class="disclosure-left">
                            <span class="disclosure-chevron" aria-hidden="true">
                                icon(data: ICON_CHEVRON, size: 13)
                            </span>
                            <span>"Threads & Diagnostics"</span>
                            if diag_has_warn {
                                <span class="dot dot-warn" title="Has warnings or gate issues"></span>
                            }
                        </span>
                        <span class="disclosure-count">(diag_count)</span>
                    </summary>
                    <div class="disclosure-body">
                        <div class="diag-grid">
                            if !model.is_empty() {
                                <div class="diag-cell">
                                    <span class="eyebrow">"Model"</span>
                                    <span class="diag-val mono" style="color:var(--sig-sky)">(model)</span>
                                </div>
                            }
                            if !head_sha.is_empty() {
                                <div class="diag-cell">
                                    <span class="eyebrow">"Head SHA"</span>
                                    <span class="diag-val mono" title=(head_sha.clone())>(short_sha(&head_sha))</span>
                                </div>
                            }
                            <div class="diag-cell">
                                <span class="eyebrow">"Lease"</span>
                                <span class=(if stale { "diag-val mono warn-text" } else { "diag-val mono" }) title=(updated_at)>
                                    (if stale { "Stale (>45m)" } else { "Healthy" })
                                </span>
                            </div>
                            <div class="diag-cell">
                                <span class="eyebrow">"Merge Policy"</span>
                                <span class="diag-val mono">(policy.clone())</span>
                            </div>
                            <div class="diag-cell">
                                <span class="eyebrow">"Merge Approval"</span>
                                <span class="diag-val mono">
                                    if approved {
                                        if approved_by.is_empty() { "Approved" } else { (format!("By {approved_by}")) }
                                    } else if policy == "auto_merge_on_gate_pass" {
                                        "Auto on pass"
                                    } else {
                                        "Human required"
                                    }
                                </span>
                            </div>
                            if !owner.is_empty() {
                                <div class="diag-cell">
                                    <span class="eyebrow">"Owner"</span>
                                    <span class="diag-val mono">(owner)</span>
                                </div>
                            }
                        </div>

                        if !gate_errors.is_empty() {
                            <div>
                                <div class="eyebrow" style="margin-bottom:5px">"Merge Gate Issues"</div>
                                <ul class="gate-errors">
                                    for err in gate_errors {
                                        <li>(err)</li>
                                    }
                                </ul>
                            </div>
                        }

                        if !open_risks.is_empty() {
                            <div>
                                <div class="eyebrow" style="margin-bottom:5px">"Open Risks"</div>
                                <ul class="gate-errors">
                                    for risk in open_risks {
                                        <li>(risk)</li>
                                    }
                                </ul>
                            </div>
                        }

                        if !prs.is_empty() {
                            <div>
                                <div class="eyebrow" style="margin-bottom:5px">"Pull Requests"</div>
                                for pr in prs {
                                    let url = s(&pr["url"]).to_string();
                                    let st = &pr["status"];
                                    let state_txt = s(&st["state"]).to_string();
                                    let sha_txt = short_sha(st["headRefOid"].as_str().unwrap_or(s(&st["head_sha"])));
                                    let rev_dec = s(&st["review_decision"]).to_string();
                                    <div class="pr-row">
                                        <a class="pr-link" href=(url.clone()) target="_blank" rel="noopener noreferrer">
                                            icon(data: ICON_PR, size: 13)
                                            (pr_label(&url))
                                            <span style="color:var(--fg-dim);font-weight:400">(repo_from_pr(&url))</span>
                                            icon(data: ICON_EXTERNAL, size: 11)
                                        </a>
                                        <div class="chip-list">
                                            if !sha_txt.is_empty() {
                                                <span class="micro">(sha_txt)</span>
                                            }
                                            if !state_txt.is_empty() {
                                                <span class=(if state_txt == "MERGED" || state_txt == "OPEN" { "micro micro-green" } else { "micro" })>(state_txt)</span>
                                            } else {
                                                <span class="micro">"not polled"</span>
                                            }
                                            if pr["snapshot"].is_object() {
                                                pr_badges(snapshot: pr["snapshot"].clone())
                                                <span class="micro" title=(s(&st["fetched_at"]).to_owned())>
                                                    "Cached "(freshness(s(&st["fetched_at"])))
                                                </span>
                                            }
                                            if !rev_dec.is_empty() {
                                                <span class="micro micro-sky">(rev_dec)</span>
                                            }
                                        </div>
                                    </div>
                                }
                            </div>
                        }

                        if !threads.is_empty() {
                            <div>
                                <div class="eyebrow" style="margin-bottom:6px">"Bound T3 Threads"</div>
                                <div class="chip-list">
                                    for th in threads {
                                        if let Some(link) = th.link {
                                            <a class="thread-chip" href=(link) target="_blank" rel="noopener noreferrer">
                                                <span>(th.role)</span>
                                                if !th.model.is_empty() {
                                                    <span style="color:var(--sig-sky)">(th.model)</span>
                                                }
                                                icon(data: ICON_EXTERNAL, size: 10)
                                            </a>
                                        } else {
                                            <span class="thread-chip" title=(th.thread_id.clone())>
                                                <span>(th.role)</span>
                                                if !th.model.is_empty() {
                                                    <span style="color:var(--sig-sky)">(th.model)</span>
                                                }
                                            </span>
                                        }
                                    }
                                </div>
                            </div>
                        }
                    </div>
                </details>

                <details class="disclosure">
                    <summary class="disclosure-summary">
                        <span class="disclosure-left">
                            <span class="disclosure-chevron" aria-hidden="true">
                                icon(data: ICON_CHEVRON, size: 13)
                            </span>
                            <span>"Receipts"</span>
                        </span>
                        <span class="disclosure-count">(receipts.len())</span>
                    </summary>
                    <div class="disclosure-body">
                        if receipts.is_empty() {
                            <div class="empty-inline">"No structured receipts yet."</div>
                        } else {
                            for r in receipts {
                                let st = s(&r["status"]).to_string();
                                let role = s(&r["role"]).to_string();
                                let step = s(&r["step"]).to_string();
                                let path = s(&r["path"]).to_string();
                                let ts = freshness(s(&r["ts"]));
                                let badge = match st.as_str() {
                                    "pass" => "micro micro-green",
                                    "changes_requested" => "micro micro-amber",
                                    "blocked" => "micro micro-red",
                                    _ => "micro",
                                };
                                <div class="receipt-row">
                                    <div class="chip-list">
                                        <span class=(badge)>(st)</span>
                                        if !step.is_empty() {
                                            <span class="micro">(step)</span>
                                        }
                                        if !role.is_empty() {
                                            <span class="micro micro-sky">(role)</span>
                                        }
                                        <span class="mono" style="font-size:11px;color:var(--fg-muted)">(path)</span>
                                    </div>
                                    <span class="mono" style="font-size:10px;color:var(--fg-dim)">(ts)</span>
                                </div>
                            }
                        }
                    </div>
                </details>

                <details class="disclosure">
                    <summary class="disclosure-summary">
                        <span class="disclosure-left">
                            <span class="disclosure-chevron" aria-hidden="true">
                                icon(data: ICON_CHEVRON, size: 13)
                            </span>
                            <span>"Timeline"</span>
                        </span>
                        <span class="disclosure-count">(timeline.len())</span>
                    </summary>
                    <div class="disclosure-body">
                        if timeline.is_empty() {
                            <div class="empty-inline">"No events recorded yet."</div>
                        } else {
                            <div class="timeline">
                                for ev in timeline.into_iter().take(60) {
                                    let (tone, label, body) = timeline_summary(&ev);
                                    let ts_raw = s(&ev["ts"]).to_string();
                                    let ts_rel = freshness(&ts_raw);
                                    <div class=(class!("tl-item", tone))>
                                        <div class="tl-head">
                                            <span class="mono" style="font-size:11px;font-weight:600;color:var(--fg-secondary)">(label)</span>
                                            <span class="mono" style="font-size:10px;color:var(--fg-dim)" title=(ts_raw)>(ts_rel)</span>
                                        </div>
                                        if !body.is_empty() {
                                            <div class="tl-body">(body)</div>
                                        }
                                        <details class="tl-raw">
                                            <summary>"Inspect JSON"</summary>
                                            <pre>(format!("{ev:#}"))</pre>
                                        </details>
                                    </div>
                                }
                            </div>
                        }
                    </div>
                </details>
            </div>
        </div>
    })
}

#[component]
async fn pr_badges(cx: &Cx, snapshot: V) -> Result<impl View> {
    let p = snapshot;
    let ci = s(&p["ci"]).to_owned();
    let review = match s(&p["reviewDecision"]) {
        "APPROVED" => Some(("Approved", "micro micro-green")),
        "CHANGES_REQUESTED" => Some(("Changes Req", "micro micro-red")),
        "REVIEW_REQUIRED" => Some(("Review Req", "micro micro-amber")),
        _ => None,
    };
    Ok(view! {
        <span class="pr-signals" title=(format!("Cached {} · {}", s(&p["fetched_at"]), s(&p["headRefOid"])))>
            if crate::pr::conflict(&p) { <span class="micro micro-red">"CONFLICT"</span> }
            if p["drift"] == true { <span class="micro micro-amber">"SHA drift"</span> }
            if !ci.is_empty() {
                <span class=(match ci.as_str() { "CI ✓" => "micro micro-green", "CI ✗" => "micro micro-red", _ => "micro micro-amber" })>(ci.to_owned())</span>
            }
            if let Some((label, style)) = review { <span class=(style)>(label)</span> }
        </span>
    })
}

#[derive(Default)]
pub struct Metrics {
    pub days: [usize; 7],
    pub human: usize,
    pub in_progress: usize,
    pub in_review: usize,
    pub workers: usize,
    pub conflicts: usize,
    pub stale: usize,
}
impl Metrics {
    #[allow(dead_code)]
    pub fn points(&self) -> String {
        let peak = (*self.days.iter().max().unwrap()).max(1);
        self.days
            .iter()
            .enumerate()
            .map(|(i, n)| format!("{},{}", 2 + i * 18, 27 - 24 * n / peak))
            .collect::<Vec<_>>()
            .join(" ")
    }
}
pub fn metrics(c: &rusqlite::Connection) -> anyhow::Result<Metrics> {
    use std::collections::HashSet;
    let mut m = Metrics::default();
    let mut q = c.prepare(
        "SELECT CAST(julianday(date('now','+8 hours')) -
                     julianday(date(coalesce(nullif(json_extract(state,'$.archived_at'),''),updated),'+8 hours'))
                     AS INTEGER) AS age, count(*)
         FROM tasks WHERE archived OR phase IN ('completed','merged_pending_release')
         GROUP BY age HAVING age BETWEEN 0 AND 6",
    )?;
    for day in q.query_map([], |r| Ok((r.get::<_, usize>(0)?, r.get::<_, usize>(1)?)))? {
        let (age, n) = day?;
        m.days[6 - age] = n
    }
    let mut tasks = db::search(c, "", "", false)?;
    crate::pr::enrich(c, &mut tasks)?;
    let mut workers = HashSet::new();
    let mut conflicts = HashSet::new();
    for t in &tasks {
        if matches!(group(t), 6 | 7) || matches!(s(&t["phase"]), "closed" | "archived") {
            continue;
        }
        match tab_name(t) {
            "Needs Human" => m.human += 1,
            "In Progress" => m.in_progress += 1,
            "In Review" => m.in_review += 1,
            _ => {}
        }
        m.stale += usize::from(is_stale_lease(t));
        for p in db::list(&t["snapshots"]) {
            if crate::pr::conflict(p) {
                conflicts.insert(s(&p["url"]).to_ascii_lowercase());
            }
        }
        let th = &t["threads"];
        for w in [&th["implementer"], &th["merger"]]
            .into_iter()
            .chain(db::list(&th["reviewers"]))
            .chain(db::list(&th["investigators"]))
        {
            let id = s(&w["thread_id"]);
            if !id.is_empty()
                && w["settled"] != true
                && s(&w["settled_at"]).is_empty()
                && w["callback_expected"] != false
                && matches!(
                    s(&w["status"]),
                    "running" | "starting" | "preparing" | "waiting" | "queued" | ""
                )
            {
                workers.insert(id);
            }
        }
    }
    m.workers = workers.len();
    m.conflicts = conflicts.len();
    Ok(m)
}
