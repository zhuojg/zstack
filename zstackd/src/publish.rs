//! Git operations shared by private pushes and isolated template publication.
use crate::{V, secrets};
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use regex_lite::Regex;
use reqwest::Url;
use serde_json::json;
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    time::Duration,
};

#[derive(Args)]
pub struct Private {
    #[arg(long, default_value = "origin")]
    remote: String,
    #[arg(long, default_value = "main")]
    branch: String,
    #[arg(long)]
    dry_run: bool,
}

pub struct Git<'a>(pub &'a Path);

impl Git<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(self.0).args(args).stdin(Stdio::null());
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_SHALLOW_FILE",
            "GIT_PREFIX",
            "GIT_QUARANTINE_PATH",
        ] {
            cmd.env_remove(name);
        }
        cmd
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        let output = self.command(args).output()?;
        ensure!(output.status.success(), "git {} failed", args[0]);
        Ok(String::from_utf8(output.stdout)?
            .trim_end_matches('\n')
            .to_owned())
    }

    pub fn input(&self, args: &[&str], data: &[u8]) -> Result<String> {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let written = child.stdin.take().unwrap().write_all(data);
        let output = child.wait_with_output()?;
        written?;
        ensure!(output.status.success(), "git {} failed", args[0]);
        Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
    }

    pub fn network(
        &self,
        args: &[&str],
        message: &str,
        validate: impl Fn() -> Result<()>,
    ) -> Result<String> {
        static TRANSIENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"(?i)\b(?:TLS|SSL|EOF|handshake|timed? ?out|timeout|502|503|504)\b|connection (?:reset|closed)|remote end hung up unexpectedly|reset by peer|could not resolve"
        ).unwrap()
        });
        for attempt in 0..=3 {
            validate()?;
            let output = self.command(args).output()?;
            if output.status.success() {
                return Ok(String::from_utf8(output.stdout)?);
            }
            if attempt == 3 || !TRANSIENT.is_match(&String::from_utf8_lossy(&output.stderr)) {
                bail!("{message}");
            }
            std::thread::sleep(Duration::from_secs(1 << attempt));
        }
        unreachable!()
    }

    pub fn branch_ref(&self, branch: &str) -> Result<String> {
        let name = format!("refs/heads/{branch}");
        self.run(&["check-ref-format", &name])
            .context("Invalid branch")?;
        Ok(name)
    }

    pub fn remote_sha(&self, url: &str, name: &str) -> Result<Option<String>> {
        let refs = self.network(
            &["ls-remote", "--refs", "--", url, name],
            "Could not read the remote branch",
            || Ok(()),
        )?;
        if refs.is_empty() {
            return Ok(None);
        }
        let (sha, found) = refs
            .trim_end_matches('\n')
            .split_once('\t')
            .context("Unexpected remote branch readback")?;
        ensure!(
            found == name
                && matches!(sha.len(), 40 | 64)
                && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "Unexpected remote branch readback"
        );
        Ok(Some(sha.to_owned()))
    }

    pub fn urls(&self, name: &str, push: bool) -> Result<Vec<String>> {
        let mut args = vec!["remote", "get-url", "--all"];
        if push {
            args.push("--push");
        }
        args.extend(["--", name]);
        let urls = self
            .run(&args)
            .with_context(|| format!("Could not resolve configured remote \"{name}\""))?;
        ensure!(!urls.is_empty(), "Empty remote URL");
        Ok(urls.split('\n').map(str::to_owned).collect())
    }

    fn private_destination(&self, remote: &str) -> Result<String> {
        let urls = self.urls(remote, true)?;
        ensure!(
            urls.len() == 1,
            "The private remote must have exactly one push URL"
        );
        let url = &urls[0];
        let destination = identity(self.0, url)?;
        for push in [false, true] {
            for public in self.urls("template", push)? {
                ensure!(
                    identity(self.0, &public)? != destination,
                    "The destination matches the public template remote. Use sync-template --push"
                );
            }
        }
        let readback = self.run(&["ls-remote", "--get-url", "--", url])?;
        ensure!(
            identity(self.0, &readback)? == destination,
            "Readback URL resolves to a different repository"
        );
        Ok(url.clone())
    }

    fn checked_head(&self, name: &str, branch: &str) -> Result<String> {
        let current = self
            .run(&["symbolic-ref", "--quiet", "HEAD"])
            .context("A checked-out branch is required")?;
        ensure!(current == name, "Current branch must match \"{branch}\"");
        ensure!(
            self.run(&[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignore-submodules=none"
            ])?
            .is_empty(),
            "The working tree must be clean"
        );
        self.run(&["rev-parse", "--verify", "HEAD"])
    }
}

#[derive(PartialEq, Eq, Debug)]
pub enum Identity {
    Local(PathBuf),
    Network(String, String),
}

pub fn identity(root: &Path, raw: &str) -> Result<Identity> {
    ensure!(
        !raw.is_empty() && !raw.starts_with('-') && !raw.contains(['\r', '\n', '\\']),
        "Unsupported remote URL"
    );
    let url = if raw.contains("://") {
        Url::parse(raw)?
    } else if let Some((host, path)) = raw.split_once(':') {
        ensure!(
            !host.is_empty() && !host.contains('/') && !path.starts_with(':'),
            "Unsupported remote URL"
        );
        Url::parse(&format!("ssh://{host}/{path}"))?
    } else {
        return Ok(Identity::Local(root.join(raw).canonicalize()?));
    };
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "Unsupported remote URL"
    );
    if url.scheme() == "file" {
        return Ok(Identity::Local(
            url.to_file_path()
                .map_err(|_| anyhow::anyhow!("Invalid file URL"))?
                .canonicalize()?,
        ));
    }
    ensure!(
        matches!(url.scheme(), "https" | "http" | "ssh" | "git"),
        "Unsupported remote URL"
    );
    let host = url
        .host_str()
        .context("Missing host")?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let host = match host.as_str() {
        "ssh.github.com" | "www.github.com" => "github.com".to_owned(),
        _ => host,
    };
    let mut bytes = url.path().bytes();
    let mut decoded = Vec::new();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let mut digit = || {
                bytes
                    .next()
                    .and_then(|c| (c as char).to_digit(16))
                    .context("Invalid URL escape")
            };
            decoded.push((digit()? * 16 + digit()?) as u8);
        } else {
            decoded.push(b);
        }
    }
    let path = String::from_utf8(decoded)?.to_lowercase();
    let mut components = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                components.pop();
            }
            _ => components.push(part),
        }
    }
    let repo = components.join("/");
    Ok(Identity::Network(
        host,
        repo.strip_suffix(".git").unwrap_or(&repo).to_owned(),
    ))
}

pub fn display_url(raw: &str) -> Result<String> {
    if raw.contains("://") {
        let mut url = Url::parse(raw)?;
        if !url.username().is_empty() || url.password().is_some() {
            url.set_password(None).ok();
            url.set_username("").ok();
            return Ok(url.to_string());
        }
    }
    Ok(raw.to_owned())
}

impl Private {
    pub fn run(&self, root: &Path) -> V {
        let mut result = json!({
            "ok":false,"mode":if self.dry_run {"dry-run"} else {"push"},
            "remote":self.remote,"remote_url":null,"branch":self.branch,
            "local_sha":null,"remote_sha_before":null,"remote_sha_after":null,
            "pushed":false,"up_to_date":false,"check_secrets":{"scanned_files":0,"hits":[]}
        });
        match self.push(&Git(root), &mut result) {
            Ok(()) => result["ok"] = json!(true),
            Err(e) => result["error"] = json!(e.to_string()),
        }
        result
    }

    fn push(&self, git: &Git, out: &mut V) -> Result<()> {
        let valid = Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_./-]*$")?;
        ensure!(
            valid.is_match(&self.remote) && valid.is_match(&self.branch),
            "Invalid remote or branch"
        );
        ensure!(
            self.remote != "template",
            "The template remote is public. Use sync-template --push"
        );
        ensure!(
            Path::new(&git.run(&["rev-parse", "--show-toplevel"])?).canonicalize()? == git.0,
            "The command must operate on the zstack repository"
        );
        let name = git.branch_ref(&self.branch)?;
        let url = git.private_destination(&self.remote)?;
        out["remote_url"] = json!(display_url(&url)?);
        let sha = git.checked_head(&name, &self.branch)?;
        out["local_sha"] = json!(sha);
        let scan = secrets::full_scan(git.0, &[])?;
        out["check_secrets"] = scan;
        ensure!(
            out["check_secrets"]["hits"] == json!([]),
            "check-secrets found matches"
        );
        let before = git.remote_sha(&url, &name)?;
        out["remote_sha_before"] = json!(before);
        let current = before.as_ref() == Some(&sha);
        out["up_to_date"] = json!(current);
        if current || self.dry_run {
            out["remote_sha_after"] = json!(before);
            return Ok(());
        }
        let output = git.network(
            &[
                "-c",
                &format!("remote.{}.mirror=false", self.remote),
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "--",
                &self.remote,
                &format!("{sha}:{name}"),
            ],
            "Private push failed. Check access and fast-forward status",
            || {
                ensure!(
                    git.private_destination(&self.remote)? == url
                        && git.checked_head(&name, &self.branch)? == sha,
                    "The destination or local commit changed during validation"
                );
                Ok(())
            },
        )?;
        let pushed = output
            .lines()
            .any(|line| line.starts_with(" \t") || line.starts_with("*\t"));
        out["pushed"] = json!(pushed);
        out["remote_sha_after"] = json!(git.remote_sha(&url, &name)?);
        ensure!(
            out["remote_sha_after"] == sha,
            "The remote branch does not match the scanned local commit"
        );
        out["up_to_date"] = json!(!pushed);
        Ok(())
    }
}
