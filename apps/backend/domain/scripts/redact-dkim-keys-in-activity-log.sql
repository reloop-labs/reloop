-- One-off cleanup: DKIM private keys leaked into activity_log.
--
-- Until the audit hook redacted them (src/utils/audit-log.ts), domain
-- create/update/delete/verify audit entries copied the handler's raw return
-- value into `metadata`, including `dnsRecords[].privateKey` (the PEM). Audit
-- logs are readable by every member of the organization.
--
-- Run with psql against the production database:
--   psql "$PG_URL" -f apps/backend/domain/scripts/redact-dkim-keys-in-activity-log.sql
-- It is idempotent; a second run updates 0 rows.

BEGIN;

-- 1. How many rows hold a key (any column, any shape).
SELECT count(*) AS rows_with_private_keys
FROM activity_log
WHERE metadata::text LIKE '%PRIVATE KEY-----%'
   OR request_details::text LIKE '%PRIVATE KEY-----%'
   OR request_body::text LIKE '%PRIVATE KEY-----%';

-- 2. Redact `metadata.dnsRecords[].privateKey`, the shape the domain hook wrote.
UPDATE activity_log
SET metadata = jsonb_set(
	metadata,
	'{dnsRecords}',
	(
		SELECT coalesce(jsonb_agg(
			CASE
				WHEN jsonb_typeof(r) = 'object' AND r ? 'privateKey'
					THEN r || '{"privateKey": "[redacted]"}'::jsonb
				ELSE r
			END
			ORDER BY ord
		), '[]'::jsonb)
		FROM jsonb_array_elements(metadata -> 'dnsRecords') WITH ORDINALITY AS e(r, ord)
	)
)
WHERE service = 'domain'
  AND jsonb_typeof(metadata -> 'dnsRecords') = 'array'
  AND metadata::text LIKE '%PRIVATE KEY-----%';

-- 3. Anything left is an unexpected shape: list it for manual review
--    instead of guessing. Expect 0 rows.
SELECT id, event, organization_id, created_at
FROM activity_log
WHERE metadata::text LIKE '%PRIVATE KEY-----%'
   OR request_details::text LIKE '%PRIVATE KEY-----%'
   OR request_body::text LIKE '%PRIVATE KEY-----%';

-- Step 2 only touches the privateKey field; to dry-run, change COMMIT to ROLLBACK.
COMMIT;
