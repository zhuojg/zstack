---
name: db-migration-and-data-plane-guard
description: Enforce pure DDL vs resumable data-backfill separation, target DB version compatibility, sequence collision checks, and strict control-plane vs data-plane database isolation.
---

# SOP: Database Migration & Data-Plane Isolation Guard

Apply this SOP for every PR touching SQL migrations, ORM schemas, database pools, or tenant-managed storage.

## 1. Pure DDL vs. Resumable Backfill Separation

- **1 PR = at most 1 pure DDL migration**: Keep DDL migrations (`CREATE TABLE`, `ALTER TABLE`, `CREATE INDEX`) fast and schema-only.
- **Never embed heavy data backfills inside DDL SQL**: Write data migrations as standalone, idempotent, resumable batched scripts (e.g. 1,000–2,000 rows per batch with zero writes on replay) executed separately in the release runbook.

## 2. Target Production Engine Compatibility

- Always check the **target production database engine version** declared in `projects/<slug>/project.yaml` or project memory (e.g. production PostgreSQL 15 vs. local test PostgreSQL 17).
- Reject engine functions or DDL syntax unavailable in the production version (such as PG 16+-only built-ins when production runs PG 15).
- Verify migrations against both the production-matching DB version and the latest local version whenever available.

## 3. Sequence Collision Check Before Merge

- Before dispatching `Merger`, check `origin/main`'s latest migration directory to guarantee the PR's migration sequence number does not collide with a recently merged PR.
- On collision, abort merge immediately, rebase/merge `origin/main`, regenerate the migration under the next sequence number, and verify the SQL matches the intended DDL byte-for-byte.

## 4. Strict Control-Plane vs. Data-Plane DB Isolation

- **Never create tenant schemas, dynamic tables/indexes, dynamic DB roles, or high-volume tenant sync locks inside the control-plane primary database (`DATABASE_URL`).**
- Require an explicit dedicated data-plane database URL (`*_STORE_DATABASE_URL`), **fail closed** when unset (zero silent fallback to `DATABASE_URL`), reject configurations targeting the same database as `DATABASE_URL`, and validate target configuration *before* committing destructive control-plane deletes.
