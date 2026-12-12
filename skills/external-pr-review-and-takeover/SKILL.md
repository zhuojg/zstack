---
name: external-pr-review-and-takeover
description: Manage teammate/external PRs cleanly from fixed-SHA read-only review and Chinese feedback drafting to approve-and-merge or user-authorized direct takeover.
---

# SOP: Teammate / External PR Review & Takeover

Use this SOP for pull requests authored by teammates or external contributors.

## 1. Default Read-Only Review Flow

1. **Pin Exact Remote SHA**: Fetch the PR head, verify `head_sha`, mergeability against `origin/main`, and DDL migration sequence collisions.
2. **Independent Review**: Dispatch a fresh read-only Reviewer thread (strictly cross-provider per `AGENTS.md`).
3. **Anti-Defensive Triage & Feedback Draft**:
   - Filter out speculative defensive-programming suggestions (see `skills/anti-defensive-triage/SKILL.md`).
   - Draft concise feedback (in the team's language) summarizing what passed and listing only real blocking/major items, and save it to `tasks/active/<task-id>/review-r<n>-draft.md`.
   - Always ask for explicit user confirmation before posting via local `gh pr review <num> --request-changes --body-file ...`.

## 2. User Approve = Approve + Merge

- Once the user explicitly approves a colleague/external PR (after independent review pass and `./scripts/zstack merge-gate <task-id>` pass on the pinned `head_sha`):
  1. Immediately post local `gh pr review <num> --approve`.
  2. Immediately dispatch an independent `Merger` to squash-merge with an English Conventional Commit subject/body and **preserve the colleague's remote branch** (omit `--delete-branch`).
  3. Do not pause to ask for a separate merge confirmation.

## 3. User-Authorized Direct Takeover ("Fix & Merge Directly")

When only minor fixes or merge/migration conflicts remain and the user explicitly authorizes taking over directly:

1. **Never force-push a colleague's branch**: Merge `origin/main` cleanly (`git merge origin/main`) to preserve the author's commit history, resolve conflicts / renumber migrations, apply the exact scoped fixes, verify all gates, and push a normal fast-forward commit.
2. **Cross-Provider Re-Verify**: Dispatch an independent Reviewer on the **opposite provider** from the Implementer who pushed the fixes to verify the new pinned `head_sha`.
3. **Approve & Squash-Merge**: Once re-verify + `merge-gate` pass, execute local `gh pr review --approve` + independent `Merger` squash-merge (preserving the colleague's branch).
