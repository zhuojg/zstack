//! The GitHub CLI owns authentication. Cache validators, never response bodies.
use crate::{V, s};
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{sleep, timeout},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Counts {
    pub not_modified: u64,
    pub responses: u64,
    pub events: u64,
}

#[derive(Default)]
pub struct Github {
    pub authenticated: String,
    pub retry_at: i64,
    pub counts: Counts,
    #[cfg(test)]
    pub executable: Option<std::path::PathBuf>,
}

pub fn valid_login(v: &str) -> bool {
    (1..=39).contains(&v.len())
        && v.bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphanumeric() || (i > 0 && b == b'-'))
}

pub struct Stream {
    pub items: Vec<V>,
    pub validators: BTreeMap<String, V>,
}

impl Github {
    async fn gh(&self, args: &[&str]) -> Result<(bool, String, bool)> {
        let exe = std::path::Path::new("gh");
        #[cfg(test)]
        let exe = self.executable.as_deref().unwrap_or(exe);
        let mut child = Command::new(exe)
            .args(["api", "--hostname", "github.com"])
            .args(args)
            .envs([
                ("GH_PROMPT_DISABLED", "1"),
                ("NO_COLOR", "1"),
                ("CLICOLOR_FORCE", "0"),
                ("GH_FORCE_TTY", ""),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("could not start gh")?;
        const MAX: u64 = 16 * 1024 * 1024;
        let read = async |io: tokio::process::ChildStdout| -> Result<String> {
            let mut buf = String::new();
            let n = io.take(MAX + 1).read_to_string(&mut buf).await?;
            ensure!(n as u64 <= MAX, "oversized gh response");
            Ok(buf)
        };
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap().take(MAX + 1);
        let mut errors = Vec::new();
        timeout(Duration::from_secs(15), async {
            let (out, _, status) = tokio::try_join!(
                read(stdout),
                async { Ok(stderr.read_to_end(&mut errors).await?) },
                async { Ok(child.wait().await?) }
            )?;
            Ok((
                status.success(),
                out,
                String::from_utf8_lossy(&errors)
                    .to_lowercase()
                    .contains("secondary rate limit"),
            ))
        })
        .await
        .context("GitHub request timed out")?
    }

    pub async fn login(&mut self) -> Result<()> {
        if self.authenticated.is_empty() {
            let (ok, user, _) = self.gh(&["user", "--jq", ".login"]).await?;
            ensure!(
                ok && valid_login(user.trim()),
                "GitHub login could not be verified. Check gh auth status and connectivity."
            );
            self.authenticated = user.trim().to_lowercase();
        }
        Ok(())
    }

    async fn page(&mut self, url: &str, cached: &V) -> Result<(Option<V>, V)> {
        let tag = s(&cached["etag"]);
        ensure!(!tag.contains(['\r', '\n']), "invalid ETag");
        let header = format!("If-None-Match: {tag}");
        let mut args = vec!["--include", url];
        if !tag.is_empty() {
            args.extend(["-H", &header]);
        }
        let delay = std::env::var("ZSTACK_GITHUB_RETRY_DELAY_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1200u64)
            .min(300_000);
        for attempt in 0..=1 {
            if attempt > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            let (ok, raw, limited) = match self.gh(&args).await {
                Err(_) if attempt == 0 => continue,
                other => other?,
            };
            let raw = raw.replace("\r\n", "\n");
            let mut block = raw.as_str();
            let (head, body) = loop {
                let (head, body) = block.split_once("\n\n").unwrap_or((block, ""));
                if !body.starts_with("HTTP/") {
                    break (head, body);
                }
                block = body;
            };
            let code = head.split_whitespace().nth(1).unwrap_or("");
            let get = |k: &str| {
                head.lines()
                    .filter_map(|l| l.split_once(':'))
                    .find(|(key, _)| key.eq_ignore_ascii_case(k))
                    .map(|(_, v)| v.trim())
            };
            if code == "304" && !tag.is_empty() {
                self.counts.not_modified += 1;
                return Ok((None, cached.clone()));
            }
            if matches!(code, "403" | "429") {
                let seconds = |key: &str| {
                    get(key)
                        .and_then(|v| v.parse::<i64>().ok())
                        .unwrap_or(0)
                        .saturating_mul(1000)
                };
                let after = seconds("retry-after");
                let reset = if get("x-ratelimit-remaining") == Some("0") {
                    seconds("x-ratelimit-reset")
                } else {
                    0
                };
                if code == "429" || after > 0 || reset > 0 || limited {
                    self.retry_at = reset.max(
                        Utc::now()
                            .timestamp_millis()
                            .saturating_add(after.max(60_000)),
                    );
                }
            }
            if !ok || code != "200" {
                if attempt == 0 && matches!(code, "" | "502" | "503" | "504") {
                    continue;
                }
                bail!(
                    "GitHub {}: {}",
                    url.split('?').next().unwrap(),
                    if code.is_empty() {
                        "request failed"
                    } else {
                        code
                    }
                )
            }
            self.counts.responses += 1;
            let mut next = None;
            for link in get("link").unwrap_or("").split(',') {
                if let Some((target, rel)) = link.trim().split_once(">;")
                    && rel.trim().starts_with("rel=\"next\"")
                {
                    next = Some(
                        target
                            .strip_prefix("<https://api.github.com/")
                            .context("unexpected GitHub pagination host")?,
                    );
                }
            }
            return Ok((
                Some(serde_json::from_str(body)?),
                json!({"etag":get("etag"),"next":next}),
            ));
        }
        unreachable!()
    }

    pub async fn stream(
        &mut self,
        endpoint: String,
        etags: &BTreeMap<String, V>,
    ) -> Result<Stream> {
        let mut seen = HashSet::new();
        let mut result = Stream {
            items: vec![],
            validators: BTreeMap::new(),
        };
        // GitHub may canonicalize a repos/{owner}/{name} URL to repositories/{id}.
        let mut url = endpoint;
        while !url.is_empty() {
            ensure!(
                (url.starts_with("repos/") || url.starts_with("repositories/"))
                    && !url.contains(['\r', '\n', '#'])
                    && !url.split('/').any(|p| matches!(p, "." | "..")),
                "invalid GitHub pagination path"
            );
            ensure!(
                seen.insert(url.clone()),
                "GitHub pagination repeated an endpoint"
            );
            let (data, validator) = self.page(&url, etags.get(&url).unwrap_or(&V::Null)).await?;
            let next = s(&validator["next"]).to_owned();
            if let Some(data) = data {
                if let V::Array(rows) = data {
                    result.items.extend(rows)
                } else {
                    result.items.push(data)
                }
                result.validators.insert(url, validator);
            }
            url = next;
        }
        Ok(result)
    }
}
