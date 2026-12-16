-- Index for an organization's emails over a time window (2026-12-16), used
-- by the admin console's "Sending today" expanded rows and filtered email
-- lists. Declared in packages/db/src/schema/email.ts so `drizzle-kit push`
-- keeps it.
--
-- Run this against production BEFORE the next `drizzle-kit push`: push
-- would build it with a plain CREATE INDEX, which blocks writes to
-- email_log while it runs. CONCURRENTLY builds without blocking writes (it
-- cannot run inside a transaction, so run the file as-is):
--
--   psql "$PG_URL" -f packages/db/scripts/create-email-log-org-created-index-concurrently.sql
--
-- Safe to re-run. If a build is interrupted, it leaves an INVALID index;
-- drop it with DROP INDEX CONCURRENTLY and run this again.

CREATE INDEX CONCURRENTLY IF NOT EXISTS "email_log_idx_org_created_at"
	ON "email_log" USING btree ("organization_id", "created_at" DESC);

-- Should report valid = true.
SELECT c.relname AS index, i.indisvalid AS valid
FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
WHERE c.relname = 'email_log_idx_org_created_at';
