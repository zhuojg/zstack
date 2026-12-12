import fs from "node:fs";
import path from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
export { writeAtomicJson } from "./board-core.mjs";
import { writeAtomicJson, DEFAULT_LEASE_MINUTES, getPrUrls, isSafeTaskId, listActiveTaskStates, nowIso } from "./board-core.mjs";

const exec = promisify(execFile);
const repoPattern = /^[\w.-]+\/[\w.-]+$/;
const loginPattern = /^[a-z\d][a-z\d-]{0,38}$/i;
const MAX_TRANSIENT_BACKOFF_MS = 5 * 60 * 1000;
const DEFAULT_REQUEST_RETRY_DELAY_MS = 1200;
const defaults = {
  enabled: true,
  intervalSeconds: 60,
  watchReviewRequested: true,
  watchTrackedPrPush: true,
  watchTrackedPrComments: true,
};

function sanitizeErrorDetail(text) {
  if (!text) return "";
  const firstLine = String(text)
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean);
  if (!firstLine) return "";
  return firstLine
    .replace(/([a-z]+:\/\/)[^@\s]+@/gi, "$1***@")
    .replace(/\b(?:gh[pousr]_[A-Za-z0-9_]+|github_pat_[A-Za-z0-9_]+)\b/g, "***")
    .slice(0, 140);
}

function sleep(ms) {
  return new Promise((resolve) => {
    const t = setTimeout(resolve, ms);
    t.unref?.();
  });
}

// Top-level workers have a callback contract. Use the current phase's binding
// and a fresh task lease; missing author or liveness evidence keeps delivery on.
export function hasCallbackForPush(task, author, login) {
  if (task.owner !== "me" || !task.kind || task.kind === "review" ||
      !author || author.toLowerCase() !== login) return false;
  const threads = task.threads || {};
  const worker = {
    in_progress: threads.implementer,
    implementing: threads.implementer,
    reviewing: threads.reviewers?.at(-1) || threads.implementer,
    in_review: threads.reviewers?.at(-1) || threads.implementer,
    merging: threads.merger,
  }[task.phase];
  if (!worker?.thread_id || worker.settled || worker.settled_at || worker.callback_expected === false) return false;
  if (worker.status && !["running", "waiting", "queued", "starting", "preparing"].includes(worker.status)) return false;
  const heartbeat = Date.parse(task.updated_at || worker.bound_at);
  return Date.now() - heartbeat < (task.lease_minutes || DEFAULT_LEASE_MINUTES) * 60000;
}

function readJson(file, fallback) {
  try {
    return JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (error) {
    if (error.code === "ENOENT") return fallback;
    throw error;
  }
}

function normalizeRepo(value) {
  if (typeof value !== "string") return null;
  const name = value.replace(/^(?:https:\/\/)?github\.com\//i, "").replace(/\.git$/, "");
  return repoPattern.test(name) ? name.toLowerCase() : null;
}

function validateConfig(config) {
  if (!config || typeof config !== "object" || Array.isArray(config)) throw new Error("Invalid GitHub config");
  for (const key of Object.keys(config)) {
    const value = config[key];
    if (key === "repos" && Array.isArray(value) && value.every(normalizeRepo)) continue;
    if (key === "login" && typeof value === "string" && loginPattern.test(value)) continue;
    if (key === "intervalSeconds" && Number.isInteger(value) && value >= 1 && value <= 86400) continue;
    if (typeof defaults[key] === "boolean" && typeof value === "boolean") continue;
    throw new Error(`Invalid GitHub config field: ${key}`);
  }
  return config;
}

async function gh(args) {
  try {
    return { ...await exec("gh", ["api", "--hostname", "github.com", ...args], {
      timeout: 15000,
      maxBuffer: 16 * 1024 * 1024,
      env: { ...process.env, GH_PROMPT_DISABLED: "1", NO_COLOR: "1", CLICOLOR_FORCE: "0", GH_FORCE_TTY: "" },
    }), failed: false };
  } catch (error) {
    if (error.code === "ENOENT") throw new Error("GitHub CLI (gh) is not installed");
    if (error.killed) throw new Error("GitHub request timed out");
    return { stdout: error.stdout || "", stderr: error.stderr || "", failed: true };
  }
}

function emptyCursor(login = null) {
  return {
    login, lastSyncAt: null, lastAttemptAt: null, lastError: null, etags: {}, seenEvents: {},
    prHeads: {}, reviewRequests: {}, prClosed: {}, prLatestCommentId: {}, baselines: {}, recentEvents: [],
    stats: { notModified: 0, responses: 0, events: 0 },
  };
}

export function createGitHubPoller({ root, loadProjects, emit, requestRetryDelayMs } = {}) {
  const retryDelayMs = Number.isFinite(requestRetryDelayMs)
    ? requestRetryDelayMs
    : Number(process.env.ZSTACK_GITHUB_RETRY_DELAY_MS ?? DEFAULT_REQUEST_RETRY_DELAY_MS);
  const cache = path.join(root, ".zstack-cache");
  const cursorFile = path.join(cache, "github-cursor.json");
  const configFile = path.join(cache, "github-watch.json");
  let cursor = emptyCursor();
  let lastError = null;
  try {
    const loaded = readJson(cursorFile, {});
    cursor = { ...cursor, ...loaded, prClosed: { ...(loaded?.prClosed || {}) } };
  } catch {
    lastError = "GitHub cursor could not be read";
  }
  let cursorReadable = !lastError;
  let timer;
  let running;
  let started = false;
  let failures = 0;
  let retryAt = 0;
  let nextSyncAt = 0;
  let authenticatedLogin;
  let generation = 0;

  function config() {
    const stored = validateConfig(readJson(configFile, {}));
    const projects = loadProjects();
    const projectByRepo = Object.fromEntries(Object.values(projects)
      .map(project => [normalizeRepo(project.canonical_repo), project.slug]).filter(([repo]) => repo));
    return {
      ...defaults, ...stored,
      repos: [...new Set((stored.repos || Object.keys(projectByRepo)).map(normalizeRepo))],
      projectByRepo,
    };
  }

  function status() {
    let settings = defaults;
    let error = lastError;
    try {
      settings = config();
    } catch (err) {
      error = `GitHub configuration error: ${err.message}`;
    }
    const { projectByRepo, ...visible } = settings;
    return {
      ...visible, repos: visible.repos || [], login: visible.login || authenticatedLogin || cursor.login,
      running: Boolean(running), lastSyncAt: cursor.lastSyncAt, lastAttemptAt: cursor.lastAttemptAt || null, lastError: error,
      state: !settings.enabled ? "paused" : error ? "degraded" : cursor.lastSyncAt ? "active" : "starting",
      retryAt: retryAt > Date.now() ? new Date(retryAt).toISOString() : null,
      nextSyncAt: nextSyncAt > Date.now() ? new Date(nextSyncAt).toISOString() : null,
      stats: cursor.stats, recentEvents: cursor.recentEvents,
      launchd: { managed: process.platform === "darwin" && process.env.ZSTACK_LAUNCHD_LABEL === "dev.zstack.daemon" },
      pid: process.pid,
    };
  }

  function parseHttpResponse(stdout) {
    const blocks = String(stdout || "").split(/\r?\n\r?\n/);
    let headIdx = 0;
    while (headIdx + 1 < blocks.length && /^HTTP\/\S+\s+\d+/.test(blocks[headIdx + 1])) {
      headIdx++;
    }
    const head = blocks[headIdx] || "";
    const body = blocks.slice(headIdx + 1).join("\n\n");
    const code = Number(head.match(/^HTTP\/\S+\s+(\d+)/)?.[1]);
    const headers = new Map(head.split(/\r?\n/).slice(1).map(line => {
      const sep = line.indexOf(":");
      return [line.slice(0, sep).toLowerCase(), line.slice(sep + 1).trim()];
    }));
    return { code, headers, body };
  }

  async function requestOnce(endpoint, counts) {
    const cached = cursor.etags[endpoint];
    const args = ["--include", endpoint];
    if (cached?.etag) args.push("-H", `If-None-Match: ${cached.etag}`);
    const { stdout, stderr, failed } = await gh(args);
    const { code, headers, body } = parseHttpResponse(stdout);
    if (code === 304 && cached?.etag) {
      counts.notModified++;
      return { unchanged: true, next: cached.next };
    }
    if (code === 429 || code === 403) {
      const retryAfter = Number(headers.get("retry-after")) * 1000 || 0;
      const reset = headers.get("x-ratelimit-remaining") === "0"
        ? Number(headers.get("x-ratelimit-reset")) * 1000 : 0;
      if (code === 429 || retryAfter || reset || /secondary rate limit/i.test(stderr)) retryAt = Math.max(retryAt, reset, Date.now() + Math.max(60000, retryAfter));
    }
    if (failed || code !== 200) {
      const detail = sanitizeErrorDetail(stderr);
      const err = new Error(`GitHub ${endpoint.split("?")[0]}: ${code || "request failed"}${detail ? ` (${detail})` : ""}`);
      err.transient = !code || code === 502 || code === 503 || code === 504;
      throw err;
    }
    counts.responses++;
    const nextUrl = headers.get("link")?.match(/<([^>]+)>;\s*rel="next"/)?.[1];
    let next = null;
    if (nextUrl) {
      const url = new URL(nextUrl);
      if (url.origin !== "https://api.github.com") throw new Error("Unexpected GitHub pagination host");
      next = url.pathname.slice(1) + url.search;
    }
    return { data: JSON.parse(body), etag: headers.get("etag") || null, next };
  }

  async function request(endpoint, counts, stillCurrent) {
    try {
      return await requestOnce(endpoint, counts);
    } catch (error) {
      const isTimeout = /timed out/i.test(error?.message || "");
      if ((error?.transient || isTimeout) && (!stillCurrent || stillCurrent())) {
        if (retryDelayMs > 0) await sleep(retryDelayMs);
        if (!stillCurrent || stillCurrent()) {
          return await requestOnce(endpoint, counts);
        }
      }
      throw error;
    }
  }

  async function checkStream(key, endpoint, counts, handle, stillCurrent) {
    const updates = {};
    const items = [];
    const visited = new Set();
    while (endpoint && stillCurrent()) {
      if (visited.has(endpoint)) throw new Error("GitHub pagination repeated an endpoint");
      visited.add(endpoint);
      const page = await request(endpoint, counts, stillCurrent);
      if (!page.unchanged) {
        items.push(...(Array.isArray(page.data) ? page.data : [page.data]));
        updates[endpoint] = { etag: page.etag, next: page.next };
      }
      endpoint = page.next;
    }
    if (!stillCurrent()) return;
    await handle(items, !cursor.baselines[key]);
    if (!stillCurrent()) return;
    Object.assign(cursor.etags, updates);
    cursor.baselines[key] = true;
    writeAtomicJson(cursorFile, cursor);
  }

  async function run(currentGeneration) {
    const counts = { notModified: 0, responses: 0, events: 0 };
    const stillCurrent = () => started && generation === currentGeneration;
    const report = () => ({
      ...counts, allNotModified: counts.notModified > 0 && counts.responses === 0 && !lastError,
      state: status().state, error: lastError,
    });
    try {
      const cfg = config();
      if (!cfg.enabled || Date.now() < retryAt) return report();
      if (!cursorReadable) {
        cursor = { ...emptyCursor(), ...readJson(cursorFile, {}) };
        cursorReadable = true;
      }
      if (!authenticatedLogin) {
        const user = await gh(["user", "--jq", ".login"]);
        if (user.failed || !loginPattern.test(user.stdout.trim())) {
          throw new Error("GitHub login could not be verified. Check gh auth status and connectivity.");
        }
        authenticatedLogin = user.stdout.trim().toLowerCase();
      }
      const login = cfg.login?.toLowerCase() || authenticatedLogin;
      if (!stillCurrent()) return report();
      if (cursor.login !== login || cursor.authenticatedLogin !== authenticatedLogin) {
        cursor = { ...emptyCursor(login), authenticatedLogin };
      }
      const tracked = new Map();
      const activeUrls = new Set();
      for (const task of listActiveTaskStates(root)) {
        for (const url of getPrUrls(task)) {
          const match = String(url).match(/^https:\/\/github\.com\/([\w.-]+\/[\w.-]+)\/pull\/([1-9]\d*)\/?$/i);
          if (!match) continue;
          const slug = match[1].toLowerCase();
          const key = `${slug}#${match[2]}`;
          activeUrls.add(key);
          if (["done", "completed", "merged_pending_release"].includes(task.phase) || !isSafeTaskId(task.task_id)) continue;
          if (!cfg.repos.includes(slug)) continue;
          if (!tracked.has(key)) tracked.set(key, []);
          tracked.get(key).push(task);
        }
      }
      const errors = [];
      const syncStream = async (...args) => {
        if (!stillCurrent() || Date.now() < retryAt) return;
        try {
          await checkStream(...args, stillCurrent);
        } catch (error) {
          errors.push(error.message);
        }
      };
      const notify = async (kind, key, details, baseline, quiet = false) => {
        const id = `${kind}:${key}`;
        if (!stillCurrent() || cursor.seenEvents[id]) return;
        if (!baseline) {
          const ts = nowIso();
          const event = { kind, source: "github-poller", event_key: id, ...details };
          const result = await emit(event, { quiet });
          cursor.recentEvents.unshift({ ...event, ts, delivery: result.action.delivery });
          cursor.recentEvents = cursor.recentEvents.slice(0, 20);
          counts.events++;
        }
        cursor.seenEvents[id] = nowIso();
      };
      for (const repo of cfg.repos) {
        if (!cfg.watchReviewRequested) break;
        const stream = `review:${repo}`;
        await syncStream(stream, `repos/${repo}/pulls?state=open&per_page=100`, counts, async (prs, baseline) => {
          for (const pr of prs) {
            if (!Number.isSafeInteger(pr.number) || !/^[a-f0-9]{40}$/i.test(pr.head?.sha)) continue;
            const key = `${repo}#${pr.number}`;
            const requested = pr.requested_reviewers?.some(person => person.login?.toLowerCase() === login) || false;
            const assigned = pr.assignees?.some(person => person.login?.toLowerCase() === login);
            const author = pr.user?.login?.toLowerCase() || "";
            const teammateReadyForReview = !pr.draft && Boolean(author) && author !== login;
            const prior = cursor.reviewRequests[key];
            const newRequest = requested && !prior?.requested;
            const round = (prior?.round || 0) + Number(newRequest);
            if ((requested || assigned || teammateReadyForReview) && (!activeUrls.has(key) || newRequest)) {
              const legacyKey = `${key}@${pr.head.sha}`;
              const newTrackedRequest = activeUrls.has(key) && prior && newRequest;
              const eventKey = newTrackedRequest || (requested && round > 1) ? `${key}:request:${round}` : legacyKey;
              await notify("github_pr_review_requested", eventKey, {
                pr_url: `https://github.com/${repo}/pull/${pr.number}`, pr_number: pr.number,
                head_sha: pr.head.sha, project_slug: cfg.projectByRepo[repo] || null,
              }, baseline);
            }
            cursor.reviewRequests[key] = { requested, round };
          }
        });
      }
      for (const [key, tasks] of tracked) {
        const [repo, number] = key.split("#");
        const prDetails = { pr_url: `https://github.com/${repo}/pull/${number}`, pr_number: Number(number) };
        const pull = `repos/${repo}/pulls/${number}`;
        if (cfg.watchTrackedPrPush) {
          await syncStream(`head:${key}`, pull, counts, async ([pr]) => {
            if (pr?.state) {
              if (pr.state === "open") delete cursor.prClosed[key];
              else cursor.prClosed[key] = true;
            }
            const sha = pr?.head?.sha;
            if (!/^[a-f0-9]{40}$/i.test(sha)) return;
            for (const task of tasks) {
              const taskKey = `${task.task_id}:${key}`;
              const previous = cursor.prHeads[taskKey];
              if (previous !== sha) {
                await notify("github_pr_synchronized", `${task.task_id}@${sha}`, {
                  ...prDetails, task_id: task.task_id, project_slug: task.project_slug, head_sha: sha,
                }, !previous || pr.state !== "open", hasCallbackForPush(task, pr.user?.login, login));
                if (stillCurrent()) cursor.prHeads[taskKey] = sha;
              }
            }
          });
        }
        if (!cfg.watchTrackedPrComments || cursor.prClosed?.[key]) continue;
        for (const [type, endpoint] of [
          ["issue", `repos/${repo}/issues/${number}/comments`],
          ["review_comment", `${pull}/comments`],
          ["review", `${pull}/reviews`],
        ]) {
          const stream = `comment:${key}:${type}`;
          await syncStream(stream, `${endpoint}?per_page=100`, counts, async (comments, baseline) => {
            for (const comment of comments) {
              if (!Number.isSafeInteger(comment.id) || !comment.user?.login) continue;
              if (type === "review" && (!comment.submitted_at || !comment.body?.trim())) continue;
              const own = comment.user.login.toLowerCase() === login;
              await notify("github_pr_commented", `${key}:${type}:${comment.id}`, {
                ...prDetails, task_id: tasks[0].task_id, project_slug: tasks[0].project_slug,
                comment_id: comment.id, comment_type: type,
              }, baseline || own);
              cursor.prLatestCommentId[stream] = Math.max(cursor.prLatestCommentId[stream] || 0, comment.id);
            }
          });
        }
      }
      if (!stillCurrent()) return report();
      cursor.lastAttemptAt = nowIso();
      if (errors.length) throw new Error(errors.length > 1 ? `${errors[0]} (+${errors.length - 1} more)` : errors[0]);
      cursor.lastSyncAt = cursor.lastAttemptAt;
      lastError = null;
      failures = 0;
      retryAt = 0;
    } catch (error) {
      cursor.lastAttemptAt = nowIso();
      lastError = error.message;
      failures++;
    }
    for (const key of Object.keys(counts)) cursor.stats[key] += counts[key];
    cursor.lastError = lastError;
    if (cursorReadable) {
      try {
        writeAtomicJson(cursorFile, cursor);
      } catch {
        lastError = "GitHub cursor could not be written";
        failures++;
      }
    }
    return report();
  }

  function schedule(delay) {
    clearTimeout(timer);
    nextSyncAt = 0;
    if (!started) return;
    const settings = status();
    if (!settings.enabled) return;
    const interval = settings.intervalSeconds * 1000;
    const maxBackoff = Math.max(interval, MAX_TRANSIENT_BACKOFF_MS);
    const backoff = failures ? Math.min(maxBackoff, interval * 2 ** Math.min(failures, 6)) : interval;
    const waitMs = Math.max(0, Math.max(delay ?? backoff, retryAt - Date.now()));
    nextSyncAt = Date.now() + waitMs;
    timer = setTimeout(sync, waitMs);
    timer.unref();
  }

  function sync() {
    if (!running) {
      clearTimeout(timer);
      nextSyncAt = 0;
      running = run(generation).finally(() => {
        running = null;
        schedule();
      });
    }
    return running;
  }

  return {
    status, sync,
    start() {
      started = true;
      schedule(0);
    },
    stop() {
      started = false;
      generation++;
      nextSyncAt = 0;
      clearTimeout(timer);
    },
    update(patch) {
      try {
        validateConfig(patch);
        if (Object.keys(patch).some(key => !["enabled", "intervalSeconds"].includes(key))) {
          throw new Error("Only enabled and intervalSeconds can be changed through the dashboard");
        }
      } catch (error) {
        error.statusCode = 400;
        throw error;
      }
      writeAtomicJson(configFile, { ...validateConfig(readJson(configFile, {})), ...patch });
      if (patch.enabled !== undefined) generation++;
      schedule(patch.enabled ? 0 : undefined);
      return status();
    },
  };
}
