mod board;
mod daemon;
mod db;
mod doctor;
mod gate;
mod github;
mod jobs;
mod launchd;
mod memory;
mod ops;
mod outbox;
mod pr;
mod publish;
mod schema;
mod secrets;
mod status;
mod template;
mod ui;
mod web;
mod workflow;
mod write;
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use db::{s, urls};
use rusqlite::Connection;
use serde_json::Value as V;
use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
};
use tokio::sync::broadcast;

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    #[command(flatten)]
    Ops(Box<ops::Command>),
    #[command(subcommand)]
    Daemon(daemon::Action),
    /// Scan and fast-forward a configured private remote.
    PushPrivate(publish::Private),
    /// Export the sanitized public framework, optionally updating its remote.
    SyncTemplate(template::Options),
    Sync,
    Status {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    Doctor {
        #[arg(long)]
        json: bool,
    },
    Search {
        query: String,
    },
    MergeGate {
        task_id: String,
    },
    Serve {
        #[arg(long,default_value="127.0.0.1",value_parser=["127.0.0.1","localhost"])]
        host: String,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        no_poll: bool,
        #[arg(long)]
        no_github_poll: bool,
        #[arg(long, conflicts_with = "write")]
        read_only: bool,
        #[arg(long)]
        write: bool,
    },
}
const PHASES: &[&str] = &[
    "backlog",
    "intake",
    "in_progress",
    "in_review",
    "blocked",
    "needs_human",
    "merged_pending_release",
    "completed",
    "implementing",
    "reviewing",
    "fixing",
    "ready_to_merge",
    "merging",
    "investigating",
    "blocked_provider",
    "blocked_dispatch",
    "closed",
    "archived",
];
const GROUPS: [&str; 8] = [
    "Needs Human",
    "In Progress",
    "In Review",
    "Blocked",
    "Intake",
    "Other",
    "Pending Release",
    "Backlog",
];
fn group(v: &V) -> usize {
    match s(&v["phase"]) {
        "needs_human" => 0,
        "in_progress" | "implementing" | "fixing" | "investigating" => 1,
        "in_review" | "reviewing" | "ready_to_merge" | "merging" => 2,
        "blocked" | "blocked_dispatch" | "blocked_provider" => 3,
        "intake" => 4,
        "merged_pending_release" | "completed" => 6,
        "backlog" => 7,
        _ => 5,
    }
}
#[derive(Clone)]
struct App {
    root: PathBuf,
    db: Arc<Mutex<Connection>>,
    write: bool,
    poller: Arc<jobs::Poller>,
    outbox: Arc<outbox::Outbox>,
    changes: broadcast::Sender<()>,
}
impl App {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().expect("database mutex")
    }
    // Always take the cross-process lock before the connection mutex.
    // Never keep either guard across a network request.
    fn lock(&self) -> Result<std::fs::File> {
        let lock = write::lock(&self.root)?;
        if self.write {
            write::recover(&self.conn(), &self.root)?;
        }
        Ok(lock)
    }
    fn sync_locked(&self) -> Result<std::fs::File> {
        let lock = self.lock()?;
        db::sync(&mut self.conn(), &self.root)?;
        Ok(lock)
    }
    fn notify(&self) {
        let _ = self.changes.send(());
    }
}
fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let root = cli.root.canonicalize()?;
    let report = match &cli.cmd {
        Cmd::PushPrivate(options) => Some(options.run(&root)),
        Cmd::SyncTemplate(options) => Some(
            options
                .run(&root)
                .unwrap_or_else(|e| serde_json::json!({"ok":false,"error":e.to_string()})),
        ),
        Cmd::Ops(cmd) => match cmd.as_ref() {
            ops::Command::CheckSecrets { paths } => Some(secrets::scan(&root, paths)?),
            _ => None,
        },
        _ => None,
    };
    if let Some(out) = report {
        println!("{out:#}");
        return Ok(if out["ok"] == true {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    ensure!(
        root.join("tasks").is_dir(),
        "specify --root with a tasks directory"
    );
    if let Cmd::Doctor { json } = cli.cmd {
        return doctor::run(&root, json);
    }
    if let Cmd::Daemon(cmd) = &cli.cmd {
        tokio::runtime::Runtime::new()?.block_on(daemon::run(&root, cmd, cli.db.as_deref()))?;
        return Ok(ExitCode::SUCCESS);
    }
    let writes = matches!(&cli.cmd,Cmd::Ops(cmd) if cmd.writes())
        || matches!(cli.cmd, Cmd::Serve { write: true, .. });
    let db = cli
        .db
        .unwrap_or_else(|| root.join(".zstack-cache/zstack.db"));
    // Drop runtime (including blocking scans), then serve lock, then daemon
    // lock. daemon stop uses the latter as the handoff point for a restart.
    let mut _daemon_lock = None;
    let serve_lock = if matches!(cli.cmd, Cmd::Serve { write: true, .. }) {
        Some(daemon::serve_lock(&root)?)
    } else {
        None
    };
    // Serialize even the first database creation and WAL/schema setup.
    let lock = write::lock(&root)?;
    let mut c = db::open(&root, &db)?;
    if !matches!(cli.cmd, Cmd::Ops(_)) {
        if writes {
            write::recover(&c, &root)?;
        }
        if !matches!(cli.cmd, Cmd::Search { .. })
            || !c
                .prepare("SELECT 1 FROM meta WHERE key='inbox'")?
                .exists([])?
        {
            db::sync(&mut c, &root)?;
        }
    }
    let outbox = if serve_lock.is_some() {
        outbox::Outbox::new(&c)?
    } else {
        outbox::Outbox::default()
    };
    drop(lock);
    match cli.cmd {
        Cmd::Ops(cmd) => {
            let app = App {
                root,
                db: Arc::new(Mutex::new(c)),
                write: writes,
                poller: Arc::default(),
                outbox: Arc::new(outbox),
                changes: broadcast::channel(1).0,
            };
            let result = cmd.run(&app)?;
            println!("{result:#}");
            if result["ok"] == false {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::Sync => {
            let (a,b):(i64,i64)=c.query_row("SELECT count(*) FILTER(WHERE NOT archived),count(*) FILTER(WHERE archived) FROM tasks",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
            println!("active={a} archived={b}")
        }
        Cmd::Doctor { .. } | Cmd::Daemon(_) | Cmd::PushPrivate(_) | Cmd::SyncTemplate(_) => {
            unreachable!()
        }
        Cmd::Status { all, json } => status::print(&board::rows(&c)?, all, json),
        Cmd::Search { query } => {
            for t in db::search(&c, &query, "", true)? {
                println!(
                    "{}\t{}\t{}",
                    s(&t["task_id"]),
                    s(&t["phase"]),
                    s(&t["title"])
                )
            }
        }
        Cmd::MergeGate { task_id } => {
            let t = db::state(&c, &task_id)?;
            ensure!(
                c.prepare_cached("SELECT 1 FROM tasks WHERE task_id=? AND NOT archived")?
                    .exists([task_id])?,
                "archived"
            );
            let gate = gate::check(&c, &t)?;
            println!("{gate:#}");
            if gate["eligible"] != true {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::Serve {
            host: _,
            port,
            no_poll,
            no_github_poll,
            read_only: _,
            write,
        } => {
            let port = daemon::port(port)?;
            let app = App {
                root,
                db: Arc::new(Mutex::new(c)),
                write,
                poller: Arc::new(jobs::Poller::new(!no_poll && !no_github_poll)),
                outbox: Arc::new(outbox),
                changes: broadcast::channel(32).0,
            };
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(async {
                let socket = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
                let _watch = if no_poll {
                    None
                } else {
                    jobs::watch(app.clone())?
                };
                if write && app.poller.enabled {
                    jobs::seed(&app)?;
                }
                _daemon_lock = daemon::register(&app.root, socket.local_addr()?.port())?;
                if write {
                    tokio::spawn(outbox::run(app.clone()));
                }
                if !no_poll && !no_github_poll {
                    tokio::spawn(jobs::poll(app.clone()));
                }
                eprintln!("http://{}", socket.local_addr()?);
                let outbox = app.outbox.clone();
                let result = topcoat::serve(socket, web::router(app)).await;
                outbox.drain().await;
                result?;
                Ok::<_, anyhow::Error>(())
            })?;
        }
    }
    Ok(ExitCode::SUCCESS)
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests;
