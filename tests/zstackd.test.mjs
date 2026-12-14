import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";

function fixture(t) {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "zstack preview ")));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.mkdirSync(path.join(root, "scripts"));
  fs.mkdirSync(path.join(root, "zstackd/target/release"), { recursive: true });
  for (const name of ["zstackd", "sync-template.mjs"]) {
    fs.copyFileSync(new URL(`../scripts/${name}`, import.meta.url), path.join(root, "scripts", name));
  }
  return root;
}

test("zstackd wrapper resolves the checkout and preserves explicit roots and arguments", t => {
  const root = fixture(t);
  const wrapper = path.join(root, "scripts/zstackd");
  const cwd = path.join(root, "zstackd");
  const missing = spawnSync(wrapper, ["--help"], { cwd, encoding: "utf8" });
  assert.equal(missing.status, 1);
  assert.equal(missing.stdout, "");
  assert.equal(missing.stderr, "Build zstackd: cargo build --release --locked --manifest-path zstackd/Cargo.toml\n");

  fs.writeFileSync(path.join(cwd, "target/release/zstackd"), '#!/bin/sh\nprintf "%s\\n" "$@"\n', { mode: 0o755 });
  const args = (...argv) => execFileSync(wrapper, argv, { cwd, encoding: "utf8" }).trimEnd().split("\n");
  for (const flag of ["--help", "-h", "--version", "-V"]) {
    assert.deepEqual(args(flag), [flag]);
  }
  assert.deepEqual(args("serve", "--help"), ["serve", "--help"]);
  assert.deepEqual(args("search", "--", "--help"), ["--root", root, "search", "--", "--help"]);
  assert.deepEqual(args("serve", "--port", "0"), ["--root", root, "serve", "--port", "0"]);
  assert.deepEqual(args("--root", "other root", "doctor"), ["--root", "other root", "doctor"]);
  assert.deepEqual(args("status", "--root=other"), ["status", "--root=other"]);
  assert.deepEqual(args("search", "--", "--root"), ["--root", root, "search", "--", "--root"]);
});

test("template includes the Rust crate and executable wrapper without build artifacts", t => {
  const root = fixture(t);
  const toolchain = fs.readFileSync(new URL("../rust-toolchain.toml", import.meta.url), "utf8");
  fs.writeFileSync(path.join(root, "rust-toolchain.toml"), toolchain);
  fs.writeFileSync(path.join(root, "zstackd/Cargo.toml"), "[package]\n");
  fs.writeFileSync(path.join(root, "zstackd/target/release/zstackd"), "build artifact");
  const out = path.join(root, "export");
  execFileSync(process.execPath, ["scripts/sync-template.mjs", "--out", out], { cwd: root });
  fs.accessSync(path.join(out, "scripts/zstackd"), fs.constants.X_OK);
  assert.equal(fs.readFileSync(path.join(out, "rust-toolchain.toml"), "utf8"), toolchain);
  assert.equal(fs.readFileSync(path.join(out, "zstackd/Cargo.toml"), "utf8"), "[package]\n");
  assert.equal(fs.existsSync(path.join(out, "zstackd/target")), false);
});
