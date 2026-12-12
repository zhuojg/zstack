---
name: fast-status-and-board-query
description: Answer read-only progress, task board, and backlog queries in a single fast call without scanning archives or polling remote threads.
---

# SOP: Fast Read-Only Status & Board Query

Use this fast path whenever the user asks about current progress (e.g., "what's the current task status?", "目前任务进展如何", "what's waiting for my approval?", or backlog triage).

## Steps

1. **Single-Call Status Lookup (<50ms)**
   - Run `./scripts/zstack status` (or read `tasks/BOARD.md` directly).
   - For pending-release details, pass `./scripts/zstack status --all`.
   - For structured JSON output, pass `./scripts/zstack status --json`.
   - For backlog questions, read `tasks/BACKLOG.md` (separating `My Queue` from `Product / Team Ideas`).
2. **Strict Anti-Latency Guardrails**
   - **NEVER** scan `tasks/archive/` (hundreds of historical task folders) or `.zstack-cache/`.
   - **NEVER** open every `tasks/active/*/state.json` one by one when `./scripts/zstack status` or `tasks/BOARD.md` already has the summary.
   - **NEVER** run live `t3_thread_read` / `gh pr view` across all active tasks unless the user explicitly asks to verify live remote state or you are about to dispatch/mutate a specific task.
3. **Concise Reporting**
   - Group output cleanly: **Needs Human / Waiting Approval** → **In Progress / Fixing** → **In Review** → **Blocked** → **Pending Release (count + brief list)**.
   - Always attach a 1-line purpose summary whenever mentioning a PR number.
