//! Per-root process management and explicit macOS LaunchAgent commands.
use crate::{V, db, write};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use serde_json::json;
use std::{
    fs::{self, File},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::sleep;

const STATE: &str = ".zstack-cache/zstackd-daemon.json";
const LOG: &str = ".zstack-cache/zstackd-daemon.log";
const LOCK: &str = ".zstack-cache/zstackd-daemon.lock";

#[derive(Subcommand)]
pub enum Action {
    /// Register the writable loopback dashboard as a macOS login service.
    Install {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        dry_run: bool,
    },
    Uninstall,
    Start(Options),
    Stop,
    Status,
    Restart(Options),
    Logs,
}
#[derive(Args)]
pub struct Options {
    #[arg(long)]
    port: Option<u16>,
    #[arg(long, conflicts_with = "read_only")]
    write: bool,
    #[arg(long)]
    read_only: bool,
    #[arg(long)]
    no_poll: bool,
    #[arg(long)]
    no_github_poll: bool,
}

pub fn port(value: Option<u16>) -> Result<u16> {
    if let Some(port) = value {
        return Ok(port);
    }
    match std::env::var("ZSTACK_BOARD_PORT") {
        Ok(p) if !p.is_empty() => Ok(p.parse().context("invalid ZSTACK_BOARD_PORT")?),
        _ => Ok(4390),
    }
}

pub fn serve_lock(root: &Path) -> Result<File> {
    let lock = write::cache_file(root, ".zstack-cache/zstackd-serve.lock")?;
    lock.try_lock().context("write server already running")?;
    Ok(lock)
}

pub fn register(root: &Path, port: u16) -> Result<Option<File>> {
    let Ok(raw) = std::env::var("ZSTACKD_DAEMON_CHILD") else {
        return Ok(None);
    };
    let mut state: V = serde_json::from_str(&raw)?;
    let lock = write::cache_file(root, LOCK)?;
    lock.try_lock().context("daemon already running")?;
    state["pid"] = json!(std::process::id());
    state["port"] = json!(port);
    write::safe(root, STATE)?;
    write::save(&root.join(STATE), &state.to_string())?;
    Ok(Some(lock))
}

fn load(root: &Path) -> Result<V> {
    write::safe(root, STATE)?;
    let raw = db::read(&root.join(STATE))?;
    if raw.is_empty() {
        return Ok(V::Null);
    }
    Ok(serde_json::from_str(&raw)?)
}

fn running(root: &Path) -> Result<bool> {
    match write::cache_file(root, LOCK)?.try_lock() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(e) => Err(e.into()),
    }
}

pub(super) async fn health(state: &V) -> Result<V> {
    let port = state["port"].as_u64().context("missing port")?;
    ensure!((1..=65535).contains(&port), "invalid port");
    let response: V = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(1500))
        .build()?
        .get(format!("http://127.0.0.1:{port}/health"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    ensure!(
        response["ok"] == true
            && response["service"] == "zstackd"
            && response["pid"] == state["pid"],
        "daemon identity mismatch"
    );
    Ok(response)
}

async fn status(root: &Path) -> Result<V> {
    let state = load(root)?;
    let active = running(root)?;
    let checked = if active {
        health(&state).await.ok()
    } else {
        None
    };
    Ok(
        json!({"running":active,"pid":if active{&state["pid"]}else{&V::Null},"port":state["port"],"health":checked,"log":root.join(LOG)}),
    )
}

async fn stop(root: &Path) -> Result<()> {
    if !running(root)? {
        return Ok(());
    }
    let state = load(root)?;
    let pid = state["pid"]
        .as_u64()
        .filter(|n| (2..=i32::MAX as u64).contains(n))
        .context("invalid pid")?;
    health(&state)
        .await
        .context("refusing to signal unverified daemon")?;
    ensure!(
        running(root)?
            && Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .status()?
                .success(),
        "could not signal daemon"
    );
    for _ in 0..600 {
        if !running(root)? {
            return Ok(());
        }
        sleep(Duration::from_millis(50)).await;
    }
    bail!("daemon did not shut down in time")
}

async fn start(root: &Path, options: &Options, previous: &V, db: Option<&Path>) -> Result<()> {
    let requested = options
        .port
        .or_else(|| previous["port"].as_u64().and_then(|v| v.try_into().ok()));
    let port = port(requested)?;
    let write = options.write || !options.read_only && previous["write"] == true;
    let no_poll = options.no_poll || previous["no_poll"] == true;
    let no_github_poll = options.no_github_poll || previous["no_github_poll"] == true;
    let db = db
        .or_else(|| previous["db"].as_str().map(Path::new))
        .map(std::path::absolute)
        .transpose()?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.current_dir(root)
        .arg("--root")
        .arg(root)
        .args(["serve", "--port", &port.to_string()]);
    if write {
        cmd.arg("--write");
    }
    if no_poll {
        cmd.arg("--no-poll");
    }
    if no_github_poll {
        cmd.arg("--no-github-poll");
    }
    if let Some(db) = &db {
        cmd.arg("--db").arg(db);
    }
    let log = write::cache_file(root, LOG)?;
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let config = json!({"write":write,"no_poll":no_poll,"no_github_poll":no_github_poll,"db":db});
    cmd.env("ZSTACKD_DAEMON_CHILD", config.to_string())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if !previous.is_null() {
        stop(root).await?;
    }
    ensure!(!running(root)?, "daemon already running");
    let mut child = cmd.spawn()?;
    for _ in 0..300 {
        if let Some(code) = child.try_wait()? {
            bail!("daemon exited ({code}), see {LOG}");
        }
        let state = load(root)?;
        if state["pid"] == child.id() && running(root)? && health(&state).await.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("daemon readiness timed out, see {LOG}")
}

pub async fn run(root: &Path, cmd: &Action, db: Option<&Path>) -> Result<()> {
    if crate::launchd::handle(root, cmd).await? {
        return Ok(());
    }
    write::safe(root, ".zstack-cache")?;
    let cache = root.join(".zstack-cache");
    fs::create_dir_all(&cache)?;
    let control = File::open(&cache)?;
    control.try_lock().context("daemon command in progress")?;
    match cmd {
        Action::Logs => {
            write::safe(root, LOG)?;
            let lines = fs::read_to_string(root.join(LOG))?;
            for line in lines
                .lines()
                .rev()
                .take(80)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                println!("{line}");
            }
            return Ok(());
        }
        Action::Start(opts) => start(root, opts, &V::Null, db).await?,
        Action::Restart(opts) => start(root, opts, &load(root)?, db).await?,
        Action::Stop => stop(root).await?,
        Action::Status => {}
        Action::Install { .. } | Action::Uninstall => unreachable!(),
    }
    println!("{}", status(root).await?);
    Ok(())
}
