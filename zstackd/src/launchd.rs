//! macOS login service. A separate checkout must never take over an existing job.
use crate::{
    daemon::{Action, health},
    write,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{env, fs, path::Path, process::Command};

const LABEL: &str = "dev.zstack.daemon";

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn plist(root: &Path, home: &Path, port: u16) -> Result<String> {
    ensure!(port > 0, "Invalid daemon port");
    let root = xml(root.to_str().context("Invalid root")?);
    let home = xml(home.to_str().context("Invalid home")?);
    let bin = xml(env::current_exe()?
        .to_str()
        .context("Invalid executable path")?);
    let mut search = vec![];
    for name in ["gh", "node"] {
        if let Some(p) = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .find(|p| p.is_absolute() && p.join(name).is_file())
        {
            search.push(p);
        }
    }
    for p in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        search.push(p.into());
    }
    search.dedup();
    let path = xml(env::join_paths(search)?.to_str().context("Invalid PATH")?);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array>
    <string>{bin}</string><string>--root</string><string>{root}</string>
    <string>serve</string><string>--host</string><string>127.0.0.1</string>
    <string>--port</string><string>{port}</string><string>--write</string>
  </array>
  <key>WorkingDirectory</key><string>{root}</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>EnvironmentVariables</key><dict>
    <key>HOME</key><string>{home}</string>
    <key>PATH</key><string>{path}</string>
    <key>ZSTACK_LAUNCHD_LABEL</key><string>{LABEL}</string>
  </dict>
  <key>StandardOutPath</key><string>{root}/.zstack-cache/zstackd-daemon.log</string>
  <key>StandardErrorPath</key><string>{root}/.zstack-cache/zstackd-daemon.log</string>
</dict></plist>
"#
    ))
}

fn launchctl(args: &[&str]) -> Result<()> {
    ensure!(
        Command::new("/bin/launchctl")
            .args(args)
            .status()?
            .success(),
        "launchctl {} failed",
        args[0]
    );
    Ok(())
}

pub async fn handle(root: &Path, action: &Action) -> Result<bool> {
    let install = matches!(action, Action::Install { .. });
    let uninstall = matches!(action, Action::Uninstall);
    let home = env::home_dir().context("Missing home directory")?;
    if let Action::Install {
        dry_run: true,
        port,
    } = action
    {
        print!("{}", plist(root, &home, port.unwrap_or(4390))?);
        return Ok(true);
    }
    if !cfg!(target_os = "macos") {
        ensure!(!install && !uninstall, "launchd requires macOS");
        return Ok(false);
    }
    let path = home
        .join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist"));
    let file = path.to_str().context("Invalid plist path")?;
    let old = if path.try_exists()? {
        let data = crate::db::read(&path)?;
        let owner = format!(
            "<key>WorkingDirectory</key><string>{}</string>",
            xml(root.to_str().context("Invalid root")?)
        );
        if !data.contains(&owner) || !data.contains("<string>--root</string>") {
            ensure!(
                !install && !uninstall,
                "Another checkout or legacy service owns {LABEL}"
            );
            return Ok(false);
        }
        Some(data)
    } else {
        None
    };
    if old.is_none() && !install {
        ensure!(!uninstall, "LaunchAgent not installed");
        return Ok(false);
    }
    if matches!(action, Action::Logs) {
        return Ok(false);
    }
    let uid = Command::new("/usr/bin/id").arg("-u").output()?;
    ensure!(uid.status.success(), "Could not identify launchd domain");
    let domain = format!("gui/{}", std::str::from_utf8(&uid.stdout)?.trim());
    let service = format!("{domain}/{LABEL}");
    let job = Command::new("/bin/launchctl")
        .args(["print", &service])
        .output()?;
    let loaded = job.status.success();
    let info = String::from_utf8_lossy(&job.stdout);
    ensure!(
        !loaded
            || (old.is_some()
                && info
                    .lines()
                    .any(|l| l.trim().strip_prefix("path = ") == Some(file))),
        "Another job owns {LABEL}"
    );
    let pid = info
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid = ")?.parse::<u32>().ok());
    let previous = old
        .as_deref()
        .and_then(|s| {
            s.split_once("<string>--port</string><string>")?
                .1
                .split_once('<')?
                .0
                .parse::<u16>()
                .ok()
        })
        .unwrap_or(4390);
    let bootstrap = ["bootstrap", &domain, file];
    let bootout = ["bootout", &service];
    match action {
        Action::Status => {
            let state = json!({"pid":pid,"port":previous});
            let checked = if pid.is_some() {
                health(&state).await.ok()
            } else {
                None
            };
            println!(
                "{}",
                json!({"installed":true,"loaded":loaded,"running":pid.is_some(),"pid":pid,"port":previous,"health":checked})
            );
        }
        Action::Restart(_) if loaded => launchctl(&["kickstart", "-k", &service])?,
        Action::Restart(_) | Action::Start(_) => launchctl(&bootstrap)?,
        Action::Stop | Action::Uninstall => {
            if loaded {
                launchctl(&bootout)?;
            }
            if uninstall {
                fs::remove_file(path)?;
            }
        }
        Action::Install { port, .. } => {
            let port = port.unwrap_or(previous);
            let data = plist(root, &home, port)?;
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
                ensure!(
                    port == previous
                        && pid.is_some()
                        && health(&json!({"port":port,"pid":pid})).await.is_ok(),
                    "Port in use by another service"
                );
            }
            write::safe(root, ".zstack-cache/zstackd-daemon.log")?;
            fs::create_dir_all(root.join(".zstack-cache"))?;
            write::save(&path, &data)?;
            let replace = || -> Result<()> {
                if loaded {
                    launchctl(&bootout)?;
                }
                launchctl(&bootstrap)
            };
            if let Err(e) = replace() {
                if let Some(old) = old {
                    write::save(&path, &old)?;
                    if loaded {
                        let _ = launchctl(&bootstrap);
                    }
                } else {
                    fs::remove_file(path)?;
                }
                bail!(e);
            }
            println!("{}", json!({"installed":true,"port":port,"plist":path}));
        }
        Action::Logs => unreachable!(),
    }
    Ok(true)
}
