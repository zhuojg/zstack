use crate::{App, Connection, V, db, group, s, urls, write};
use anyhow::Result;
use regex_lite::Regex;
use serde_json::json;
use std::{collections::HashSet, sync::LazyLock};

pub fn rows(c: &Connection) -> Result<Vec<V>> {
    db::values(
        c,
        "SELECT state FROM tasks WHERE NOT archived AND stamp!='md' ORDER BY updated DESC,task_id",
        [],
    )
}
fn fallback<'a>(v: &'a V, other: &'a str) -> &'a str {
    v.as_str().filter(|s| !s.is_empty()).unwrap_or(other)
}
fn migration(t: &V) -> bool {
    static NEG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:严格\s*)?(?:零|无|不含|不涉及|没有)\s*(?:DB\s*|数据库\s*)?(?:迁移|migrations?)|\b(?:zero|no|without|non)[-\s]+(?:db\s+|database\s+)?migrations?\b").unwrap()
    });
    static POS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)packages/db/migrations|含\s*(?:DB\s*|数据库\s*)?迁移|数据库迁移|新增迁移|\bmigration\s+\d{3,4}\b|\b0146\b|\bdb\s+migration\b|\bschema\s+migration\b").unwrap()
    });
    t["has_migration"].as_bool().unwrap_or_else(|| {
        POS.is_match(&NEG.replace_all(&format!("{}\n{}", s(&t["title"]), s(&t["next_step"])), " "))
    })
}
pub fn summary(t: &V) -> V {
    let kind = match s(&t["kind"]) {
        k @ ("bug" | "release" | "feature" | "review") => k,
        _ if t["threads"]["implementer"].is_null() && !urls(t).is_empty() => "review",
        _ => "feature",
    };
    let severity = match s(&t["severity"]) {
        x @ ("P0" | "P1" | "P2" | "P3") => json!(x),
        _ if kind == "bug" => json!(match s(&t["priority"]) {
            x @ ("P0" | "P1" | "P2" | "P3") => x,
            _ => "P1",
        }),
        _ => V::Null,
    };
    let owner = fallback(
        &t["owner"],
        if t["bucket"] == "team" { "team" } else { "me" },
    );
    let bucket = if t["phase"] == "backlog" {
        json!(fallback(
            &t["bucket"],
            if owner == "team" { "team" } else { "must" }
        ))
    } else {
        t["bucket"].clone()
    };
    json!({"task_id":t["task_id"],"project_slug":t["project_slug"],"kind":kind,"priority":t["priority"],"severity":severity,"owner":owner,"bucket":bucket,"phase":t["phase"],"title":t["title"],"pr_url":t["pull_request"]["url"],"pull_requests":db::list(&t["pull_requests"]),"head_sha":t["pull_request"]["head_sha"],"depends_on":db::list(&t["depends_on"]),"has_migration":migration(t),"next_step":t["next_step"].as_str().filter(|x|!x.is_empty()),"updated_at":t["updated_at"]})
}

fn section(t: &V) -> usize {
    match group(t) {
        7 => 10,
        0 => 0,
        6 => 8,
        _ if t["kind"] == "bug" && (t["severity"] == "P0" || t["priority"] == "P0") => 1,
        _ if t["kind"] == "release" => 4,
        1 => 2,
        2 => 3,
        _ if t["kind"] == "bug" => 5,
        3 => 6,
        4 => 7,
        _ => 9,
    }
}
fn cell(text: &str) -> String {
    if text.trim().is_empty() {
        return "-".into();
    }
    text.trim()
        .replace('|', "\\|")
        .replace("\r\n", " ")
        .replace('\n', " ")
}
fn feedback(text: &str) -> String {
    static NL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\r\n]+").unwrap());
    NL.replace_all(text, " ")
        .chars()
        .map(|c| {
            if "&<>|\\`*_[]~!".contains(c) {
                format!("&#{};", c as u32)
            } else {
                c.to_string()
            }
        })
        .collect()
}
fn release(t: &V, rows: &[V]) -> String {
    let mut tasks = 0;
    let mut prs = 0;
    let mut dbs = 0;
    for x in rows {
        if x["phase"] == "merged_pending_release"
            && x["kind"] != "release"
            && x["project_slug"] == t["project_slug"]
            && (s(&x["release_id"]).is_empty() || x["release_id"] == t["task_id"])
        {
            tasks += 1;
            prs += urls(x).len();
            dbs += usize::from(x["has_migration"] == true);
        }
    }
    let note = if dbs > 0 {
        format!(" (含 {dbs} DB Migration)")
    } else {
        String::new()
    };
    let check = db::list(&t["checklist"]);
    format!(
        "{tasks} tasks / {prs} PRs{note} | {}/{}",
        check.iter().filter(|x| x["done"] == true).count(),
        check.len()
    )
}
fn links(t: &V) -> String {
    let prs = urls(t);
    if prs.is_empty() {
        return "-".into();
    }
    prs.iter()
        .map(|u| match u.rsplit_once("/pull/") {
            Some((_, n)) if n.parse::<u64>().is_ok() => format!("[#{n}]({u})"),
            _ => u.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}
type Documents = Vec<(String, String)>;
pub fn render(c: &Connection, rows: Vec<V>) -> Result<(Documents, V)> {
    render_with_archive(c, rows, None)
}
pub fn render_with_archive(
    c: &Connection,
    mut rows: Vec<V>,
    archived: Option<V>,
) -> Result<(Documents, V)> {
    let mut archive = db::values(
        c,
        "SELECT state FROM tasks WHERE archived ORDER BY task_id",
        [],
    )?;
    archive.extend(archived);
    let zone = chrono::FixedOffset::east_opt(28800).unwrap();
    let time = chrono::Utc::now()
        .with_timezone(&zone)
        .format("%F %R %:z")
        .to_string();
    for t in &mut rows {
        let info = summary(t);
        for k in ["kind", "severity", "bucket", "has_migration"] {
            t[k] = info[k].clone()
        }
    }
    let satisfied: HashSet<_> = archive
        .iter()
        .chain(rows.iter().filter(|t| {
            matches!(
                s(&t["phase"]),
                "completed" | "closed" | "archived" | "merged_pending_release"
            )
        }))
        .map(|x| s(&x["task_id"]))
        .collect();
    let mut groups: [Vec<&V>; 13] = Default::default();
    for t in &rows {
        let index = match (section(t), s(&t["bucket"])) {
            (10, "maybe") => 11,
            (10, "team") => 12,
            (i, _) => i,
        };
        groups[index].push(t)
    }
    let backlog: usize = groups[10..].iter().map(Vec::len).sum();
    let active = rows.len() - backlog;
    let mut board = vec![format!(
        "# Local Task Board (Auto-generated by `./scripts/zstack board`)\n\n> Scope: 统一代码开发任务、开发者 Bug 分诊与发版车次（常规巡检不建卡）。\n> Last rebuilt: {time} · Active: {active} · Backlog: {backlog} · Archived: {} · Backlog: [BACKLOG.md](./BACKLOG.md)\n",
        archive.len()
    )];
    let mut queue = vec![format!(
        "# Task Backlog (Auto-generated by `./scripts/zstack board`)\n\n> **由 `./scripts/zstack board` 自动生成** — 真实数据源为 `tasks/active/*/state.json`（`phase: \"backlog\"`），请通过看板 UI 或 `./scripts/zstack init-task --phase backlog` 维护，勿手动编辑本文件。\n> Last rebuilt: {time} · Backlog: {backlog} · Active Board: [BOARD.md](./BOARD.md)\n\n## My Queue（我亲自实施）\n\n> Orchestrator 推荐下一个任务时优先看 [BOARD.md](./BOARD.md) 和此区。\n"
    )];
    let labels = [
        "待拍板 (Needs Human)",
        "P0 严重缺陷 (P0 Bugs)",
        "开发中 (In Progress)",
        "复审中 (In Review)",
        "发版车次 (Releases)",
        "缺陷分诊池 (Bugs Triage)",
        "阻塞 (Blocked)",
        "待开工 (Intake)",
        "已合入待发布 / 待验收 (Merged Pending Release)",
        "其他状态 (Other)",
        "明确要做",
        "可能亲自做",
        "团队想法",
    ];
    for (i, mut items) in groups.into_iter().enumerate() {
        if matches!(i, 1 | 5 | 9) && items.is_empty() {
            continue;
        }
        let out = if i >= 10 { &mut queue } else { &mut board };
        if i == 12 {
            out.push("## Product / Team Ideas（产品想法 / 团队跟进）\n".into())
        }
        if i >= 10 {
            items.sort_by_key(|t| {
                ["P0", "P1", "P2", "P3", "-"]
                    .iter()
                    .position(|p| t["priority"] == *p)
                    .unwrap_or(9)
            });
            out.push(format!("### {}\n", labels[i]));
        } else {
            out.push(format!("## {} ({})\n", labels[i], items.len()))
        }
        if items.is_empty() {
            out.push("_空_\n".into());
            continue;
        }
        out.push(
            match i {
                4 => "| Task ID | Project | Phase | Title | Pending PRs | Checklist | Updated |",
                10.. => "| Task ID | Project | Pri | Title | Notes |",
                _ => "| Task ID | Project | Kind / Pri | Title | PRs | Next Step | Updated |",
            }
            .into(),
        );
        out.push(format!("{}|", "|---".repeat(if i >= 10 { 5 } else { 7 })));
        for t in items {
            let id = s(&t["task_id"]);
            let prefix = format!(
                "| [`{id}`](./active/{id}/state.json) | `{}` |",
                s(&t["project_slug"])
            );
            let title = if t["feedback_reply"].is_object() {
                feedback(s(&t["title"]))
            } else {
                cell(s(&t["title"]))
            };
            let mut seen = HashSet::new();
            let deps = db::list(&t["depends_on"])
                .iter()
                .map(|d| s(d).trim())
                .filter(|id| !id.is_empty() && !satisfied.contains(id) && seen.insert(*id))
                .collect::<Vec<_>>();
            let pri = fallback(&t["priority"], "-");
            let next = fallback(&t["next_step"], "-");
            let date = chrono::DateTime::parse_from_rfc3339(s(&t["updated_at"]))
                .map(|d| d.with_timezone(&zone).format("%F %R").to_string())
                .unwrap_or_else(|_| "-".into());
            if i >= 10 {
                let note = if deps.is_empty() {
                    next.into()
                } else {
                    format!("{next} [🔒 等待: {}]", deps.join(", "))
                };
                out.push(format!("{prefix} {pri} | `{title}` | {} |", cell(&note)))
            } else if i == 4 {
                out.push(format!(
                    "{prefix} `{}` | {title} | {} | {date} |",
                    s(&t["phase"]),
                    release(t, &rows)
                ))
            } else {
                let mut tags = vec![s(&t["kind"]), fallback(&t["severity"], pri)];
                if t["has_migration"] == true {
                    tags.push("DB")
                }
                if !deps.is_empty() {
                    tags.push("🔒")
                }
                out.push(format!(
                    "{prefix} `{}` | {title} | {} | {} | {date} |",
                    tags.join(" · "),
                    links(t),
                    cell(next)
                ))
            }
        }
        out.push(String::new());
    }
    let docs = vec![
        ("tasks/BOARD.md".into(), board.join("\n")),
        ("tasks/BACKLOG.md".into(), queue.join("\n")),
    ];
    Ok((
        docs,
        json!({"ok":true,"board":"tasks/BOARD.md","backlog":"tasks/BACKLOG.md","active":active,"backlog_count":backlog,"archived":archive.len()}),
    ))
}
pub fn rebuild(app: &App) -> Result<V> {
    let mut c = app.conn();
    let (files, result) = render(&c, rows(&c)?)?;
    write::project(&mut c, &app.root, files, None)?;
    Ok(result)
}
