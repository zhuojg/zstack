# zstack

The `zstackd` Rust binary runs the T3 Code control plane, including every
public CLI command and the loopback dashboard at `http://127.0.0.1:4390`.
Task files are authoritative. The local SQLite search index is rebuildable.

> **Public Repository**: Sanitized zstack control plane for T3 Code. Keep project registries, operational state and personal memory in a private checkout. Never commit secrets, raw production logs or customer PII.

## Structure

- **Generic Layer (reusable / future template extractable)**:
  - `AGENTS.md` (`CLAUDE.md` symlink): minimal orchestrator entrypoint
  - `.agents/`, `.claude/`, & `.codex/`: deterministic harness guardrails across all 3 T3 providers (`antigravity` / `claudeAgent` / `codex`) sharing `scripts/guard-policy.mjs` and `.agents/skills -> ../skills`
  - `policies/`: versioned non-negotiable governance rules
  - `roles/`: role contracts (`orchestrator`, `implementer`, `reviewer`, `investigator`, `merger`)
  - `skills/`: on-demand SOPs (`agentskills.io` format)
  - `schemas/` & `scripts/zstack`: JSON schemas and the shell entry point for `zstackd`
  - `projects/_template/`: template for onboarding new projects
- **Private Data Layer (personal operational state)**:
  - `projects/<slug>/`: per-project registry & out-of-repo SOPs
  - `memory/`: curated preferences & project facts (with source, confidence, TTL)
  - `tasks/`: active & archived task state machines (`state.json`, `events.jsonl`, `receipts/`)

## Build

From the repository root, use the pinned Rust toolchain and Git. After the
first build, add `--offline` when the locked dependencies are cached.

```sh
cargo build --release --locked --manifest-path zstackd/Cargo.toml
./scripts/zstack --help
```

Both `./scripts/zstack` and `./scripts/zstackd` use the release binary in
this checkout. Pass `--root <directory>` to select another workspace.
The lightweight agent hooks still use Node.js.

## Quick CLI Reference

```bash
./scripts/zstack status
./scripts/zstack doctor --json
./scripts/zstack active --live
./scripts/zstack init-task example-demo example "Task title"
./scripts/zstack next-request-id example-demo review-r1 sha-2194243d
./scripts/zstack check-receipt example-demo tasks/active/.../receipts/review.json --pinned-sha 2194243d --role reviewer
./scripts/zstack merge-gate example-demo
./scripts/zstack reindex
./scripts/zstack check-secrets
./scripts/zstack push-private --dry-run
./scripts/zstack sync-template --dry-run
```

Use `./scripts/zstack push-private [--remote <name>] [--branch <name>] [--dry-run]`
to synchronize a configured private remote. It defaults to `origin/main`,
requires a clean worktree on the target branch, and runs the full
`check-secrets` scan before a fast-forward push. Configure the public remote
as `template` so the command can reject aliases of its URL. The JSON result
includes the local commit, remote branch readback, and scanner results.
Use `./scripts/zstack sync-template --push` for the sanitized public export.

For a local copy, use `./scripts/zstack sync-template --out <empty-directory>`.
The exporter includes only framework files and clean skeletons. Private projects
require sanitization rules in `projects/sync-template.private.json`. The exporter
checks paths, symlink targets and contents before writing files or publishing.
The first commit starts an independent history. Later pushes extend only the
public branch and leave it unchanged when the exported tree is identical.

## Dashboard and background service

Run `./scripts/zstack serve` and open [the dashboard](http://127.0.0.1:4390).
It starts read-only. Use `serve --write` for edits and webhook delivery.
With an authenticated GitHub CLI, the watcher checks configured repositories
and tracked PRs using ETags. Use `serve --port 0 --no-github-poll` for a free
port without GitHub requests. Run `./scripts/zstack board` to regenerate Markdown.

For a background process, use `./scripts/zstack daemon start`. Manage it with
`daemon status`, `daemon logs`, `daemon restart` and `daemon stop`. On macOS,
`daemon install --dry-run` prints the writable login service configuration.
Use `daemon install` to register it and `daemon uninstall` to remove it.
Keep a single writer per checkout. See the [Rust guide](zstackd/README.md)
and [migration notes](zstackd/MIGRATION.md) before switching an existing service.

## Verification

```sh
cargo fmt --manifest-path zstackd/Cargo.toml -- --check
cargo clippy --manifest-path zstackd/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path zstackd/Cargo.toml
./scripts/zstack check-secrets
./scripts/zstack sync-template --dry-run
```

Tests use temporary Git repositories, a mock GitHub CLI and loopback webhook receivers.

