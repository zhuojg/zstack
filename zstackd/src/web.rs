use crate::{App, V, db, gate, s, ui, urls, write};
use futures_util::{Stream, stream};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast;
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{
        Body, Next, Router, RouterBuilderDiscoverExt, StatusCode,
        content::{
            Form, Json,
            sse::{Event as Push, KeepAlive, Sse},
        },
        error::{bad_request, forbidden, not_found},
        layer, page, path_param,
        request::{headers, uri},
        response::Response,
        route,
    },
    runtime::{Event, RuntimeLayer, Signal, connected, procedure, shard, signal},
    view::{View, class, component, emit, live, view},
};

pub fn router(app: App) -> Router {
    Router::builder()
        .with(app)
        .discover()
        .layer(RuntimeLayer::new())
        .build()
}

#[layer("/")]
async fn local_only(cx: &Cx, body: Body, next: Next<'_>) -> Result<Response> {
    let host = headers(cx)
        .get("host")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.split(':').next());
    if !matches!(host, Some("127.0.0.1" | "localhost")) {
        return Err(forbidden().into());
    }
    let mut res = next.run(cx, body).await?;
    res.headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    res.headers_mut()
        .insert("x-frame-options", "SAMEORIGIN".parse().unwrap());
    Ok(res)
}

fn asset(kind: &str, body: &'static str) -> Result<Response> {
    Ok(Response::builder()
        .header("Content-Type", kind)
        .body(Body::from(body))?)
}

#[route(GET "/topcoat.js")]
async fn runtime_js(cx: &Cx) -> Result<Response> {
    asset("text/javascript", include_str!("../vendor/topcoat.js"))
}

#[route(GET "/theme.css")]
async fn theme_css(cx: &Cx) -> Result<Response> {
    asset("text/css", include_str!("theme.css"))
}

#[route(GET "/theme.js")]
async fn theme_js(cx: &Cx) -> Result<Response> {
    asset("text/javascript", include_str!("theme.js"))
}

fn theme(cx: &Cx) -> Option<&'static str> {
    headers(cx)
        .get_all("cookie")
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .find_map(|pair| match pair.trim_start() {
            "zstack_theme=light" => Some("light"),
            "zstack_theme=dark" => Some("dark"),
            _ => None,
        })
}

#[component]
async fn theme_toggle(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <button type="button" id="theme-toggle" class="btn btn-icon"
                aria-label="Toggle theme" title="Toggle dark / light theme">
            <span class="theme-sun">icon(data: ui::ICON_SUN, size: 14)</span>
            <span class="theme-moon">icon(data: ui::ICON_MOON, size: 14)</span>
        </button>
        <script type="module" src="/theme.js"></script>
    })
}

#[route(GET "/api/events")]
async fn events(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Push>> + use<>>> {
    let rx = context::<App>(cx).changes.subscribe();
    let feed = stream::unfold((rx, true), |(mut rx, first)| async move {
        if !first && matches!(rx.recv().await, Err(broadcast::error::RecvError::Closed)) {
            return None;
        }
        Some((
            Ok(Push::new()
                .event(if first { "ready" } else { "refresh" })
                .data("sync")),
            (rx, false),
        ))
    });
    Ok(Sse::new(feed).keep_alive(KeepAlive::new()))
}

fn projects(app: &App) -> anyhow::Result<Vec<String>> {
    db::strings(&app.conn(), "SELECT slug FROM projects ORDER BY slug", [])
}

#[procedure("/rpc/create_task")]
pub async fn create_task_rpc(
    cx: &Cx,
    project_slug: String,
    task_id: String,
    title: String,
    priority: String,
    phase: String,
    next_step: String,
) -> Result<std::result::Result<String, String>> {
    let app = context::<App>(cx);
    if !app.write {
        return Err(forbidden().into());
    }
    let payload = json!({
        "project_slug": project_slug,
        "task_id": task_id,
        "title": title,
        "priority": priority,
        "phase": phase,
        "next_step": next_step,
    });
    match write::change(app, &payload, true) {
        Ok(()) => Ok(Ok(task_id)),
        Err(err) => Ok(Err(err.to_string())),
    }
}

#[procedure("/rpc/update_task")]
pub async fn update_task_rpc(
    cx: &Cx,
    task_id: String,
    phase: String,
    next_step: String,
) -> Result<std::result::Result<String, String>> {
    let app = context::<App>(cx);
    if !app.write {
        return Err(forbidden().into());
    }
    let payload = json!({
        "task_id": task_id,
        "phase": phase,
        "next_step": next_step,
    });
    match write::change(app, &payload, false) {
        Ok(()) => Ok(Ok("Saved".to_string())),
        Err(err) => Ok(Err(err.to_string())),
    }
}

#[procedure("/rpc/request_check")]
pub async fn request_check_rpc(
    cx: &Cx,
    task_id: String,
) -> Result<std::result::Result<String, String>> {
    let app = context::<App>(cx);
    if !app.write {
        return Err(forbidden().into());
    }
    send_action(app, json!({"task_id":task_id,"kind":"check_status"})).await
}

#[procedure("/rpc/edit_task")]
pub async fn edit_task_rpc(
    cx: &Cx,
    task_id: String,
    phase: String,
    next_step: String,
    priority: String,
) -> Result<std::result::Result<String, String>> {
    let app = context::<App>(cx);
    if !app.write {
        return Err(forbidden().into());
    }
    Ok(write::change(
        app,
        &json!({"task_id":task_id,"priority":priority,"phase":phase,"next_step":next_step}),
        false,
    )
    .map(|()| "Saved".into())
    .map_err(|e| e.to_string()))
}

#[procedure("/rpc/set_phase")]
pub async fn set_phase_rpc(
    cx: &Cx,
    task_id: String,
    phase: String,
) -> Result<std::result::Result<String, String>> {
    let app = context::<App>(cx);
    if !app.write {
        return Err(forbidden().into());
    }
    Ok(
        write::change(app, &json!({"task_id":task_id,"phase":phase}), false)
            .map(|()| "Phase updated".into())
            .map_err(|e| e.to_string()),
    )
}

#[procedure("/rpc/task_action")]
pub async fn task_action_rpc(
    cx: &Cx,
    task_id: String,
    kind: String,
    pr_url: String,
    head_sha: String,
) -> Result<std::result::Result<String, String>> {
    let app = context::<App>(cx);
    if !app.write {
        return Err(forbidden().into());
    }
    send_action(
        app,
        json!({"task_id":task_id,"kind":kind,"pr_url":pr_url,"head_sha":head_sha}),
    )
    .await
}

async fn send_action(app: &App, payload: V) -> Result<std::result::Result<String, String>> {
    let act = match write::enqueue(app, payload, false) {
        Ok(Some(a)) => a,
        Ok(None) => return Ok(Ok("Already queued".to_string())),
        Err(err) => return Ok(Err(err.to_string())),
    };
    if let Err(err) = crate::outbox::dispatch(app, &act).await {
        return Ok(Err(err.to_string()));
    }
    let delivery = db::values(
        &app.conn(),
        "SELECT data FROM inbox_actions WHERE id=?",
        [s(&act["id"])],
    )
    .ok()
    .and_then(|mut rows| rows.pop())
    .map(|row| s(&row["delivery"]).to_string())
    .filter(|d| !d.is_empty())
    .unwrap_or_else(|| "local-inbox".to_string());
    Ok(Ok(format!("Action recorded · delivery={delivery}")))
}

#[procedure("/rpc/sync_now")]
async fn sync_now(cx: &Cx) -> Result<std::result::Result<String, String>> {
    let app = context::<App>(cx).clone();
    Ok(tokio::task::spawn_blocking(move || {
        let _lock = app.sync_locked().map_err(|e| e.to_string())?;
        app.notify();
        Ok("Synced".to_string())
    })
    .await
    .map_err(std::io::Error::other)?)
}

#[shard("/shards/telemetry")]
async fn telemetry(cx: &Cx, tab: String, tab_sig: Signal<String>) -> Result<impl View> {
    Ok(live! {
        let app = context::<App>(cx);
        let mut changed = app.changes.subscribe();
        loop {
            let m = ui::metrics(&app.conn()).map_err(std::io::Error::other)?;
            let sig_h = tab_sig.clone();
            let sig_p = tab_sig.clone();
            let sig_r = tab_sig.clone();
            let sig_c = tab_sig.clone();
            let next_h = if tab == "Needs Human" { "Focus" } else { "Needs Human" }.to_owned();
            let next_p = if tab == "In Progress" { "Focus" } else { "In Progress" }.to_owned();
            let next_r = if tab == "In Review" { "Focus" } else { "In Review" }.to_owned();
            let next_c = if tab == "Triage" { "Focus" } else { "Triage" }.to_owned();
            let token = emit! {
                <nav class="summary-strip" aria-label="Mission summary">
                    <button
                        type="button"
                        class=(class!("summary-item", "warn" if m.human > 0, "active" if tab == "Needs Human"))
                        title="Filter Needs Human tasks"
                        @click=$(|_e| sig_h.set(next_h.clone()))
                    >
                        if m.human > 0 {
                            <span class="dot dot-warn"></span>
                        }
                        <strong class="mono">(m.human)</strong>
                        <span>"Needs Human"</span>
                    </button>
                    <span class="summary-sep" aria-hidden="true">"·"</span>
                    <button
                        type="button"
                        class=(class!("summary-item", "active" if tab == "In Progress"))
                        title="Filter In Progress tasks"
                        @click=$(|_e| sig_p.set(next_p.clone()))
                    >
                        <strong class="mono">(m.in_progress)</strong>
                        <span>"In Progress"</span>
                    </button>
                    <span class="summary-sep" aria-hidden="true">"·"</span>
                    <button
                        type="button"
                        class=(class!("summary-item", "active" if tab == "In Review"))
                        title="Filter In Review tasks"
                        @click=$(|_e| sig_r.set(next_r.clone()))
                    >
                        <strong class="mono">(m.in_review)</strong>
                        <span>"In Review"</span>
                    </button>
                    if m.conflicts > 0 {
                        <span class="summary-sep" aria-hidden="true">"·"</span>
                        <button
                            type="button"
                            class=(class!("summary-item", "danger", "active" if tab == "Triage"))
                            title="View PR conflicts & triage items"
                            @click=$(|_e| sig_c.set(next_c.clone()))
                        >
                            <span class="dot dot-danger"></span>
                            <strong class="mono">(m.conflicts)</strong>
                            <span>(if m.conflicts == 1 { "Conflict" } else { "Conflicts" })</span>
                        </button>
                    }
                </nav>
            }?;
            if !connected(cx) {
                break Ok(token);
            }
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {},
                event = changed.recv() => if matches!(event, Err(broadcast::error::RecvError::Closed)) { break Ok(token) }
            }
        }
    })
}

#[shard("/shards/live-badge")]
async fn live_badge(cx: &Cx) -> Result<impl View> {
    Ok(live! {
        let is_live = connected(cx);
        let mut changed = context::<App>(cx).changes.subscribe();
        loop {
            let token = emit! {
                <span class=(if is_live { "status-pill live" } else { "status-pill" })>
                    <span class=(if is_live { "dot dot-live" } else { "dot" })></span>
                    (if is_live { "Live" } else { "Sync" })
                </span>
            }?;
            if !is_live || matches!(changed.recv().await, Err(broadcast::error::RecvError::Closed)) {
                break Ok(token)
            }
        }
    })
}

#[route(GET "/board-url.js")]
async fn board_url_js(cx: &Cx) -> Result<Response> {
    asset("text/javascript", include_str!("board-url.js"))
}

fn board_filters(query: &str, projects: &[String]) -> (String, String, String) {
    let mut tab = "Focus";
    let mut project = String::new();
    let mut q = String::new();
    // Skip malformed escapes per field so other valid filters survive.
    for (key, value) in query.split('&').filter_map(|field| {
        if field.split('%').skip(1).any(|part| {
            !part
                .as_bytes()
                .get(..2)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        }) {
            return None;
        }
        form_urlencoded::parse(field.as_bytes()).next()
    }) {
        match key.as_ref() {
            "tab" => {
                tab = ui::TAB_NAMES
                    .into_iter()
                    .chain(["Triage", "All"])
                    .find(|name| name.to_ascii_lowercase().replace(' ', "-") == value)
                    .unwrap_or("Focus");
            }
            "project" if projects.iter().any(|slug| slug == &value) => project = value.into_owned(),
            "q" if value.len() <= 1024
                && !value.contains([char::REPLACEMENT_CHARACTER, '\0', '\r', '\n']) =>
            {
                q = value.into_owned()
            }
            _ => {}
        }
    }
    (tab.to_owned(), project, q)
}

#[page("/")]
async fn home(cx: &Cx) -> Result<impl View> {
    let app = context::<App>(cx);
    let enabled = app.write;
    let projects = projects(app).map_err(std::io::Error::other)?;
    let default_project = projects.first().cloned().unwrap_or_default();

    let theme = theme(cx);
    let (tab, project, q) = board_filters(uri(cx).query().unwrap_or_default(), &projects);
    let q = signal(cx, || q);
    let project = signal(cx, || project);
    let tab = signal(cx, || tab);
    let selected = signal(cx, String::new);
    let help = signal(cx, || false);
    let syncing = signal(cx, || false);
    let sync_msg = signal(cx, String::new);
    let create_open = signal(cx, || false);

    let new_proj = signal(cx, || default_project);
    let new_id = signal(cx, String::new);
    let new_title = signal(cx, String::new);
    let new_prio = signal(cx, || "P1".to_owned());
    let new_phase = signal(cx, || "intake".to_owned());
    let new_next = signal(cx, String::new);
    let new_busy = signal(cx, || false);
    let new_err = signal(cx, String::new);

    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" class=(theme)>
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>"zstackd · Mission Control"</title>
                <link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='8' fill='%2309090b'/%3E%3Ctext x='16' y='22' text-anchor='middle' fill='%23fff' font-family='ui-monospace,monospace' font-size='18' font-weight='700'%3EZ%3C/text%3E%3C/svg%3E">
                <link rel="stylesheet" href="/theme.css">
                <script type="module" src="/topcoat.js" data-topcoat-usize-bits=(usize::BITS)></script>
                <script type="module" src="/board-url.js"></script>
            </head>
            <body
                @keydown=$(|e: Event| {
                    if e.key == "Escape" {
                        if help.get() {
                            help.set(false);
                        } else if create_open.get() {
                            create_open.set(false);
                        } else if !selected.get().is_empty() {
                            selected.set("".to_owned());
                        } else {
                            raw!("document.getElementById('search-input')?.blur()");
                        }
                    } else if !create_open.get() {
                        if selected.get().is_empty() {
                            let command = if e.meta_key { true } else { e.ctrl_key };
                            if command {
                                if e.key == "k" {
                                    e.prevent_default();
                                    help.set(false);
                                    raw!("document.getElementById('search-input')?.focus()");
                                }
                            } else if raw!("cx.hydrate(!document.activeElement?.matches('input,textarea,select,[contenteditable]'))", false) {
                                if e.key == "?" {
                                    help.toggle();
                                } else if !help.get() {
                                    let down = if e.key == "j" { true } else { e.key == "ArrowDown" };
                                    let up = if e.key == "k" { true } else { e.key == "ArrowUp" };
                                    let moving = if down { true } else { up };
                                    if e.key == "/" {
                                        e.prevent_default();
                                        raw!("document.getElementById('search-input')?.focus()");
                                    } else if moving {
                                        e.prevent_default();
                                        raw!("const rows=Array.from(document.querySelectorAll('.task-row')); const i=rows.indexOf(document.activeElement); rows[${down}.dehydrate() ? Math.min(i+1,rows.length-1) : i<0 ? rows.length-1 : Math.max(0,i-1)]?.focus()");
                                    } else if e.key == "c" {
                                        if enabled {
                                            new_err.set("".to_owned());
                                            create_open.set(true);
                                        }
                                    } else if e.key == "1" { tab.set("Focus".to_owned()); }
                                    else if e.key == "2" { tab.set("Needs Human".to_owned()); }
                                    else if e.key == "3" { tab.set("In Progress".to_owned()); }
                                    else if e.key == "4" { tab.set("In Review".to_owned()); }
                                    else if e.key == "5" { tab.set("Pending Release".to_owned()); }
                                    else if e.key == "6" { tab.set("Backlog".to_owned()); }
                                    else if e.key == "7" { tab.set("Archived".to_owned()); }
                                    else if e.key == "8" { tab.set("All".to_owned()); }
                                    else if e.key == "9" { tab.set("Triage".to_owned()); }
                                }
                            }
                        }
                    }
                })
            >
                <header class="topbar">
                    <div class="topbar-inner">
                        <div class="topbar-left">
                            <a class="brand" href="/">
                                <span class="brand-mark">"Z"</span>
                                <span class="brand-name">"zstackd"</span>
                            </a>
                            live_badge()
                        </div>

                        <div class="topbar-center">
                            telemetry(tab: $(tab.get()), tab_sig: tab.clone())
                        </div>

                        <div class="topbar-right">
                            <div class="search-wrap">
                                <span class="search-icon" aria-hidden="true">
                                    icon(data: ui::ICON_SEARCH, size: 13)
                                </span>
                                <input
                                    id="search-input"
                                    class="search-input"
                                    type="search" autocomplete="off"
                                    placeholder="Search…"
                                    aria-label="Search tasks"
                                    :value=$(q.get())
                                    @input=$(|e: Event| q.set(e.target.value))
                                >
                                <span class="kbd-hint" :hidden=$(!q.get().is_empty())>"/"</span>
                                <button
                                    type="button"
                                    class="search-clear"
                                    aria-label="Clear search"
                                    :hidden=$(q.get().is_empty())
                                    @click=$(|_e| q.set("".to_owned()))
                                >
                                    icon(data: ui::ICON_CLOSE, size: 11)
                                </button>
                            </div>
                            <button
                                type="button"
                                class="btn btn-icon"
                                aria-label="Sync Now"
                                title="Sync Now"
                                :disabled=$(syncing.get())
                                @click=$(async |_e| {
                                    syncing.set(true);
                                    sync_msg.set("".to_owned());
                                    let res = sync_now().await;
                                    syncing.set(false);
                                    if res.is_err() {
                                        sync_msg.set(res.unwrap_err());
                                    }
                                })
                            >
                                icon(data: ui::ICON_REFRESH, size: 13)
                            </button>
                            <button
                                type="button"
                                class="btn btn-icon"
                                aria-label="Keyboard shortcuts"
                                title="Keyboard shortcuts (?)"
                                @click=$(|_e| help.toggle())
                            >"?"</button>
                            if enabled {
                                <button
                                    type="button"
                                    class="btn btn-primary btn-sm"
                                    @click=$(|_e| {
                                        new_err.set("".to_owned());
                                        create_open.set(true);
                                    })
                                >
                                    icon(data: ui::ICON_PLUS, size: 13)
                                    "New Task"
                                </button>
                            } else {
                                <span class="ro-pill" title="Restart with --write to enable changes">
                                    icon(data: ui::ICON_LOCK, size: 11)
                                    "Read-only"
                                </span>
                            }
                            theme_toggle()
                        </div>
                    </div>
                </header>

                <main class="container">
                    <dialog class="modal-backdrop" :open=$(help.get()) aria-label="Keyboard shortcuts" @click=$(|_e| help.set(false))>
                        <div class="modal-card shortcuts" @click=$(|e: Event| e.stop_propagation())>
                            <div class="modal-head">
                                <strong>"Keyboard shortcuts"</strong>
                                <button type="button" class="btn btn-sm" @click=$(|_e| help.set(false))>"Esc"</button>
                            </div>
                            for (key, label) in [
                                ("J / K · ↓ / ↑", "Move between tasks"),
                                ("Enter", "Open focused task"),
                                ("1 – 9", "Switch views"),
                                ("/ · ⌘K · Ctrl K", "Focus search"),
                                ("C", "Create task · write mode"),
                                ("Esc", "Dismiss or leave search"),
                                ("?", "Toggle shortcuts"),
                            ] {
                                <div class="shortcut"><span>(label)</span><kbd>(key)</kbd></div>
                            }
                        </div>
                    </dialog>

                    <div role="alert" class="feedback err" style="margin-bottom:10px" :hidden=$(sync_msg.get().is_empty())>
                        $(sync_msg.get())
                    </div>

                    <div class="board-shell" :inert=$(help.get())
                        :data-tab=$(tab.get())
                        :data-project=$(project.get())
                        :data-q=$(q.get())
                        @restore=$(|_e| {
                            tab.set(raw!("cx.hydrate(history.state.board.tab)", String::new()));
                            project.set(raw!("cx.hydrate(history.state.board.project)", String::new()));
                            q.set(raw!("cx.hydrate(history.state.board.q)", String::new()));
                        })
                    >
                        if !projects.is_empty() {
                            <div class="project-dock" role="group" aria-label="Filter by project">
                                <button
                                    type="button"
                                    :class=$(if project.get().is_empty() { "pill active" } else { "pill" })
                                    @click=$(|_e| project.set("".to_owned()))
                                >
                                    "All"
                                </button>
                                for p in &projects {
                                    let slug = p.clone();
                                    let slug_cmp = p.clone();
                                    <button
                                        type="button"
                                        :class=$(if project.get() == slug_cmp { "pill active" } else { "pill" })
                                        @click=$(|_e| project.set(slug.clone()))
                                    >
                                        (p)
                                    </button>
                                }
                            </div>
                        }
                        results(
                            query: $(q.get()),
                            project: $(project.get()),
                            tab: $(tab.get()),
                            tab_sig: tab.clone(),
                            selected: selected.clone(),
                        )
                    </div>
                </main>

                <dialog
                    class="drawer-backdrop"
                    aria-label="Task details"
                    :open=$(!selected.get().is_empty())
                    @click=$(|_e| selected.set("".to_owned()))
                >
                    <aside class="drawer-panel" @click=$(|e: Event| e.stop_propagation())>
                        detail_drawer(task_id: $(selected.get()), selected: selected.clone())
                    </aside>
                </dialog>

                if enabled {
                    <dialog
                        class="modal-backdrop"
                        aria-label="Create new task"
                        :open=$(create_open.get())
                        @click=$(|_e| create_open.set(false))
                    >
                        <div class="modal-card" @click=$(|e: Event| e.stop_propagation())>
                            <div class="modal-head">
                                <span style="font-size:14px;font-weight:600">"New Task"</span>
                                <button
                                    type="button"
                                    class="btn btn-icon"
                                    aria-label="Close modal"
                                    @click=$(|_e| create_open.set(false))
                                >
                                    icon(data: ui::ICON_CLOSE, size: 13)
                                </button>
                            </div>
                            <div class="modal-body">
                                <div class="field-row-3">
                                    <div class="field">
                                        <label class="eyebrow">"Project"</label>
                                        <select
                                            class="input mono"
                                            :value=$(new_proj.get())
                                            @change=$(|e: Event| new_proj.set(e.target.value))
                                        >
                                            for p in &projects {
                                                <option value=(p)>(p)</option>
                                            }
                                        </select>
                                    </div>
                                    <div class="field">
                                        <label class="eyebrow">"Priority"</label>
                                        <select
                                            class="input mono"
                                            :value=$(new_prio.get())
                                            @change=$(|e: Event| new_prio.set(e.target.value))
                                        >
                                            <option value="P0">"P0"</option>
                                            <option value="P1" selected=(true)>"P1"</option>
                                            <option value="P2">"P2"</option>
                                        </select>
                                    </div>
                                    <div class="field">
                                        <label class="eyebrow">"Start In"</label>
                                        <select
                                            class="input mono"
                                            :value=$(new_phase.get())
                                            @change=$(|e: Event| new_phase.set(e.target.value))
                                        >
                                            <option value="intake">"intake"</option>
                                            <option value="backlog">"backlog"</option>
                                        </select>
                                    </div>
                                </div>
                                <div class="field">
                                    <label class="eyebrow">"Task ID"</label>
                                    <input
                                        class="input mono"
                                        placeholder="e.g. zstack-fix-sse-reconnect"
                                        :value=$(new_id.get())
                                        @input=$(|e: Event| new_id.set(e.target.value))
                                    >
                                </div>
                                <div class="field">
                                    <label class="eyebrow">"Title"</label>
                                    <input
                                        class="input"
                                        placeholder="Concise summary of the task"
                                        :value=$(new_title.get())
                                        @input=$(|e: Event| new_title.set(e.target.value))
                                    >
                                </div>
                                <div class="field">
                                    <label class="eyebrow">"Next Step"</label>
                                    <textarea
                                        class="input"
                                        placeholder="Immediate next concrete action…"
                                        :value=$(new_next.get())
                                        @input=$(|e: Event| new_next.set(e.target.value))
                                    ></textarea>
                                </div>
                                <div class="feedback err" :hidden=$(new_err.get().is_empty())>
                                    $(new_err.get())
                                </div>
                            </div>
                            <div class="modal-foot">
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    @click=$(|_e| create_open.set(false))
                                >
                                    "Cancel"
                                </button>
                                <button
                                    type="button"
                                    class="btn btn-primary btn-sm"
                                    :disabled=$(new_busy.get())
                                    @click=$(async |_e| {
                                        new_busy.set(true);
                                        new_err.set("".to_owned());
                                        let res = create_task_rpc(
                                            new_proj.get(),
                                            new_id.get(),
                                            new_title.get(),
                                            new_prio.get(),
                                            new_phase.get(),
                                            new_next.get(),
                                        )
                                        .await;
                                        new_busy.set(false);
                                        if res.is_ok() {
                                            let created_id = res.unwrap();
                                            new_id.set("".to_owned());
                                            new_title.set("".to_owned());
                                            new_next.set("".to_owned());
                                            create_open.set(false);
                                            selected.set(created_id);
                                        } else {
                                            new_err.set(res.unwrap_err());
                                        }
                                    })
                                >
                                    "Create task"
                                </button>
                            </div>
                        </div>
                    </dialog>
                }
            </body>
        </html>
    })
}

fn section_meta(name: &str) -> (&'static str, &'static str, &'static str) {
    match name {
        "Needs Human" => ("dot dot-warn", "attention", "待拍板"),
        "In Progress" => ("dot dot-pulse", "", "进行中"),
        "In Review" => ("dot dot-ring", "", "复审中"),
        "Pending Release" => ("dot dot-live", "", ""),
        _ => ("dot", "", ""),
    }
}

#[shard("/shards/tasks")]
async fn results(
    cx: &Cx,
    query: String,
    project: String,
    tab: String,
    tab_sig: Signal<String>,
    selected: Signal<String>,
) -> Result<impl View> {
    if query.len() > 1024 {
        return Err(bad_request("query too long").into());
    }
    Ok(live! {
        let app = context::<App>(cx);
        let mut changed = app.changes.subscribe();
        loop {
            let all_rows = {
                let c = app.conn();
                let mut rows = db::search(&c, &query, &project, true).map_err(std::io::Error::other)?;
                crate::pr::enrich(&c, &mut rows).map_err(std::io::Error::other)?;
                rows
            };
            let mut counts = [0usize; 6];
            for t in &all_rows {
                let name = ui::tab_name(t);
                if let Some(i) = ui::TAB_NAMES.iter().position(|n| *n == name) {
                    counts[i] += 1;
                }
            }
            let focus_count = counts[0] + counts[1] + counts[2];
            let total_count = all_rows.len();
            let is_focus = tab == "Focus" || tab == "Live";

            let mut filtered = Vec::new();
            for t in all_rows {
                let name = ui::tab_name(&t);
                let idx = ui::TAB_NAMES.iter().position(|n| *n == name).unwrap_or(1);
                if (tab == "Triage" && ui::needs_attention(&t))
                    || tab == "All"
                    || tab == name
                    || (is_focus && (!query.is_empty() || idx < 3))
                {
                    filtered.push(t);
                }
            }

            let sections: Vec<(&'static str, Vec<V>)> = if is_focus && query.is_empty() {
                let mut needs = Vec::new();
                let mut progress = Vec::new();
                let mut review = Vec::new();
                for t in filtered {
                    match ui::tab_name(&t) {
                        "Needs Human" => needs.push(t),
                        "In Review" => review.push(t),
                        _ => progress.push(t),
                    }
                }
                let mut secs = Vec::new();
                if !needs.is_empty() {
                    secs.push(("Needs Human", needs));
                }
                if !progress.is_empty() {
                    secs.push(("In Progress", progress));
                }
                if !review.is_empty() {
                    secs.push(("In Review", review));
                }
                secs
            } else {
                let heading = if is_focus && !query.is_empty() {
                    "Search Matches"
                } else {
                    match tab.as_str() {
                        "Needs Human" => "Needs Human",
                        "In Progress" => "In Progress",
                        "In Review" => "In Review",
                        "Pending Release" => "Pending Release",
                        "Backlog" => "Backlog",
                        "Archived" => "Archived",
                        "Triage" => "Triage",
                        _ => "All Tasks",
                    }
                };
                if filtered.is_empty() {
                    Vec::new()
                } else {
                    vec![(heading, filtered)]
                }
            };

            let tab_defs: [(&str, usize, bool); 5] = [
                ("Focus", focus_count, is_focus),
                ("Pending Release", counts[3], tab == "Pending Release"),
                ("Backlog", counts[4], tab == "Backlog"),
                ("Archived", counts[5], tab == "Archived"),
                ("All", total_count, tab == "All"),
            ];
            let slice_filter = match tab.as_str() {
                "Needs Human" | "In Progress" | "In Review" | "Triage" => Some(tab.clone()),
                _ => None,
            };
            let shown_total: usize = sections.iter().map(|(_, rows)| rows.len()).sum();

            let tab_sig_loop = tab_sig.clone();
            let tab_sig_reset = tab_sig.clone();
            let selected_loop = selected.clone();

            let token = emit! {
                <div class="tabbar">
                    <nav class="tabs" aria-label="Views">
                        for (label, count, active) in tab_defs {
                            let target = label.to_owned();
                            let tab_sig_btn = tab_sig_loop.clone();
                            <button
                                type="button"
                                class=(class!("tab", "active" if active))
                                data-selected=(active)
                                @click=$(|_e| tab_sig_btn.set(target.clone()))
                            >
                                (label)
                                <span class="tab-count">(count)</span>
                            </button>
                        }
                        if let Some(active_slice) = slice_filter {
                            <button
                                type="button"
                                class="slice-chip"
                                title="Clear filter and return to Focus"
                                @click=$(|_e| tab_sig_reset.set("Focus".to_owned()))
                            >
                                (active_slice)
                                icon(data: ui::ICON_CLOSE, size: 10)
                            </button>
                        }
                        if !query.is_empty() {
                            <span class="match-count mono">
                                (shown_total)" matches"
                            </span>
                        }
                    </nav>
                </div>

                if sections.is_empty() {
                    <div class="empty">"No tasks in this view."</div>
                } else {
                    for (heading, rows) in sections {
                        let (dot_cls, list_cls, hint_zh) = section_meta(heading);
                        <section class="section">
                            <div class="section-head">
                                <div class="section-title-wrap">
                                    <span class=(dot_cls)></span>
                                    <span class="section-title">(heading)</span>
                                    if !hint_zh.is_empty() {
                                        <span class="section-hint">(hint_zh)</span>
                                    }
                                    <span class="section-count">(rows.len())</span>
                                </div>
                            </div>
                            <div class=(class!("task-list", list_cls))>
                                #[key(s(&task["task_id"]))]
                                for task in rows {
                                    ui::task_row(task: task, selected: selected_loop.clone())
                                }
                            </div>
                        </section>
                    }
                }
            }?;

            if !connected(cx) {
                break Ok(token);
            }
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {},
                event = changed.recv() => if matches!(event, Err(broadcast::error::RecvError::Closed)) { break Ok(token) }
            }
        }
    })
}

#[shard("/shards/detail")]
async fn detail_drawer(cx: &Cx, task_id: String, selected: Signal<String>) -> Result<impl View> {
    Ok(live! {
        if task_id.is_empty() {
            return emit! { <div hidden=(true)></div> };
        }
        let app = context::<App>(cx);
        let mut changed = app.changes.subscribe();
        loop {
            let sel_loop = selected.clone();
            let token = match details(app, &task_id) {
                Ok(d) => emit! {
                    ui::task_detail_body(detail: d, selected: Some(sel_loop))
                }?,
                Err(_) => emit! {
                    <div class="drawer-head">
                        <span class="eyebrow">"Task not found"</span>
                        <button
                            type="button"
                            class="btn btn-icon"
                            aria-label="Close drawer"
                            @click=$(|_e| sel_loop.set("".to_owned()))
                        >
                            icon(data: ui::ICON_CLOSE, size: 14)
                        </button>
                    </div>
                    <div class="drawer-body">
                        <div class="empty">"Task \"" (task_id.clone()) "\" could not be loaded."</div>
                    </div>
                }?,
            };
            if !connected(cx) {
                break Ok(token);
            }
            match changed.recv().await {
                Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break Ok(token),
            }
        }
    })
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Query {
    q: String,
    project: String,
    id: String,
}

#[route(GET "/api/search")]
async fn search(cx: &Cx, Form(q): Form<Query>) -> Result<Json<V>> {
    Ok(Json(json!(
        db::search(&context::<App>(cx).conn(), &q.q, &q.project, true)
            .map_err(std::io::Error::other)?
    )))
}

fn details(app: &App, id: &str) -> anyhow::Result<V> {
    let c = app.conn();
    let mut task = db::state(&c, id)?;
    crate::pr::enrich(&c, std::slice::from_mut(&mut task))?;
    let archived = c
        .prepare("SELECT 1 FROM tasks WHERE archived AND task_id=?")?
        .exists([id])?;
    let editable = app.write && !archived && task["markdown_only"] != true;
    let gate = gate::check(&c, &task)
        .unwrap_or(json!({"eligible":false,"errors":["unregistered project"]}));
    let receipts = db::values(
        &c,
        "SELECT json_object('path',path,'status',json_extract(data,'$.status'),'role',json_extract(data,'$.role'),'ts',coalesce(json_extract(data,'$.ts'),modified),'step',json_extract(data,'$.step_id')) FROM task_receipts WHERE task_id=? ORDER BY path",
        [id],
    )?;
    let mut timeline = db::values(
        &c,
        "SELECT data FROM task_events WHERE task_id=? AND json_extract(data,'$.type') IS NOT 'idempotency_key_issued'",
        [id],
    )?;
    for a in db::values(
        &c,
        "SELECT data FROM inbox_actions WHERE json_extract(data,'$.task_id')=?",
        [id],
    )? {
        if !timeline.iter().any(|x| x["action_id"] == a["id"]) {
            timeline.push(a)
        }
    }
    timeline.extend(receipts.iter().cloned());
    timeline.sort_by(|a, b| s(&b["ts"]).cmp(s(&a["ts"])));
    let mut prs = vec![];
    for u in urls(&task) {
        if u.starts_with("https://github.com/") {
            let cache = db::values(&c, "SELECT data FROM github_pr_cache WHERE url=?", [u])?;
            let snap = db::list(&task["snapshots"]).iter().find(|p| p["url"] == u);
            prs.push(json!({"url":u,"status":snap.or(cache.first()),"snapshot":snap}))
        }
    }
    Ok(json!({
        "task": task,
        "archived": archived,
        "editable": editable,
        "gate": gate,
        "receipts": receipts,
        "timeline": timeline,
        "prs": prs,
    }))
}

#[route(GET "/api/detail")]
async fn detail(cx: &Cx, Form(q): Form<Query>) -> Result<Json<V>> {
    Ok(Json(details(context(cx), &q.id).map_err(|_| not_found())?))
}

#[page("/task")]
async fn task_page(cx: &Cx, Form(q): Form<Query>) -> Result<impl View> {
    render_task(cx, &q.id)
}

path_param!(task_id);

#[page("/tasks/{task_id}")]
async fn task_by_id(cx: &Cx) -> Result<impl View> {
    render_task(cx, task_id(cx))
}

fn render_task<'a>(cx: &'a Cx, id: &str) -> Result<impl View + use<'a>> {
    let d = details(context(cx), id).map_err(|_| not_found())?;
    let title = format!("{} · zstackd", s(&d["task"]["title"]));
    let theme = theme(cx);
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" class=(theme)>
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>(title)</title>
                <link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='8' fill='%2309090b'/%3E%3Ctext x='16' y='22' text-anchor='middle' fill='%23fff' font-family='ui-monospace,monospace' font-size='18' font-weight='700'%3EZ%3C/text%3E%3C/svg%3E">
                <link rel="stylesheet" href="/theme.css">
                <script type="module" src="/topcoat.js" data-topcoat-usize-bits=(usize::BITS)></script>
            </head>
            <body>
                <header class="topbar">
                    <div class="topbar-inner">
                        <a class="brand" href="/">
                            <span class="brand-mark">"Z"</span>
                            <span class="brand-name">"zstackd"</span>
                            <span class="brand-sep">"/"</span>
                            <span class="brand-sub">"← Mission Control"</span>
                        </a>
                        <div class="topbar-right">
                            theme_toggle()
                        </div>
                    </div>
                </header>
                <main class="standalone-shell">
                    <div class="standalone-card">
                        ui::task_detail_body(detail: d, selected: None)
                    </div>
                </main>
            </body>
        </html>
    })
}

fn writer(cx: &Cx) -> Result<&App> {
    let app = context::<App>(cx);
    if !app.write || headers(cx).get("x-zstackd").is_none_or(|h| h != "1") {
        return Err(forbidden().into());
    }
    Ok(app)
}

#[route(POST "/api/tasks")]
async fn create(cx: &Cx, Json(v): Json<V>) -> Result<Json<V>> {
    write::change(writer(cx)?, &v, true).map_err(|_| bad_request("invalid or duplicate task"))?;
    Ok(Json(json!({"ok":true})))
}

#[route(POST "/api/phase")]
async fn update(cx: &Cx, Json(v): Json<V>) -> Result<Json<V>> {
    write::change(writer(cx)?, &v, false).map_err(|_| bad_request("phase update failed"))?;
    Ok(Json(json!({"ok":true})))
}

#[route(POST "/api/actions")]
async fn post_action(cx: &Cx, Json(v): Json<V>) -> Result<Json<V>> {
    let app = action_writer(cx)?;
    let kind = match s(&v["kind"]) {
        "request_check" | "" => "check_status",
        "decision" if v["decision"] == "approve_merge" => "approve_merge",
        k => k,
    };
    let mut fields =
        json!({"task_id":v["task_id"],"kind":kind,"pr_url":v["pr_url"],"head_sha":v["head_sha"]});
    for key in [
        "project_slug",
        "priority",
        "severity",
        "mode",
        "title",
        "pr_number",
        "note",
    ] {
        fields[key] = v[key].clone();
    }
    if kind == "decision" {
        fields["decision"] = v["decision"].clone();
    }
    if let Some(key) = v["event_key"].as_str() {
        if key.is_empty() || key.len() > 256 || key.starts_with("github_") {
            return Err(bad_request("invalid event_key").into());
        }
        fields["event_key"] = json!(key);
    }
    let action = write::enqueue(app, fields, false).map_err(|_| bad_request("invalid action"))?;
    let row = if let Some(action) = action {
        crate::outbox::dispatch(app, &action)
            .await
            .map_err(std::io::Error::other)?
    } else {
        db::values(
            &app.conn(),
            "SELECT data FROM inbox_actions WHERE json_extract(data,'$.event_key')=?",
            [s(&v["event_key"])],
        )
        .map_err(std::io::Error::other)?
        .pop()
        .ok_or_else(not_found)?
    };
    Ok(action_response(row))
}

fn action_response(mut row: V) -> Json<V> {
    row.as_object_mut().unwrap().shift_remove("signature");
    let action = row.clone();
    row["ok"] = json!(true);
    row["action"] = action;
    Json(row)
}

path_param!(action_id);

#[route(POST "/api/actions/{action_id}/retry")]
async fn retry_action(cx: &Cx, Json(_): Json<V>) -> Result<(StatusCode, Json<V>)> {
    let app = action_writer(cx)?;
    let id = action_id(cx);
    if !id.starts_with("act-") || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return Err(bad_request("invalid action id").into());
    }
    let action = crate::outbox::lookup(app, id)
        .map_err(std::io::Error::other)?
        .ok_or_else(not_found)?;
    if crate::outbox::handled(&action) {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({"ok":false,"error":"action already handled"})),
        ));
    }
    write::validate_retry(app, &action).map_err(|_| bad_request("approval no longer valid"))?;
    let row = crate::outbox::retry(app, &action)
        .await
        .map_err(std::io::Error::other)?;
    Ok((StatusCode::OK, action_response(row)))
}

#[route(GET "/health")]
async fn health(cx: &Cx) -> Result<Json<V>> {
    health_response(cx)
}
fn health_response(cx: &Cx) -> Result<Json<V>> {
    Ok(Json(
        json!({"ok":true,"pid":std::process::id(),"ts":crate::now(),"write":context::<App>(cx).write,"service":"zstackd"}),
    ))
}

#[route(GET "/api/health")]
async fn api_health(cx: &Cx) -> Result<Json<V>> {
    health_response(cx)
}

#[route(GET "/api/github/status")]
async fn github_status(cx: &Cx) -> Result<Json<V>> {
    Ok(Json(crate::jobs::status(context(cx)).unwrap_or_else(
        |e| json!({"state":"degraded","lastError":e.to_string()}),
    )))
}

fn action_writer(cx: &Cx) -> Result<&App> {
    let app = context::<App>(cx);
    let h = headers(cx);
    if !app.write
        || h.get("sec-fetch-site").is_some_and(|v| v == "cross-site")
        || h.get("origin").is_some_and(|v| {
            v != format!(
                "http://{}",
                h.get("host")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
            )
            .as_str()
        })
    {
        return Err(forbidden().into());
    }
    Ok(app)
}

fn github_writer(cx: &Cx) -> Result<&App> {
    let app = action_writer(cx)?;
    if !app.poller.enabled {
        return Err(forbidden().into());
    }
    Ok(app)
}

#[route(POST "/api/github/sync")]
async fn github_sync(cx: &Cx, Json(_): Json<V>) -> Result<Json<V>> {
    Ok(Json(
        crate::jobs::sync(github_writer(cx)?)
            .await
            .map_err(std::io::Error::other)?,
    ))
}

#[route(PATCH "/api/github/config")]
async fn github_config(cx: &Cx, Json(v): Json<V>) -> Result<Json<V>> {
    Ok(Json(
        crate::jobs::update(github_writer(cx)?, v)
            .map_err(|_| bad_request("invalid GitHub config"))?,
    ))
}
