---
name: anti-defensive-triage
description: Filter speculative defensive-programming suggestions out of Reviewer findings and keep implementations and one-off ops minimal.
---

# SOP: Anti-Defensive Engineering & Review Triage

Apply this filter whenever triaging Reviewer findings (especially from thorough code-review models) or scoping implementation and one-off operational tasks.

## 1. Implementation Simplicity Rules

- **No unrequested switches or transitional scaffolding**: Do not add feature flags, env mode toggles (`legacy|shadow|unified`), single-tenant canary parameters, shadow dual-read comparators, or compatibility branches for retired/broken legacy logic unless explicitly requested by the user.
- **Honor explicit user scope narrowing**: When the user confirms a simplified assumption (e.g. "no concurrent writes", "downtime window is acceptable", "drop legacy fallback"), remove those guards explicitly from worker prompts instead of leaving defensive code behind.
- **Keep one-off ops minimal (2-round circuit breaker)**: One-off data repairs, backfills, or release steps must use minimal direct scripts (no signed tarball builders, multi-snapshot engines, or redundant verification harnesses). If an operational approach is blocked 2 consecutive rounds, stop and propose a minimal direct alternative to the user.

## 2. Orchestrator Review Triage Filter

Before forwarding Reviewer findings to an Implementer (or drafting external PR feedback), classify every finding:

- **Keep & Forward (Real Defects)**:
  - **Platform purity violations**: App/UI-specific special logic, BFF page aggregations disguised as public platform Open APIs, fake cross-domain endpoints without real underlying bindings, or UI-only flags leaking into platform contracts
  - **Over-defensive bloat (anti-Sol audit)**: Disproportionate defensive ceremony (over-engineered multi-field HMAC cursors, bespoke abortable read wrappers, speculative cross-layer re-reads/guards, unrequested compat shims) that inflates complexity without proportional domain value
  - Correctness bugs, data corruption, precision loss, or silent error swallowing
  - Real authorization, tenant isolation, or secret-handling flaws
  - Contract, schema, migration-collision, or build/test breakages
- **Dismiss or Downgrade (Speculative Defensive Fluff)**:
  - Extra feature flags, fallback modes, or shadow dual-run paths
  - Per-request / per-pool-checkout probes for hypothetical mid-flight infrastructure tampering
  - Heavy "provable identity" protocols beyond simple normalization
  - Compatibility shims for retired or intentionally removed features
- **Auditability**: Record every dismissed suggestion with its reason in `tasks/active/<task-id>/events.jsonl` (`review_r<n>_triaged`).
