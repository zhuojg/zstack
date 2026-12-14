#![cfg(unix)]
use anyhow::Result;
use serde_json::{Value as V, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

struct Repo {
    _tmp: TempDir,
    root: PathBuf,
    origin: PathBuf,
    template: PathBuf,
}

impl Repo {
    fn new() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path().canonicalize()?;
        let r = Self {
            root: base.join("repo with spaces"),
            origin: base.join("private.git"),
            template: base.join("public.git"),
            _tmp: tmp,
        };
        fs::create_dir_all(&r.root)?;
        r.git(&["init", "-b", "main"]);
        for (name, path) in [("origin", &r.origin), ("template", &r.template)] {
            r.git(&["init", "--bare", "-b", "main", path.to_str().unwrap()]);
            r.git(&["remote", "add", name, path.to_str().unwrap()]);
        }
        r.git(&["config", "user.name", "Fixture"]);
        r.git(&["config", "user.email", "fixture@example.test"]);
        r.write("AGENTS.md", "safe\n")?;
        r.write("tasks/active/private/state.json", "never export")?;
        r.commit();
        r.git(&["push", "origin", "main"]);
        Ok(r)
    }
    fn write(&self, file: &str, data: &str) -> Result<()> {
        let dest = self.root.join(file);
        fs::create_dir_all(dest.parent().unwrap())?;
        Ok(fs::write(dest, data)?)
    }
    fn cmd(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(&self.root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self._tmp.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ALLOW_PROTOCOL", "file");
        cmd
    }
    fn git(&self, args: &[&str]) -> String {
        let o = self.cmd("git").args(args).output().unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    }
    fn commit(&self) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-m", "fixture"]);
        self.git(&["rev-parse", "HEAD"])
    }
    fn head(&self) -> String {
        self.git(&[
            "--git-dir",
            self.origin.to_str().unwrap(),
            "rev-parse",
            "main",
        ])
    }
    fn run(&self, args: &[&str], success: bool) -> V {
        let o = self
            .cmd(env!("CARGO_BIN_EXE_zstackd"))
            .env("GIT_DIR", &self.template)
            .env("GIT_INDEX_FILE", self.template.join("bogus-index"))
            .args(args)
            .output()
            .unwrap();
        let out: V = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{args:?} {o:?}"));
        assert_eq!(o.status.success(), success, "{args:?}: {out}");
        assert_eq!(out["ok"], success);
        out
    }
    fn reject(&self, args: &[&str], message: &str) {
        let out = self.run(args, false);
        assert!(out["error"].as_str().unwrap().contains(message), "{out}");
    }
}

#[test]
fn dry_run_fast_forward_and_unchanged_readback() -> Result<()> {
    let r = Repo::new()?;
    let initial = r.head();
    r.write("update", "ok")?;
    let local = r.commit();
    let out = r.run(&["push-private", "--dry-run"], true);
    assert_eq!(out["mode"], "dry-run");
    assert_eq!(out["local_sha"], local);
    assert_eq!(out["remote_sha_before"], initial);
    assert_eq!(out["remote_sha_after"], initial);
    assert_eq!(out["pushed"], false);
    assert_eq!(out["check_secrets"], json!({"scanned_files":3,"hits":[]}));
    assert_eq!(r.head(), initial);
    let out = r.run(
        &["push-private", "--remote", "origin", "--branch", "main"],
        true,
    );
    assert_eq!(out["pushed"], true);
    assert_eq!(out["remote_sha_before"], initial);
    assert_eq!(out["remote_sha_after"], local);
    assert_eq!(r.head(), local);
    let again = r.run(&["push-private"], true);
    assert_eq!(again["up_to_date"], true);
    assert_eq!(again["pushed"], false);
    Ok(())
}

#[test]
fn rejects_public_name_aliases_and_multiple_push_urls() -> Result<()> {
    let r = Repo::new()?;
    r.reject(
        &["push-private", "--remote", "template"],
        "template remote is public",
    );
    r.git(&[
        "remote",
        "set-url",
        "--push",
        "origin",
        &format!("file://{}/", r.template.display()),
    ]);
    r.reject(&["push-private"], "matches the public template");
    r.git(&[
        "remote",
        "set-url",
        "template",
        "https://example.test/Owner/Repo.git",
    ]);
    for alias in [
        "git@EXAMPLE.test:owner/repo",
        "ssh://git@example.test.:22/owner/%72epo.GIT/",
        "https://example.test/old/../owner//repo",
    ] {
        r.git(&["remote", "set-url", "--push", "origin", alias]);
        r.reject(&["push-private"], "matches the public template");
    }
    r.git(&[
        "remote",
        "set-url",
        "--add",
        "--push",
        "origin",
        r.origin.to_str().unwrap(),
    ]);
    r.reject(&["push-private"], "exactly one");
    Ok(())
}

#[test]
fn rejects_wrong_detached_dirty_and_committed_secrets() -> Result<()> {
    let r = Repo::new()?;
    let before = r.head();
    r.reject(&["push-private", "--branch", "other"], "Current branch");
    r.git(&["checkout", "--detach"]);
    r.reject(&["push-private"], "checked-out branch");
    r.git(&["checkout", "main"]);
    r.write("scripts/zstack", &format!("ghp_{}", "x".repeat(30)))?;
    r.reject(&["push-private"], "working tree must be clean");
    r.commit();
    let out = r.run(&["push-private"], false);
    assert_eq!(
        out["check_secrets"]["hits"],
        json!([{"file":"scripts/zstack","line":1,"rule":"GitHub PAT"}])
    );
    assert_eq!(r.head(), before);
    Ok(())
}

#[test]
fn mirror_setting_cannot_force_non_fast_forward() -> Result<()> {
    let r = Repo::new()?;
    let initial = r.head();
    r.write("update", "newer")?;
    let newer = r.commit();
    r.git(&["push", "origin", "main"]);
    r.git(&["reset", "--hard", &initial]);
    r.git(&["config", "remote.origin.mirror", "true"]);
    r.reject(&["push-private"], "fast-forward");
    assert_eq!(r.head(), newer);
    Ok(())
}

#[test]
fn export_sanitizes_framework_and_keeps_only_skeleton_data() -> Result<()> {
    let r = Repo::new()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for name in [
        "scripts/zstack",
        "scripts/zstackd",
        "scripts/guard-policy.mjs",
        "rust-toolchain.toml",
        ".gitattributes",
        "zstackd/Cargo.toml",
    ] {
        r.write(name, "")?;
        fs::copy(root.join(name), r.root.join(name))?;
    }
    symlink("AGENTS.md", r.root.join("CLAUDE.md"))?;
    for name in [
        "memory/preferences.md",
        "projects/private/project.yaml",
        "zstackd/target/release/zstackd",
        "tests/node_modules/x",
        "unlisted",
    ] {
        r.write(name, "sensitive")?;
    }
    r.write("tests/private.mjs", "// @zstack-private-file\nsensitive")?;
    r.write("README.md","> **Private Repository**: sensitive\n<!-- @zstack-private-start -->\nsensitive\n<!-- @zstack-private-end -->\nFoo foo")?;
    r.write(
        "schemas/task-state.schema.json",
        r#"{"properties":{"hidden":{"$comment":"@zstack-private"},"public":{}}}"#,
    )?;
    r.reject(&["sync-template"], "private sync config");
    r.write("projects/sync-template.private.json", "{}")?;
    r.reject(&["sync-template"], "forbidden_patterns");
    r.write("projects/sync-template.private.json",&json!({"replacements":[{"pattern":"foo","replacement":"ok","flags":"gi"}],"forbidden_patterns":[{"pattern":"sensitive"}]}).to_string())?;
    let report = r.run(&["sync-template", "--dry-run", "--out", "export"], true);
    assert_eq!(report["config_used"], "projects/sync-template.private.json");
    let files = report["files"].as_array().unwrap();
    assert_eq!(
        report["leak_gate"],
        json!({"passed":true,"scanned_files":files.len(),"hits":[]})
    );
    let out = r.root.join("export");
    for name in [
        "tasks/BOARD.md",
        "tasks/BACKLOG.md",
        "tasks/active/.gitkeep",
        "tasks/archive/.gitkeep",
        "memory/preferences.md",
        "memory/facts/global.md",
        "memory/INDEX.md",
        "projects/example/project.yaml",
        "rust-toolchain.toml",
        ".gitattributes",
        "zstackd/Cargo.toml",
    ] {
        assert!(
            files.contains(&json!(name)) && out.join(name).is_file(),
            "{name}"
        );
    }
    assert_eq!(
        fs::read_link(out.join("CLAUDE.md"))?,
        Path::new("AGENTS.md")
    );
    assert!(!out.join("zstackd/target").exists());
    assert!(!out.join("tasks/active/private").exists());
    assert_ne!(
        out.join("scripts/zstackd").metadata()?.permissions().mode() & 0o111,
        0
    );
    let read = |p: &str| fs::read_to_string(out.join(p)).unwrap();
    assert!(read("scripts/guard-policy.mjs").contains("ZSTACK_FORBIDDEN_PRODUCT_PREFIXES"));
    assert!(!read("scripts/zstack").contains("node"));
    assert!(read("README.md").ends_with("ok ok"));
    assert_eq!(
        serde_json::from_str::<V>(&read("schemas/task-state.schema.json"))?,
        json!({"properties":{"public":{}}})
    );
    r.reject(&["sync-template", "--out", "."], "source tree");
    Ok(())
}

#[test]
fn leaks_and_malformed_blocks_stop_before_export_or_push() -> Result<()> {
    let r = Repo::new()?;
    r.write(
        "custom.json",
        r#"{"forbidden_patterns":[{"pattern":"do-not-ship"}]}"#,
    )?;
    for data in [
        format!("ghp_{}", "x".repeat(30)),
        ["/Users", "somebody", "data"].join("/"),
        "Do-Not-Ship".into(),
    ] {
        r.write("scripts/zstack", &data)?;
        let report = r.run(
            &[
                "sync-template",
                "--config",
                "custom.json",
                "--out",
                "out",
                "--push",
            ],
            false,
        );
        assert_eq!(report["stage"], "export_leak_gate");
        assert_eq!(report["hits"][0]["file"], "scripts/zstack");
        assert!(!r.root.join("out").exists());
        assert!(r.git(&["ls-remote", "template"]).is_empty());
    }
    r.write("scripts/zstack", "// @zstack-private-start\nexample")?;
    r.reject(&["sync-template"], "Unclosed private block");
    r.write("scripts/zstack", "safe")?;
    symlink("do-not-ship", r.root.join("CLAUDE.md"))?;
    assert_eq!(
        r.run(&["sync-template", "--config", "custom.json"], false)["hits"][0]["file"],
        "CLAUDE.md"
    );
    Ok(())
}

#[test]
fn publish_has_only_public_ancestry_and_is_idempotent() -> Result<()> {
    let r = Repo::new()?;
    let private = r.head();
    let public = r.template.to_str().unwrap();
    let args = ["sync-template", "--push", "--message", "first export"];
    let first = r.run(&args, true);
    assert_eq!(first["branch_existed"], false);
    assert_eq!(first["pushed"], true);
    assert_eq!(
        r.git(&["--git-dir", public, "log", "--format=%s"]),
        "first export"
    );
    assert_eq!(
        r.git(&["--git-dir", public, "rev-list", "main"]),
        first["commit_sha"]
    );
    let again = r.run(&args, true);
    assert_eq!(again["pushed"], false);
    assert_eq!(again["up_to_date"], true);
    assert_eq!(again["commit_sha"], first["commit_sha"]);
    r.write("AGENTS.md", "new contents")?;
    let update = r.run(&["sync-template", "--push", "--remote", public], true);
    assert_eq!(update["branch_existed"], true);
    assert_eq!(update["pushed"], true);
    assert_eq!(
        r.git(&["--git-dir", public, "rev-parse", "main^"]),
        first["commit_sha"]
    );
    assert_eq!(
        r.git(&["--git-dir", public, "show", "main:AGENTS.md"]),
        "new contents"
    );
    assert_eq!(r.head(), private);
    assert!(
        !r.git(&["--git-dir", public, "ls-tree", "-r", "--name-only", "main"])
            .contains("active/private")
    );
    Ok(())
}

#[test]
fn both_wrappers_preserve_root_argument_boundaries_and_exit_codes() -> Result<()> {
    let r = Repo::new()?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    fs::create_dir_all(r.root.join("scripts"))?;
    for name in ["scripts/zstack", "scripts/zstackd"] {
        fs::copy(source.join(name), r.root.join(name))?;
    }
    let run = |name: &str, args: &[&str]| {
        r.cmd(r.root.join(name).to_str().unwrap())
            .current_dir(r._tmp.path())
            .args(args)
            .output()
            .unwrap()
    };
    let missing = run("scripts/zstack", &["--help"]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(missing.stderr)?,
        "Build zstackd: cargo build --release --locked --manifest-path zstackd/Cargo.toml\n"
    );
    let bin = "zstackd/target/release/zstackd";
    r.write(bin, "#!/bin/sh\nprintf '%s\\n' \"$@\"\nexit 7\n")?;
    fs::set_permissions(r.root.join(bin), fs::Permissions::from_mode(0o755))?;
    for name in ["scripts/zstack", "scripts/zstackd"] {
        for args in [
            &["--help"][..],
            &["-V"],
            &["serve", "--help"],
            &["--root", "other root", "doctor"],
            &["status", "--root=other"],
            &["serve", "--port", "0"],
            &["search", "--", "--root"],
            &["search", "--", "--help"],
        ] {
            let out = run(name, args);
            assert_eq!(out.status.code(), Some(7));
            let mut expected = vec![];
            if args[0] == "search" || args.contains(&"--port") {
                expected.extend(["--root", r.root.to_str().unwrap()]);
            }
            expected.extend_from_slice(args);
            assert_eq!(
                std::str::from_utf8(&out.stdout)?
                    .lines()
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
    Ok(())
}

#[test]
fn refuses_non_template_history_and_conflicting_flags() -> Result<()> {
    let r = Repo::new()?;
    r.git(&["rm", "AGENTS.md"]);
    r.write("other.txt", "not a template")?;
    let old = r.commit();
    r.git(&["push", "template", "main"]);
    r.reject(&["sync-template", "--push"], "non-template repository");
    let conflict = r
        .cmd(env!("CARGO_BIN_EXE_zstackd"))
        .args(["sync-template", "--dry-run", "--push"])
        .output()?;
    assert!(!conflict.status.success());
    assert_eq!(
        r.git(&[
            "--git-dir",
            r.template.to_str().unwrap(),
            "rev-parse",
            "main"
        ]),
        old
    );
    Ok(())
}

#[test]
fn retries_transient_read_once_and_revalidates_destination_before_push() -> Result<()> {
    let r = Repo::new()?;
    let initial = r.head();
    r.write("update", "safe")?;
    r.commit();
    let bin = r._tmp.path().join("bin");
    fs::create_dir(&bin)?;
    let mock = bin.join("git");
    fs::write(
        &mock,
        r#"#!/bin/sh
set -eu
export PATH="$ORIGINAL_PATH"
if [ "$1 $2" = "ls-remote --refs" ]; then
    if [ ! -e "$HOME/retried" ]; then
        touch "$HOME/retried"
        echo 'TLS handshake timeout' >&2
        exit 1
    fi
    git remote set-url --push origin "$HOME/public.git"
fi
exec git "$@"
"#,
    )?;
    fs::set_permissions(mock, fs::Permissions::from_mode(0o755))?;
    let result = r
        .cmd(env!("CARGO_BIN_EXE_zstackd"))
        .env("ORIGINAL_PATH", std::env::var_os("PATH").unwrap())
        .env("PATH", bin)
        .arg("push-private")
        .output()?;
    let report: V = serde_json::from_slice(&result.stdout)?;
    assert!(!result.status.success());
    assert_eq!(report["remote_sha_before"], initial, "{report}");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("matches the public template")
    );
    assert!(r.git(&["ls-remote", "template"]).is_empty());
    assert_eq!(r.head(), initial);
    Ok(())
}
