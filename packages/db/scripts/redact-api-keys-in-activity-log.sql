-- One-off cleanup (2026-12-10): the api-key service's audit hook copied the
-- create/rotate response, including the plaintext secret (`key`), into
-- activity_log.metadata, which organization members can read through the
-- logs API. The leak is fixed in api-key (audit-log.ts) and the logs service
-- now redacts API keys before insert. This removes the copies already stored.
--
-- Safe to run more than once. Run against production with:
--   psql "$PG_URL" -f packages/db/scripts/redact-api-keys-in-activity-log.sql

BEGIN;

SELECT count(*) AS rows_to_redact
FROM activity_log
WHERE metadata ? 'key' AND metadata->>'key' LIKE 'rl\_%';

UPDATE activity_log
SET metadata = metadata - 'key'
WHERE metadata ? 'key' AND metadata->>'key' LIKE 'rl\_%';

-- Anything else that still contains a full key (any field, any event).
SELECT count(*) AS rows_still_containing_a_key
FROM activity_log
WHERE metadata::text ~ 'rl_[a-z]+_[A-Za-z0-9_-]{16,}'
   OR request_body::text ~ 'rl_[a-z]+_[A-Za-z0-9_-]{16,}'
   OR request_details::text ~ 'rl_[a-z]+_[A-Za-z0-9_-]{16,}';

COMMIT;
