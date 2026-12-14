use anyhow::Result;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

pub const SHA: &str = "1234567890abcdef1234567890abcdef12345678";
pub const PR: &str = "https://github.com/example/demo/pull/42";

pub fn fixture() -> Result<TempDir> {
    let dir = tempfile::tempdir()?;
    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let source = if parent.join("scripts/zstack").is_file() {
        parent.to_path_buf()
    } else {
        parent.join("zstack")
    };
    fs::create_dir_all(dir.path().join("tasks/active"))?;
    for file in [
        "scripts/zstack",
        "scripts/board-core.mjs",
        "schemas/worker-receipt.schema.json",
        "schemas/task-state.schema.json",
    ] {
        let dest = dir.path().join(file);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(source.join(file), dest)?;
    }
    fs::create_dir_all(dir.path().join("projects/example"))?;
    fs::write(
        dir.path().join("projects/example/project.yaml"),
        "merge:\n  policy: auto_merge_on_gate_pass\n",
    )?;
    Ok(dir)
}

pub fn rust(dir: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_zstackd"));
    cmd.current_dir(dir.path()).arg("--root").arg(dir.path());
    cmd
}
