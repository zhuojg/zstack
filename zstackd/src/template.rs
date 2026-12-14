//! Only the inspected, sanitized bytes in the manifest may reach disk or Git.
use crate::{
    V,
    publish::{Git, Identity, display_url, identity},
    secrets,
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use regex_lite::Regex;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
};

#[derive(Args)]
pub struct Options {
    #[arg(long, conflicts_with = "push")]
    dry_run: bool,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    push: bool,
    #[arg(long, default_value = "template")]
    remote: String,
    #[arg(long, default_value = "main")]
    branch: String,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(
        long,
        default_value = "chore(public): sync sanitized zstack repository"
    )]
    message: String,
}

const INCLUDE: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "README.md",
    ".gitignore",
    ".ignore",
    ".rgignore",
    ".gitattributes",
    "policies",
    "roles",
    "skills",
    "schemas",
    "scripts",
    "tests",
    "rust-toolchain.toml",
    "zstackd",
    ".agents",
    ".claude",
    ".codex",
    "projects/_template",
];

#[derive(Deserialize)]
struct Pattern {
    pattern: String,
    flags: Option<String>,
    name: Option<String>,
    replacement: Option<String>,
}

impl Pattern {
    fn compile(&self, default: &str) -> Result<(Regex, bool)> {
        let flags = self
            .flags
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(default);
        let mut modifiers = String::new();
        for c in flags.chars() {
            ensure!("gimsu".contains(c), "Unsupported regex flag {c}");
            if !"gu".contains(c) {
                modifiers.push(c);
            }
        }
        if default.contains('m') && !modifiers.contains('m') {
            modifiers.push('m');
        }
        let regex = if modifiers.is_empty() {
            Regex::new(&self.pattern)?
        } else {
            Regex::new(&format!("(?{modifiers}){}", self.pattern))?
        };
        Ok((regex, flags.contains('g')))
    }
}

#[derive(Deserialize, Default)]
struct Config {
    #[serde(default)]
    replacements: Vec<Pattern>,
    #[serde(default)]
    forbidden_patterns: Vec<Pattern>,
}

struct Rules {
    config: Option<PathBuf>,
    replacements: Vec<(Regex, bool, String)>,
    forbidden: Vec<(String, Regex)>,
}

impl Rules {
    fn load(root: &Path, custom: Option<&Path>) -> Result<Self> {
        let projects = root.join("projects");
        let mut private = false;
        if projects.try_exists()? {
            ensure!(!projects.is_symlink(), "Unexpected projects symlink");
            for entry in fs::read_dir(projects)? {
                let entry = entry?;
                if !entry.file_type()?.is_file()
                    && !matches!(entry.file_name().to_str(), Some("_template" | "example"))
                {
                    private = true;
                }
            }
        }
        let path = root.join(custom.unwrap_or(Path::new("projects/sync-template.private.json")));
        let config = path
            .try_exists()?
            .then(|| path.canonicalize())
            .transpose()?;
        ensure!(
            custom.is_none() || config.is_some(),
            "Config file not found"
        );
        ensure!(
            !private || config.is_some(),
            "Private projects require a private sync config"
        );
        let parsed: Config = if let Some(file) = &config {
            serde_json::from_slice(&fs::read(file)?)?
        } else {
            Config::default()
        };
        ensure!(
            !private || !parsed.forbidden_patterns.is_empty(),
            "Private sync config requires non-empty forbidden_patterns"
        );
        let mut replacements = vec![];
        for pattern in parsed.replacements {
            let (regex, global) = pattern.compile("g")?;
            replacements.push((
                regex,
                global,
                pattern.replacement.context("Missing replacement")?,
            ));
        }
        let mut forbidden = vec![(
            "Absolute macOS home path".to_owned(),
            Regex::new(r"/Users[/][^/\r\n]+/")?,
        )];
        for pattern in parsed.forbidden_patterns {
            // The original gate tested each line separately, including ^ and $.
            let (regex, _) = pattern.compile("im")?;
            forbidden.push((pattern.name.unwrap_or(pattern.pattern), regex));
        }
        Ok(Self {
            config,
            replacements,
            forbidden,
        })
    }

    fn sanitize(&self, path: &str, raw: &str) -> Result<String> {
        let mut text = String::new();
        let mut private = false;
        for line in raw.split_inclusive('\n') {
            let marker = line.trim().trim_end_matches(" -->");
            let marker = ["// ", "* ", "<!-- ", "# "]
                .iter()
                .find_map(|prefix| marker.strip_prefix(prefix));
            match marker {
                Some("@zstack-private-start") => {
                    ensure!(!private, "Nested private block in {path}");
                    private = true;
                }
                Some("@zstack-private-end") => {
                    ensure!(private, "Unexpected private end in {path}");
                    private = false;
                }
                _ if !private => text.push_str(line),
                _ => (),
            }
        }
        ensure!(!private, "Unclosed private block in {path}");
        match path {
            "schemas/task-state.schema.json" | "zstackd/schemas/task-state.schema.json" => {
                let mut schema: V = serde_json::from_str(&text)?;
                schema["properties"]
                    .as_object_mut()
                    .context("Missing schema properties")?
                    .retain(|_, value| value["$comment"] != "@zstack-private");
                text = format!("{schema:#}\n");
            }
            "scripts/guard-policy.mjs" => text = portable_policy(&text)?,
            "README.md" => {
                text = Regex::new(r"(?m)^> \*\*Private Repository\*\*:.*$")?.replace(&text,
                    "> **Public Repository**: Sanitized zstack control plane for T3 Code. Keep project registries, operational state and personal memory in a private checkout. Never commit secrets, raw production logs or customer PII.").into_owned();
            }
            _ => (),
        }
        for (re, global, replacement) in &self.replacements {
            text = re
                .replacen(&text, if *global { 0 } else { 1 }, replacement.as_str())
                .into_owned();
        }
        Ok(text)
    }

    fn gate(&self, files: &Manifest) -> Result<V> {
        let mut hits = vec![];
        let rules = secrets::rules()?;
        for (name, entry) in files {
            let path = Path::new(name);
            for value in [name, &entry.data] {
                secrets::scan_text(path, value, &rules, &mut hits);
                for (label, regex) in &self.forbidden {
                    if let Some(m) = regex.find(value) {
                        let line = value[..m.start()].bytes().filter(|b| *b == b'\n').count() + 1;
                        hits.push(json!({"file":name,"line":line,"rule":format!("Forbidden term: {label}")}));
                    }
                }
            }
        }
        Ok(json!({"passed":hits.is_empty(),"scanned_files":files.len(),"hits":hits}))
    }
}

fn portable_policy(text: &str) -> Result<String> {
    let prefixes = Regex::new(r"(?s)const DEFAULT_FORBIDDEN_PRODUCT_PREFIXES = \[.*?\];")?;
    let text = prefixes.replace(text, |_: &regex_lite::Captures| r#"const DEFAULT_FORBIDDEN_PRODUCT_PREFIXES = (process.env.ZSTACK_FORBIDDEN_PRODUCT_PREFIXES || "")
  .split(/[:,]/).map(s => s.trim()).filter(Boolean)
  .map(p => p.startsWith("~/") ? path.resolve(process.env.HOME || "", p.slice(2)) : path.resolve(p));
const escapedRoot = ZSTACK_ROOT.replace(/[.*+?^$()|[\]\\{}]/g, "\\$&");"#);
    let guard =
        Regex::new(r#"(?m)^  \{ re: .*, label: "git -C targeting external repository" \},$"#)?;
    Ok(guard.replace(&text, |_: &regex_lite::Captures| r#"  { re: new RegExp("\\bgit\\s+-C\\s+(?!\\./|['\"]?" + escapedRoot + "(?:/|['\"\\s]|$))"), label: "git -C targeting external repository" },"#).into_owned())
}

struct Entry {
    mode: u32,
    data: String,
}
type Manifest = BTreeMap<String, Entry>;

fn collect(root: &Path, name: &str, rules: &Rules, files: &mut Manifest) -> Result<()> {
    if name == "zstackd/target" {
        return Ok(());
    }
    let src = root.join(name);
    if rules.config.as_ref() == Some(&src) {
        return Ok(());
    }
    let meta = match src.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && INCLUDE.contains(&name) => {
            return Ok(());
        }
        other => other?,
    };
    if meta.is_dir() {
        for child in fs::read_dir(src)? {
            let child = child?
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("Invalid export filename"))?;
            if child.eq_ignore_ascii_case(".git")
                || matches!(
                    child.as_str(),
                    ".zstack-cache" | "node_modules" | ".DS_Store"
                )
            {
                continue;
            }
            collect(root, &format!("{name}/{child}"), rules, files)?;
        }
    } else if meta.is_symlink() {
        let target = fs::read_link(src)?;
        let mut depth = Path::new(name).components().count() - 1;
        for component in target.components() {
            match component {
                Component::ParentDir if depth > 0 => depth -= 1,
                Component::Normal(_) => depth += 1,
                Component::CurDir => (),
                _ => anyhow::bail!("Unsafe export symlink {name}"),
            }
        }
        files.insert(
            name.to_owned(),
            Entry {
                mode: 0o120000,
                data: target.to_str().context("Invalid link target")?.to_owned(),
            },
        );
    } else {
        ensure!(meta.is_file(), "Unsupported export entry {name}");
        let raw = fs::read_to_string(src)?;
        if raw.lines().next() == Some("// @zstack-private-file") {
            return Ok(());
        }
        let mode = if meta.permissions().mode() & 0o111 != 0 {
            0o100755
        } else {
            0o100644
        };
        files.insert(
            name.to_owned(),
            Entry {
                mode,
                data: rules.sanitize(name, &raw)?,
            },
        );
    }
    Ok(())
}

const SKELETONS: &[(&str, &str)] = &[
    (
        "projects/example/project.yaml",
        r#"schema_version: 1
slug: "example"
display_name: "Example Application"
owner: "<your-github-handle>"
policy_version: "2026-01-01"
last_verified_at: "2026-01-01"

t3:
  project_id: "<t3-project-uuid>"
  environment_id: "<t3-environment-uuid>"
  workspace_root_ref: "/path/to/your-product-repos/example-app" # Metadata reference only; Orchestrator MUST NOT read/write this path

repository:
  canonical: "github.com/example-org/example-app"
  default_branch: "origin/main"
  trusted_remotes:
    origin:
      url: "git@github.com:example-org/example-app.git"
      role: "primary_pr"
      allow_push_branches: true
      allow_push_default: false

capabilities:
  implement:
    allowed: true
    requires_worktree: true
    default_provider: "codex"
    default_model: "gpt-6.3-astra"
  review:
    allowed: true
    independent_thread_required: true
    must_pin_head_sha: true
    max_rounds: 3
    default_provider: "antigravity"
    default_model: "gemini-4-neon"
  merge:
    policy: "auto_merge_on_gate_pass" # auto_merge_on_gate_pass | human_approval_required
    requires_independent_review_pass_on_head_sha: true
  deploy:
    policy: "forbidden_by_default"

environments:
  local:
    access: "read_write_in_worktree"

repo_sop_refs:
  repo_agents_md: "AGENTS.md"

zstack_sops: []
"#,
    ),
    (
        "tasks/BOARD.md",
        r#"# Local Task Board (Auto-generated by `./scripts/zstack board`)

> Scope: Track active code features and bug-fix tasks only. Run `./scripts/zstack status` for a fast live summary or `./scripts/zstack board` to rebuild from `tasks/active/*/state.json`.
> Active: 0 · Archived: 0 · Backlog: [BACKLOG.md](./BACKLOG.md)

## 开发中 (In Progress) (0)

_空_

## 复审中 (In Review) (0)

_空_

## 阻塞 / 待拍板 (Blocked) (0)

_空_

## 待开工 (Intake) (0)

_空_

## 已合入待发布 / 待验收 (Merged Pending Release) (0)

_空_
"#,
    ),
    (
        "tasks/BACKLOG.md",
        r#"# Task Backlog (Parked / To-Investigate Code Ideas)

> Store unstarted code ideas here. Once started, initialize a card with `./scripts/zstack init-task <task-id> <project-slug> "<title>"` so it enters `tasks/active/` and appears in [BOARD.md](./BOARD.md).

## My Queue

| Project | Pri | Title | Notes |
|---|---|---|---|
| `example` | P1 | `sample-task` | Replace with your own queued development items |

## Product / Team Ideas

| Project | Pri | Title | Notes |
|---|---|---|---|
| `example` | - | `sample-team-idea` | Ideas parked for future triage or team delegation |
"#,
    ),
    ("tasks/active/.gitkeep", ""),
    ("tasks/archive/.gitkeep", ""),
    (
        "memory/preferences.md",
        "# User Preferences\n\nRecord approved workflow preferences here.\n",
    ),
    (
        "memory/facts/global.md",
        "# Global Engineering & T3 Facts\n\nRecord verified cross-project facts here.\n",
    ),
    (
        "memory/INDEX.md",
        "# Memory Index\n\nRun `./scripts/zstack reindex` to build this index.\n",
    ),
];

fn export(root: &Path, target: &Path, files: &Manifest) -> Result<PathBuf> {
    let out = root.join(target);
    // Resolve existing ancestors before creating output inside the checkout.
    let mut parent = out.as_path();
    while !parent.try_exists()? {
        parent = parent.parent().context("Invalid output directory")?;
    }
    let suffix = out.strip_prefix(parent)?;
    ensure!(
        suffix
            .components()
            .all(|part| matches!(part, Component::Normal(_))),
        "Invalid output path"
    );
    let out = parent.canonicalize()?.join(suffix);
    ensure!(!root.starts_with(&out), "Refusing to replace source tree");
    if let Ok(rel) = out.strip_prefix(root) {
        ensure!(
            !INCLUDE
                .iter()
                .chain(["projects", "tasks", "memory", ".git", ".zstack-cache"].iter())
                .any(|p| rel.starts_with(p)),
            "Output overlaps source files"
        );
    }
    fs::create_dir_all(&out)?;
    let old = fs::read_dir(&out)?.collect::<std::io::Result<Vec<_>>>()?;
    ensure!(
        old.iter().all(|e| e.file_name() == ".git")
            || (out.join("projects/example/project.yaml").is_file()
                && out.join("tasks/active/.gitkeep").is_file()),
        "Output must be empty or a previous template export"
    );
    for entry in old {
        if entry.file_name() == ".git" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    for (name, entry) in files {
        let dest = out.join(name);
        fs::create_dir_all(dest.parent().unwrap())?;
        if entry.mode == 0o120000 {
            symlink(&entry.data, dest)?;
        } else {
            fs::write(&dest, &entry.data)?;
            fs::set_permissions(dest, fs::Permissions::from_mode(entry.mode & 0o777))?;
        }
    }
    Ok(out)
}

impl Options {
    pub fn run(&self, root: &Path) -> Result<V> {
        let rules = Rules::load(root, self.config.as_deref())?;
        let mut files = Manifest::new();
        for name in INCLUDE {
            collect(root, name, &rules, &mut files)?;
        }
        for &(name, content) in SKELETONS {
            files.insert(
                name.to_owned(),
                Entry {
                    mode: 0o100644,
                    data: content.to_owned(),
                },
            );
        }
        let gate = rules.gate(&files)?;
        if gate["passed"] != true {
            return Ok(
                json!({"ok":false,"stage":"export_leak_gate","scanned_files":files.len(),"hits":gate["hits"],"leak_gate":gate}),
            );
        }
        let config = rules
            .config
            .as_ref()
            .map(|p| p.strip_prefix(root).unwrap_or(p));
        let mut result = json!({
            "ok":true, "mode":if self.push {"push"} else if self.out.is_some() {"export"} else {"dry-run"},
            "config_used":config, "files_exported":files.len(), "leak_gate":gate,
        });
        if self.dry_run || (!self.push && self.out.is_none()) {
            result["files"] = json!(files.keys().collect::<Vec<_>>());
        }
        if let Some(out) = &self.out {
            result["out_dir"] = json!(export(root, out, &files)?);
        }
        if self.push {
            self.publish(root, &files, &mut result)?;
        }
        Ok(result)
    }

    fn publish(&self, root: &Path, files: &Manifest, out: &mut V) -> Result<()> {
        let source = Git(root);
        let remote = &self.remote;
        let mut url = if remote.contains(':') || remote.starts_with(['/', '.']) {
            remote.clone()
        } else {
            let urls = source.urls(remote, false)?;
            ensure!(urls.len() == 1, "Expected one template URL");
            urls[0].clone()
        };
        let dest = identity(root, &url)?;
        if let Identity::Local(path) = &dest {
            url = path.to_str().context("Invalid local remote")?.to_owned();
        }
        let temp = tempfile::tempdir()?;
        let git = Git(temp.path());
        git.run(&["init", "--bare"])?;
        let name = git.branch_ref(&self.branch)?;
        let before = git.remote_sha(&url, &name)?;
        out["branch"] = json!(self.branch);
        out["branch_existed"] = json!(before.is_some());
        out["remote_url"] = json!(display_url(&url)?);
        let mut args = vec!["commit-tree"];
        if let Some(parent) = &before {
            git.network(
                &["fetch", "--no-tags", "--depth=1", "--", &url, &name],
                "Template fetch failed",
                || Ok(()),
            )?;
            ensure!(
                git.run(&["rev-parse", "FETCH_HEAD"])? == *parent,
                "Template branch changed during fetch"
            );
            let paths = git.run(&["ls-tree", "-r", "--name-only", parent])?;
            ensure!(
                paths.is_empty()
                    || paths
                        .lines()
                        .any(|p| matches!(p, "AGENTS.md" | "scripts/zstack")),
                "Refusing to overwrite non-template repository"
            );
            args.extend(["-p", parent]);
        }
        // Never check out a remote tree or re-read --out. Write the exact gated bytes
        // as blobs without Git clean filters, ignored files or private ancestry.
        let mut index = String::new();
        for (path, entry) in files {
            let blob = git.input(&["hash-object", "-w", "--stdin"], entry.data.as_bytes())?;
            index.push_str(&format!("{:o} {blob}\t{path}\0", entry.mode));
        }
        git.input(&["update-index", "-z", "--index-info"], index.as_bytes())?;
        let tree = git.run(&["write-tree"])?;
        if let Some(parent) = &before
            && git.run(&["rev-parse", "FETCH_HEAD^{tree}"])? == tree
        {
            out["commit_sha"] = json!(parent);
            out["pushed"] = json!(false);
            out["up_to_date"] = json!(true);
            return Ok(());
        }
        for (key, default) in [
            ("user.name", "zstack-bot"),
            ("user.email", "zstack-bot@users.noreply.github.com"),
        ] {
            let value = source
                .run(&["config", key])
                .unwrap_or_else(|_| default.into());
            git.run(&["config", key, &value])?;
        }
        args.push(&tree);
        let sha = git.input(&args, self.message.as_bytes())?;
        git.network(
            &[
                "push",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "--",
                &url,
                &format!("{sha}:{name}"),
            ],
            "Template push failed",
            || Ok(()),
        )?;
        ensure!(
            git.remote_sha(&url, &name)?.as_ref() == Some(&sha),
            "Template readback mismatch"
        );
        out["commit_sha"] = json!(sha);
        out["pushed"] = json!(true);
        out["up_to_date"] = json!(false);
        Ok(())
    }
}
