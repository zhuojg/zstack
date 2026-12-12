---
name: dependency-and-toolchain-upgrade
description: Run safe, tightly-scoped dependency, runtime, and container image upgrades respecting supply-chain age gates, upstream checksum verification, and atomic contract parity.
---

# SOP: Dependency & Toolchain Upgrade

Use this SOP for planned runtime, package manager, framework, lockfile, or container base-image upgrades.

## 1. Batching & Strict Holds

- **Split by risk tier**:
  - **Batch 1 (Low-risk patches & hygiene)**: security patches, compatible patch/minor bumps, unused dependency removal, runtime LTS patches, dev container patches.
  - **Batch 2+ (Focused framework/major PRs)**: isolate each breaking framework or major crate upgrade in its own PR.
- **Explicit Holds**: List every intentionally held package/cohort (e.g. known upstream regression pins, OS base image major jumps) in the Implementer prompt and PR summary so reviewers verify zero accidental bumps.

## 2. Supply-Chain & Artifact Verification

- **Respect release-age gates**: Satisfy repository `minimumReleaseAge` policies with **zero new exemptions**; if a target patch is newer than the age window, pick the latest eligible version or hold it cleanly.
- **Minimal lockfile graph diff**: Verify newly added/updated lockfile entries belong strictly to the intended upgrades (zero unintended drift or optional-dependency breakage) and run `--frozen-lockfile`.
- **Container & binary verification**: Before committing updated Docker image tags or bundled CLI versions, verify upstream multi-arch manifest indexes (`linux/amd64`, `linux/arm64`), git tags, and exact SHA-256 checksums for every downloaded binary.

## 3. Contract Parity & Baseline Isolation

- **Keep `engines` floor compatible** with active developer/CI runtimes while pinning `.node-version`, CI workflows, and Docker images to the new patch.
- **Sync version contracts & fixtures atomically**: Grep the repo for the old runtime/CLI version string so toolchain validators, schemas, and acceptance fixtures move in lockstep (no cross-file constant drift).
- **Verify baseline parity**: If any test suite fails locally, independently reproduce the exact failure on unmodified `origin/main` before claiming it is pre-existing.
