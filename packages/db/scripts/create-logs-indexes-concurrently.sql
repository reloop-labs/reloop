-- Indexes for the logs service's daily cleanup and email retention
-- (2026-12-10). Declared in packages/db/src/schema (activity-log.ts,
-- billing.ts) so `drizzle-kit push` keeps them.
--
-- Run this against production BEFORE the next `drizzle-kit push`: push
-- would build them with a plain CREATE INDEX, which blocks writes to these
-- large tables while it runs. CONCURRENTLY builds without blocking writes
-- (it cannot run inside a transaction, so run the file as-is):
--
--   psql "$PG_URL" -f packages/db/scripts/create-logs-indexes-concurrently.sql
--
-- Safe to re-run. If a build is interrupted, it leaves an INVALID index;
-- drop it with DROP INDEX CONCURRENTLY and run this again.

CREATE INDEX CONCURRENTLY IF NOT EXISTS "activity_log_idx_created_at"
	ON "activity_log" USING btree ("created_at");

CREATE INDEX CONCURRENTLY IF NOT EXISTS "email_send_email_log_id_idx"
	ON "email_send" USING btree ("email_log_id");

-- Both should report valid = true.
SELECT c.relname AS index, i.indisvalid AS valid
FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
WHERE c.relname IN ('activity_log_idx_created_at', 'email_send_email_log_id_idx');
