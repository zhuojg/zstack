use crate::{V, db::list, group, s, urls};
use serde_json::json;
const SECTIONS: [(&str, &str); 7] = [
    ("needs_human", "待拍板 (Needs Human)"),
    ("in_progress", "开发中 (In Progress)"),
    ("in_review", "复审中 (In Review)"),
    ("blocked", "阻塞 (Blocked)"),
    ("intake", "待开工 (Intake)"),
    ("other", "其他 (Other)"),
    ("pending_release", "已合入待发布 (Pending Release)"),
];

pub fn print(rows: &[V], all: bool, json: bool) {
    let zone = chrono::FixedOffset::east_opt(28800).unwrap();
    let time = chrono::Utc::now()
        .with_timezone(&zone)
        .format("%F %R %:z")
        .to_string();
    let mut groups: [Vec<V>; 7] = Default::default();
    let mut backlog = 0;
    for t in rows {
        let Some(items) = groups.get_mut(group(t)) else {
            backlog += 1;
            continue;
        };
        let prs = urls(t)
            .into_iter()
            .map(|url| match url.rsplit_once("/pull/") {
                Some((_, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                    format!("#{n}")
                }
                _ => url.to_string(),
            })
            .collect::<Vec<_>>();
        let default = |k: &str| t[k].as_str().filter(|x| !x.is_empty()).unwrap_or("-");
        let mut next = default("next_step")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if next.encode_utf16().count() > 160 {
            next = String::from_utf16_lossy(&next.encode_utf16().take(157).collect::<Vec<_>>())
                + "...";
        }
        let updated = chrono::DateTime::parse_from_rfc3339(s(&t["updated_at"]))
            .map(|d| d.with_timezone(&zone).format("%F %R").to_string())
            .unwrap_or_else(|_| "-".into());
        items.push(json!({"task_id":t["task_id"],"project":t["project_slug"],"phase":t["phase"],"priority":default("priority"),"prs":prs,"title":t["title"],"next_step":next,"updated":updated}));
    }
    let pending = groups[6].len();
    let live = rows.len() - pending - backlog;
    if json {
        let mut out = json!({"generated_at":time,"live_count":live,"pending_release_count":pending,"backlog_count":backlog,"include_all":all,"groups":{}});
        for ((key, _), items) in SECTIONS.into_iter().zip(groups) {
            out["groups"][key] = V::Array(items)
        }
        println!("{out:#}");
        return;
    }
    println!(
        "# zstack Live Status ({time})\nLive: {live} · Pending Release: {pending} · Backlog: {backlog}"
    );
    for ((key, label), items) in SECTIONS.into_iter().zip(groups) {
        if items.is_empty() {
            continue;
        }
        if key == "pending_release" && !all {
            let brief = items
                .iter()
                .map(|t| {
                    let id = s(&t["task_id"]);
                    format!("{}({id})", t["prs"][0].as_str().unwrap_or(id))
                })
                .collect::<Vec<_>>()
                .join(", ");
            println!("\n## 已合入待发布 ({pending}) — pass `--all` for details\n- {brief}");
            continue;
        }
        println!("\n## {label} ({})", items.len());
        for t in items {
            let prs = list(&t["prs"]).iter().map(s).collect::<Vec<_>>().join(", ");
            let tag = if prs.is_empty() {
                String::new()
            } else {
                format!(" [{prs}]")
            };
            println!(
                "- **{}** (`{}` · {} · {}){tag} — {}\n  ↳ {} ({})",
                s(&t["task_id"]),
                s(&t["project"]),
                s(&t["phase"]),
                s(&t["priority"]),
                s(&t["title"]),
                s(&t["next_step"]),
                s(&t["updated"])
            );
        }
    }
}
