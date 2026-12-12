import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";

test("ingest a T3 output or stdin, pin reviews, and preserve state on rejection", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "zstack-ingest-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  for (const dir of ["scripts", "schemas"]) fs.cpSync(new URL(`../${dir}`, import.meta.url), path.join(root, dir), { recursive: true });
  const task = "example-task";
  const dir = path.join(root, "tasks/active", task);
  fs.mkdirSync(dir, { recursive: true });
  const state = path.join(dir, "state.json");
  const sha = "a".repeat(40);
  const url = "https://github.com/example/repo/pull/1";
  fs.writeFileSync(state, JSON.stringify({ task_id: task, phase: "implementing", threads: { implementer: { thread_id: "author" } } }));
  function run(args, input) {
    return spawnSync(process.execPath, ["scripts/zstack", ...args], { cwd: root, encoding: "utf8", input: JSON.stringify(input) });
  }
  const receipt = { contract_version: "1.0", task_id: task, step_id: "review-r1", role: "reviewer", status: "pass",
    git_evidence: { repo: "example/repo", base_sha: "b".repeat(40), head_sha: sha, working_tree_clean: true, changed_files: [], pr_url: url },
    checks: [], findings: [], open_risks: [], next_recommendation: "merge" };
  fs.writeFileSync(path.join(root, "output.txt"), JSON.stringify({ output: JSON.stringify(receipt) }));
  const args = ["ingest-receipt", task, receipt.step_id];
  const bind = ["--head-sha", sha, "--bind-role", "reviewer", "--thread-id"];
  const before = fs.readFileSync(state, "utf8");
  for (const [flags, data] of [
    [[...bind, "author"], receipt],
    [["--head-sha", "c".repeat(40)], receipt],
    [[], { ...receipt, checks: [{ result: "pass" }] }],
  ]) {
    assert.notEqual(run([...args, ...flags], data).status, 0);
    assert.equal(fs.readFileSync(state, "utf8"), before);
    assert.equal(fs.existsSync(path.join(dir, "receipts")), false);
  }
  const result = run([...args, "--from-file", "output.txt", ...bind, "independent", "--phase", "in_review", "--next-step", "gate", "--pr-url", url]);
  assert.equal(result.status, 0, result.stderr);
  const saved = JSON.parse(fs.readFileSync(state));
  assert.deepEqual(saved.pull_request, { url, head_sha: sha });
  assert.equal(saved.phase, "in_review");
  assert.equal(saved.next_step, "gate");
  const gate = saved.gates.independent_review_pass;
  assert.equal(gate.satisfied, true);
  assert.equal(gate.reviewer_thread_id, "independent");
  assert.equal(gate.verified_head_sha, sha);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(root, gate.receipt_path))), receipt);
  assert.ok(fs.existsSync(path.join(root, "tasks/BOARD.md")));
  assert.equal(run(["check-receipt", task, gate.receipt_path, "--role", "reviewer", "--pinned-sha", sha]).status, 0);
  const blocked = { ...receipt, step_id: "review-r2", status: "blocked" };
  assert.equal(run(["ingest-receipt", task, blocked.step_id], blocked).status, 0);
  assert.equal(JSON.parse(fs.readFileSync(state)).gates.independent_review_pass.satisfied, false);
  assert.equal(JSON.parse(run(args, receipt).stdout).already_ingested, true);
  assert.equal(JSON.parse(fs.readFileSync(state)).gates.independent_review_pass.satisfied, false);
});
