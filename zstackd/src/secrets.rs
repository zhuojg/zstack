use crate::{V, s};
use anyhow::Result;
use regex_lite::Regex;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

// regex-lite uses ASCII word boundaries, as in the reference CLI.
// Apply the mobile and placeholder exclusions separately (no lookaround).
const RULES: [(&str, &str); 10] = [
    (
        "GitHub PAT",
        r#"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b"#,
    ),
    (
        "GitHub Fine-Grained PAT",
        r#"\bgithub_pat_[A-Za-z0-9_]{20,}\b"#,
    ),
    (
        "OpenAI / Anthropic API Key",
        r#"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b"#,
    ),
    ("AWS Access Key", r#"\bAKIA[0-9A-Z]{16}\b"#),
    (
        "Private Key Block",
        r#"-----BEGIN (?:RSA |EC |OPENSSH |DSA )?PRIVATE KEY-----"#,
    ),
    ("Bearer Token", r#"\bBearer\s+[A-Za-z0-9._-]{24,}\b"#),
    ("Mainland China Mobile PII", r#"1[3-9]\d{9}"#),
    (
        "DB / Cache Credential URL",
        r#"(?i)\b(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|rediss?|amqps?)://[^/\s:@"'`<>]+:[^/\s@"'`<>]{4,}@[^\s"'`<>]+"#,
    ),
    (
        "S3 / OSS Presigned URL Signature",
        r#"(?i)[?&](?:X-Amz-Signature|X-Amz-Credential|X-Amz-Security-Token|OSSAccessKeyId|Signature)=[A-Za-z0-9%_+/=-]{12,}"#,
    ),
    (
        "Webhook / API Secret Query URL",
        r#"(?i)https?://[^\s"'`<>]+\?(?:[^\s"'`<>]*&)?(?:token|key|secret|api_key|apikey|access_token|webhook_secret)=[A-Za-z0-9._~%+/=-]{8,}"#,
    ),
];
fn expand(path: &Path, dirs: &mut Vec<PathBuf>, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if matches!(
            entry.file_name().to_str(),
            Some(".git" | ".zstack-cache" | "node_modules")
        ) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if entry.file_name() == "target" {
                continue;
            }
            dirs.push(entry.path())
        } else if kind.is_file() {
            files.push(entry.path())
        }
    }
    Ok(())
}
fn matches_rule(i: usize, re: &Regex, line: &str) -> bool {
    re.find_iter(line).any(|m| match i {
        6 => {
            let before = &line[..m.start()];
            (before.ends_with("+86") || !before.ends_with(|c: char| c.is_ascii_alphanumeric()))
                && !line[m.end()..].starts_with(|c: char| c.is_ascii_alphanumeric())
        }
        7 => m
            .as_str()
            .split_once("://")
            .and_then(|(_, v)| v.split_once(':'))
            .is_some_and(|(_, p)| !p.starts_with('*') && !p.starts_with("${")),
        _ => true,
    })
}
pub fn scan(root: &Path, paths: &[PathBuf]) -> Result<V> {
    let mut report = full_scan(root, paths)?;
    let clean = report["hits"] == json!([]);
    if clean {
        return Ok(json!({"ok":true,"scanned_files": report["scanned_files"],"hits":[]}));
    }
    Ok(json!({"ok":false,"hits":report["hits"].take()}))
}

pub fn rules() -> Result<Vec<Regex>> {
    Ok(RULES
        .iter()
        .map(|(_, r)| Regex::new(r))
        .collect::<Result<_, _>>()?)
}

pub fn full_scan(root: &Path, paths: &[PathBuf]) -> Result<V> {
    let mut dirs = vec![];
    let mut files = vec![];
    if paths.is_empty() {
        dirs.push(root.to_owned())
    }
    for path in paths {
        let p = root.join(path);
        if p.is_symlink() {
            continue;
        }
        if p.is_dir() {
            dirs.push(p)
        } else if p.is_file() {
            files.push(p)
        }
    }
    // Split large task trees before parallel traversal, keeping small scans serial.
    while !dirs.is_empty() && dirs.len() < 128 {
        for dir in std::mem::take(&mut dirs) {
            expand(&dir, &mut dirs, &mut files)?;
        }
    }
    let workers = std::thread::available_parallelism()?
        .get()
        .min(12)
        .min(dirs.len().max(1));
    let rules = rules()?;
    let work = std::sync::Mutex::new(dirs);
    let (count, mut hits) = std::thread::scope(|scope| -> Result<_> {
        let mut jobs = vec![];
        for i in 0..workers {
            let rules = rules.clone();
            let work = &work;
            let mut batch = if i == 0 {
                std::mem::take(&mut files)
            } else {
                vec![]
            };
            jobs.push(scope.spawn(move || -> Result<_> {
                let mut hits = vec![];
                let mut count = 0;
                loop {
                    count += batch.len();
                    for file in batch.drain(..) {
                        scan_file(root, &file, &rules, &mut hits)?;
                    }
                    let Some(dir) = work.lock().unwrap().pop() else {
                        break;
                    };
                    let mut subdirs = vec![dir];
                    while let Some(dir) = subdirs.pop() {
                        expand(&dir, &mut subdirs, &mut batch)?;
                    }
                }
                Ok((count, hits))
            }));
        }
        let mut count = 0;
        let mut hits = vec![];
        for job in jobs {
            let (n, h) = job.join().unwrap()?;
            count += n;
            hits.extend(h);
        }
        Ok((count, hits))
    })?;
    hits.sort_by(|a, b| s(&a["file"]).cmp(s(&b["file"])));
    Ok(json!({"scanned_files":count,"hits":hits}))
}

fn scan_file(root: &Path, file: &Path, rules: &[Regex], hits: &mut Vec<V>) -> Result<()> {
    let rel = file.strip_prefix(root).unwrap_or(file);
    let data = fs::read(file)?;
    scan_text(rel, &String::from_utf8_lossy(&data), rules, hits);
    Ok(())
}

pub fn scan_text(rel: &Path, text: &str, rules: &[Regex], hits: &mut Vec<V>) {
    for (n, line) in text.lines().enumerate() {
        // Check mandatory literals first. Avoid ten regex passes over every line.
        let mut digits = 0;
        let mobile = line.bytes().any(|b| {
            digits = if b.is_ascii_digit() { digits + 1 } else { 0 };
            digits >= 11
        });
        let query = line.contains('=');
        let candidates = [
            line.contains("gh") && line.contains('_'),
            line.contains("github_pat_"),
            line.contains("sk-"),
            line.contains("AKIA"),
            line.contains("PRIVATE KEY"),
            line.contains("Bearer"),
            mobile,
            line.contains('@') && line.contains("://"),
            query && line.contains(['?', '&']),
            query && line.contains('?') && line.contains("://"),
        ];
        for (i, re) in rules.iter().enumerate() {
            if candidates[i] && matches_rule(i, re, line) {
                hits.push(json!({"file":rel,"line":n+1,"rule":RULES[i].0}))
            }
        }
    }
}
