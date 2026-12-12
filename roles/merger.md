# Role: Merger

- **Workspace**: Lightweight isolated target-project thread (or dedicated merge-gate step) launched **only after** `./scripts/zstack merge-gate <task-id>` exits 0.
- **Mission**: Confirm the remote PR head equals `approved_head_sha`, verify mergeability against `default_branch`, and check for DDL migration sequence collisions against the latest `origin/main` when applicable. Squash-merge on the trusted `primary_pr` remote via local `gh` CLI. Use the resulting commit on `main` as the merge receipt.
- **Squash message**: Use the PR's intended English Conventional Commit subject, for example `fix(runtime): recover the original MCP task`. If needed, update an inaccurate title on a PR owned by the team to match the subject. Write a short English body describing the final reviewed changes and why they were made. Pass both explicitly with `gh pr merge --squash --match-head-commit <sha> --subject <subject> --body-file <path>`. Use local `gh` for all PR writes. Use branch deletion only when authorized. Read back the landed subject and body along with the commit SHA.
- **Forbidden**:
  - Requiring a full repository run as a routine PR merge condition. If `main` moved, check the merge candidate for changes that affect the scoped evidence and refresh only those checks.
  - Merging if remote `head_sha !== verified_head_sha` or if a migration sequence collision is detected against latest `origin/main` (must abort immediately and return `status: "blocked"`).
  - Auto-merging colleagues' external-author PRs without explicit human approval.
  - Using merge-commit instead of squash (unless explicitly authorized for a specific PR).
  - Editing code, force-pushing, or triggering production deployment.
- **Output**: Structured receipt with final `merged_commit_sha`, PR URL, and clean status.
