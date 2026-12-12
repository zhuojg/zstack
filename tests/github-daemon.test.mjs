import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHmac } from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { Script } from "node:vm";

const root = fileURLToPath(new URL("..", import.meta.url));
const port = 4398;
const base = `http://127.0.0.1:${port}`;
const shaA = "a".repeat(40);
const shaB = "b".repeat(40);

async function api(endpoint, method = "GET", body, headers = {}) {
  return fetch(base + endpoint, {
    method,
    headers: { "Content-Type": "application/json", ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

test("GitHub watcher through the board and signed webhook", { timeout: 35000 }, async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "zstack-github-"));
  const cache = path.join(dir, ".zstack-cache");
  const input = path.join(dir, "github.json");
  const write = (name, value) => fs.writeFileSync(name, JSON.stringify(value));
  let child;
  const received = [];
  const receiver = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    received.push({ raw: Buffer.concat(chunks), signature: req.headers["x-zstack-signature"] });
    res.writeHead(204).end();
  });
  t.after(async () => {
    if (child && child.exitCode === null) {
      const exited = once(child, "exit");
      child.kill();
      await exited;
    }
    receiver.closeAllConnections();
    await new Promise(resolve => receiver.close(resolve));
    fs.rmSync(dir, { recursive: true, force: true });
  });
  receiver.listen(0, "127.0.0.1");
  await once(receiver, "listening");

  for (const entry of ["scripts", ".zstack-cache", "projects/example", "tasks/active/example-2", "bin"]) {
    fs.mkdirSync(path.join(dir, entry), { recursive: true });
  }
  for (const file of ["zstack", "board-core.mjs", "dashboard-server.mjs", "dashboard-ui.html", "github-poller.mjs"]) {
    fs.copyFileSync(path.join(root, "scripts", file), path.join(dir, "scripts", file));
  }
  const secret = "local-test-signature-fixture";
  write(path.join(cache, "webhook.json"), { webhook_url: `http://127.0.0.1:${receiver.address().port}`, secret });
  write(path.join(cache, "github-watch.json"), { intervalSeconds: 3600 });
  fs.writeFileSync(path.join(dir, "projects/example/project.yaml"), 'repository:\n  canonical: "github.com/owner/repo"\n');
  write(path.join(dir, "tasks/active/example-2/state.json"), {
    task_id: "example-2", project_slug: "example", phase: "in_progress",
    pull_request: { url: "https://github.com/owner/repo/pull/2" },
  });
  fs.writeFileSync(path.join(dir, "bin/gh"), `#!${process.execPath}
const fs = require("node:fs");
const crypto = require("node:crypto");
const argv = process.argv.slice(2);
const fixture = JSON.parse(fs.readFileSync(process.env.ZSTACK_TEST_GITHUB, "utf8"));
if (argv.includes("user")) {
  if (fixture.unauthenticated) process.exit(1);
  console.log("your-org");
  process.exit(0);
}
const key = argv[argv.indexOf("--include") + 1];
const data = fixture[key];
if (data === undefined) process.exit(1);
const payload = JSON.stringify(data);
const tag = '"' + crypto.createHash("sha256").update(payload).digest("hex") + '"';
if (argv.includes("If-None-Match: " + tag)) {
  process.stdout.write("HTTP/2.0 304 Not Modified\\r\\n\\r\\n");
  process.exit(1);
}
const link = key === "repos/owner/repo/pulls?state=open&per_page=100"
  ? "Link: <https://api.github.com/repos/owner/repo/pulls?page=2>; rel=\\"next\\"\\r\\n" : "";
process.stdout.write("HTTP/2.0 200 OK\\r\\nETag: " + tag + "\\r\\n" + link + "\\r\\n" + payload);
`, { mode: 0o700 });

  const list = "repos/owner/repo/pulls?state=open&per_page=100";
  const page2 = "repos/owner/repo/pulls?page=2";
  const head = "repos/owner/repo/pulls/2";
  const issue = "repos/owner/repo/issues/2/comments?per_page=100";
  const inline = "repos/owner/repo/pulls/2/comments?per_page=100";
  const reviews = "repos/owner/repo/pulls/2/reviews?per_page=100";
  const reviewer = { login: "your-org" };
  const pr = (number, field) => ({ number, head: { sha: shaA }, [field]: [reviewer] });
  const comment = (id, login = "another-user") => ({ id, user: { login }, body: "untrusted test comment" });
  const fixture = {
    [list]: [pr(1, "requested_reviewers"), pr(2, "assignees")],
    [page2]: [],
    [head]: { state: "open", head: { sha: shaA } },
    [issue]: [comment(10)],
    [inline]: [comment(11)],
    [reviews]: [{ ...comment(12), submitted_at: "2026-01-01T00:00:00Z" }],
  };
  write(input, fixture);

  async function start() {
    child = spawn(process.execPath, ["scripts/zstack", "serve", "--port", String(port)], {
      cwd: dir, env: { ...process.env, PATH: `${dir}/bin:${process.env.PATH}`, ZSTACK_TEST_GITHUB: input },
      stdio: ["ignore", "pipe", "pipe"],
    });
    const ready = await Promise.race([
      once(child.stdout, "data").then(([data]) => data.toString()),
      once(child, "exit").then(([code]) => `exit ${code}`),
    ]);
    assert.match(ready, /127\.0\.0\.1:4398/);
  }
  const sync = async () => (await api("/api/github/sync", "POST", {})).json();
  const status = async () => (await api("/api/github/status")).json();
  await start();
  assert.equal((await sync()).events, 0);
  assert.equal(received.length, 0);
  assert.deepEqual((await status()).repos, ["owner/repo"]);
  assert.equal((await sync()).allNotModified, true);

  fixture[page2].push(
    pr(3, "requested_reviewers"),
    pr(4, "assignees"),
    { number: 5, head: { sha: shaA }, draft: false, user: { login: "teammate" } },
    { number: 6, head: { sha: shaA }, draft: true, user: { login: "teammate" } },
    { number: 7, head: { sha: shaA }, draft: false, user: reviewer },
  );
  fixture[head].head.sha = shaB;
  fixture[issue].push(comment(13, "your-org"), comment(14));
  fixture[inline].push(comment(14));
  fixture[reviews].push({ ...comment(15), submitted_at: "2026-01-02T00:00:00Z" });
  write(input, fixture);
  assert.equal((await sync()).events, 7);
  assert.deepEqual(received.map(({ raw }) => JSON.parse(raw).action.kind), [
    "github_pr_review_requested", "github_pr_review_requested", "github_pr_review_requested", "github_pr_synchronized",
    "github_pr_commented", "github_pr_commented", "github_pr_commented",
  ]);
  assert.equal(JSON.parse(received[2].raw).action.pr_number, 5);
  const inbox = fs.readFileSync(path.join(cache, "inbox.jsonl"), "utf8");
  for (const { raw, signature } of received) {
    const payload = JSON.parse(raw);
    assert.equal(signature, "sha256=" + createHmac("sha256", secret).update(raw).digest("hex"));
    assert.equal(payload.source, "zstack-dashboard");
    assert.equal(payload.action.source, "github-poller");
    assert.equal(payload.action_id, payload.action.id);
    assert.ok(inbox.includes(payload.action_id));
    assert.doesNotMatch(raw.toString(), /untrusted test comment|"comment_id":13/);
  }
  assert.equal((await sync()).events, 0);
  assert.equal((await api("/api/github/config", "PATCH", { intervalSeconds: 0 })).status, 400);
  assert.equal((await api("/api/github/config", "PATCH", { enabled: false }, { Origin: "https://example.com" })).status, 403);
  assert.equal((await (await api("/api/github/config", "PATCH", { enabled: false, intervalSeconds: 120 })).json()).state, "paused");
  assert.equal((await sync()).notModified, 0);
  assert.equal((await (await api("/api/github/config", "PATCH", { enabled: true })).json()).intervalSeconds, 120);
  assert.equal((await sync()).allNotModified, true);

  let exit = once(child, "exit");
  child.kill();
  await exit;
  await start();
  assert.equal((await sync()).allNotModified, true);
  assert.equal(received.length, 7);
  assert.equal((await status()).stats.events, 7);

  delete fixture[head];
  write(input, fixture);
  assert.match((await sync()).error, /request failed/);
  assert.equal((await status()).state, "degraded");
  fixture[head] = { state: "open", head: { sha: shaB } };
  write(input, fixture);
  assert.equal((await sync()).allNotModified, true);
  assert.equal((await status()).state, "active");

  const stateFile = path.join(dir, "tasks/active/example-2/state.json");
  const active = { ...JSON.parse(fs.readFileSync(stateFile)), kind: "feature", owner: "me", phase: "implementing",
    updated_at: new Date().toISOString(), threads: { implementer: { thread_id: "worker" } } };
  write(stateFile, active);
  fixture[head].user = reviewer;
  fixture[head].head.sha = "c".repeat(40);
  fixture[issue].push(comment(16));
  fixture[list][1].requested_reviewers = [reviewer];
  write(input, fixture);
  assert.equal((await sync()).events, 3);
  assert.deepEqual(received.slice(7).map(({ raw }) => JSON.parse(raw).action.kind), ["github_pr_review_requested", "github_pr_commented"]);
  const quiet = (await status()).recentEvents.find(event => event.delivery === "quiet-sync");
  assert.equal(quiet.head_sha, fixture[head].head.sha);
  const rows = fs.readFileSync(path.join(cache, "inbox.jsonl"), "utf8").trim().split("\n").map(JSON.parse);
  assert.equal(rows.find(row => row.event_key === quiet.event_key).delivery_attempts, 0);
  fixture[head].user = { login: "colleague" };
  fixture[head].head.sha = "d".repeat(40);
  write(input, fixture);
  await sync();
  assert.equal(JSON.parse(received.at(-1).raw).action.head_sha, fixture[head].head.sha);
  active.kind = "review";
  write(stateFile, active);
  fixture[head].user = reviewer;
  fixture[head].head.sha = "e".repeat(40);
  write(input, fixture);
  await sync();
  assert.equal(JSON.parse(received.at(-1).raw).action.head_sha, fixture[head].head.sha);

  const page = await (await api("/")).text();
  const script = page.match(/<script>([\s\S]*?)<\/script>/)[1];
  new Script(script);
  assert.match(page, /class="github-trigger" id="github-trigger" aria-expanded="false" aria-controls="github-panel"/);
  for (const pattern of [/api\/github\/status/, /api\/github\/sync/, /api\/github\/config/, /api\/actions\/\$\{encodeURIComponent\(actionId\)\}\/retry/, /立即同步/, /暂停监听/]) {
    assert.match(page, pattern);
  }

  exit = once(child, "exit");
  child.kill();
  await exit;
  fixture.unauthenticated = true;
  write(input, fixture);
  await start();
  assert.match((await sync()).error, /gh auth status/);
  assert.equal((await status()).state, "degraded");
  assert.equal((await api("/api/health")).status, 200);
});

test("Webhook outbox auto-retries transient failures, skips handled actions, and supports manual retry", { timeout: 25000 }, async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "zstack-outbox-"));
  const cache = path.join(dir, ".zstack-cache");
  const testPort = 4397;
  const testBase = `http://127.0.0.1:${testPort}`;
  let child;
  let mode = "flaky";
  let calls = 0;
  const delivered = [];
  const receiver = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const raw = Buffer.concat(chunks);
    calls++;
    if (mode === "flaky" && calls <= 2) {
      res.writeHead(503).end("temporary relay outage");
      return;
    }
    if (mode === "bad-request") {
      res.writeHead(400).end("bad signature");
      return;
    }
    if (mode === "always-503") {
      res.writeHead(503).end("still down");
      return;
    }
    delivered.push({ raw, signature: req.headers["x-zstack-signature"] });
    res.writeHead(202).end("accepted");
  });
  t.after(async () => {
    if (child && child.exitCode === null) {
      const exited = once(child, "exit");
      child.kill();
      await exited;
    }
    receiver.closeAllConnections();
    await new Promise(resolve => receiver.close(resolve));
    fs.rmSync(dir, { recursive: true, force: true });
  });
  receiver.listen(0, "127.0.0.1");
  await once(receiver, "listening");

  for (const entry of ["scripts", ".zstack-cache", "projects/example", "tasks/active"]) {
    fs.mkdirSync(path.join(dir, entry), { recursive: true });
  }
  for (const file of ["zstack", "board-core.mjs", "dashboard-server.mjs", "dashboard-ui.html", "github-poller.mjs"]) {
    fs.copyFileSync(path.join(root, "scripts", file), path.join(dir, "scripts", file));
  }
  const secret = "outbox-test-secret";
  fs.writeFileSync(path.join(cache, "webhook.json"), JSON.stringify({
    webhook_url: `http://127.0.0.1:${receiver.address().port}`,
    secret,
  }));
  fs.writeFileSync(path.join(cache, "github-watch.json"), JSON.stringify({ enabled: false }));
  fs.writeFileSync(path.join(dir, "projects/example/project.yaml"), 'repository:\n  canonical: "github.com/owner/repo"\n');

  child = spawn(process.execPath, ["scripts/zstack", "serve", "--port", String(testPort)], {
    cwd: dir,
    env: {
      ...process.env,
      ZSTACK_WEBHOOK_TIMEOUT_MS: "2000",
      ZSTACK_WEBHOOK_RETRY_DELAYS_MS: "40,80",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const ready = await Promise.race([
    once(child.stdout, "data").then(([data]) => data.toString()),
    once(child, "exit").then(([code]) => `exit ${code}`),
  ]);
  assert.match(ready, /127\.0\.0\.1:4397/);

  const post = (endpoint, body, headers = {}) =>
    fetch(testBase + endpoint, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...headers },
      body: JSON.stringify(body),
    });

  // 1) Transient 503 on attempts 1 & 2, succeeds automatically on attempt 3
  const r1 = await (await post("/api/actions", { kind: "new_task", title: "Flaky delivery test" })).json();
  assert.equal(r1.action.delivery, "webhook-retrying");
  assert.equal(r1.action.delivery_attempts, 1);

  const deadline = Date.now() + 3000;
  let latest;
  while (Date.now() < deadline) {
    const snap = await (await fetch(`${testBase}/api/snapshot`)).json();
    latest = snap.inbox.find(item => item.id === r1.action.id);
    if (latest?.delivery === "t3-webhook") break;
    await new Promise(resolve => setTimeout(resolve, 40));
  }
  assert.equal(latest?.delivery, "t3-webhook");
  assert.equal(latest?.delivery_attempts, 3);
  assert.equal(delivered.length, 1);
  assert.equal(
    delivered[0].signature,
    "sha256=" + createHmac("sha256", secret).update(delivered[0].raw).digest("hex")
  );

  // 2) Non-retryable 400 stops immediately as webhook-failed, then manual retry succeeds once fixed
  mode = "bad-request";
  const r2 = await (await post("/api/actions", { kind: "new_task", title: "Manual retry test" })).json();
  assert.equal(r2.action.delivery, "webhook-failed");
  assert.equal(r2.action.delivery_status, 400);

  mode = "ok";
  const r2Retry = await (await post(`/api/actions/${encodeURIComponent(r2.action.id)}/retry`, {})).json();
  assert.equal(r2Retry.ok, true);
  assert.equal(r2Retry.action.delivery, "t3-webhook");
  assert.equal(delivered.length, 2);

  // 3) Anti-duplicate guard: if marked dispatched in inbox while retrying, Outbox cancels retries
  mode = "always-503";
  const callsBefore = calls;
  const r3 = await (await post("/api/actions", { kind: "new_task", title: "Dedup handled test" })).json();
  assert.equal(r3.action.delivery, "webhook-retrying");
  fs.appendFileSync(path.join(cache, "inbox.jsonl"), JSON.stringify({
    id: r3.action.id, ts: new Date().toISOString(), status: "dispatched",
  }) + "\n");
  await new Promise(resolve => setTimeout(resolve, 250));
  assert.equal(calls, callsBefore + 1);
  const conflictRes = await post(`/api/actions/${encodeURIComponent(r3.action.id)}/retry`, {});
  assert.equal(conflictRes.status, 409);
});

test("GitHub poller retries single transient request, skips completed tasks, and exposes nextSyncAt", { timeout: 25000 }, async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "zstack-gh-retry-"));
  const cache = path.join(dir, ".zstack-cache");
  const counterFile = path.join(dir, "counter.json");
  const testPort = 4396;
  const testBase = `http://127.0.0.1:${testPort}`;
  let child;
  t.after(async () => {
    if (child && child.exitCode === null) {
      const exited = once(child, "exit");
      child.kill();
      await exited;
    }
    fs.rmSync(dir, { recursive: true, force: true });
  });

  for (const entry of ["scripts", ".zstack-cache", "projects/example", "tasks/active/done-task", "bin"]) {
    fs.mkdirSync(path.join(dir, entry), { recursive: true });
  }
  for (const file of ["zstack", "board-core.mjs", "dashboard-server.mjs", "dashboard-ui.html", "github-poller.mjs"]) {
    fs.copyFileSync(path.join(root, "scripts", file), path.join(dir, "scripts", file));
  }
  fs.writeFileSync(path.join(cache, "github-watch.json"), JSON.stringify({ intervalSeconds: 60 }));
  fs.writeFileSync(path.join(dir, "projects/example/project.yaml"), 'repository:\n  canonical: "github.com/owner/repo"\n');
  fs.writeFileSync(path.join(dir, "tasks/active/done-task/state.json"), JSON.stringify({
    task_id: "done-task", project_slug: "example", phase: "completed",
    pull_request: { url: "https://github.com/owner/repo/pull/99" },
  }));
  fs.writeFileSync(counterFile, JSON.stringify({ listCalls: 0, failAll: false }));
  fs.writeFileSync(path.join(dir, "bin/gh"), `#!${process.execPath}
const fs = require("node:fs");
const argv = process.argv.slice(2);
const state = JSON.parse(fs.readFileSync(process.env.ZSTACK_COUNTER, "utf8"));
if (argv.includes("user")) {
  console.log("your-org");
  process.exit(0);
}
const key = argv[argv.indexOf("--include") + 1];
if (key.includes("/pulls/99")) {
  process.stderr.write("completed task PR must not be polled");
  process.exit(1);
}
if (state.failAll) {
  process.stderr.write("TLS handshake timeout\\n");
  process.exit(1);
}
state.listCalls++;
fs.writeFileSync(process.env.ZSTACK_COUNTER, JSON.stringify(state));
if (state.listCalls === 1) {
  process.stderr.write("unexpected EOF\\n");
  process.exit(1);
}
process.stdout.write("HTTP/1.1 200 Connection established\\r\\n\\r\\nHTTP/2.0 200 OK\\r\\nETag: \\"t1\\"\\r\\n\\r\\n[]");
`, { mode: 0o700 });

  child = spawn(process.execPath, ["scripts/zstack", "serve", "--port", String(testPort)], {
    cwd: dir,
    env: {
      ...process.env,
      PATH: `${dir}/bin:${process.env.PATH}`,
      ZSTACK_COUNTER: counterFile,
      ZSTACK_GITHUB_RETRY_DELAY_MS: "10",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const ready = await Promise.race([
    once(child.stdout, "data").then(([data]) => data.toString()),
    once(child, "exit").then(([code]) => `exit ${code}`),
  ]);
  assert.match(ready, /127\.0\.0\.1:4396/);

  const syncRes = await (await fetch(`${testBase}/api/github/sync`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: "{}",
  })).json();
  assert.equal(syncRes.error, null);
  assert.equal(syncRes.state, "active");

  fs.writeFileSync(counterFile, JSON.stringify({ listCalls: 2, failAll: true }));
  const failRes = await (await fetch(`${testBase}/api/github/sync`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: "{}",
  })).json();
  assert.match(failRes.error, /request failed \(TLS handshake timeout\)/);
  const st = await (await fetch(`${testBase}/api/github/status`)).json();
  assert.equal(st.state, "degraded");
  assert.ok(st.nextSyncAt, "nextSyncAt must be populated on degraded backoff");
});

test("daemon dry run generates a valid loopback launch agent", { skip: process.platform !== "darwin" }, () => {
  const plist = execFileSync(process.execPath, ["scripts/zstack", "daemon", "install", "--port", "4398", "--dry-run"], { cwd: root });
  const result = execFileSync("plutil", ["-lint", "-"], { input: plist, encoding: "utf8" });
  assert.match(result, /OK/);
  for (const pattern of [/dev\.zstack\.daemon/, /KeepAlive.*true/, /RunAtLoad.*true/, /127\.0\.0\.1/, /4398/, /daemon\.log/, /<key>HOME<\/key>/, /<key>PATH<\/key>/]) {
    assert.match(plist.toString(), pattern);
  }
});
