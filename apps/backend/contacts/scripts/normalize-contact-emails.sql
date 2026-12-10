-- normalize-contact-emails.sql — one-off cleanup, run once after deploying the
-- contacts service change that stores every address trimmed + lowercased.
--
-- Why: create/update and the KumoMTA bounce subscriber used to store addresses
-- as received, while mail's send-time suppression check matches lowercased
-- addresses. A block or bounce stored as `Bob@X.com` never suppressed a send
-- to `bob@x.com`, and both spellings could exist as separate contacts.
--
-- What it does, in one transaction:
--   1. Groups contacts by (organization_id, lower(btrim(email))).
--   2. For groups with more than one row, keeps one survivor (an active row
--      first, then the oldest) and merges the others into it, conservatively:
--        - status: the most restrictive (blocked > unsubscribed > subscribed)
--        - suppression_reason: any system suppression wins
--          (spam_complaint > hard_bounce > mailbox_full)
--        - suppressed_at: the newest; suppression_note: all notes joined
--        - unsuppressed_at: the oldest org override (narrowest)
--        - deleted_at: null if any row was active
--        - channel subscriptions: an unenrolled row wins over enrolled
--        - groups, property values (survivor's value wins), automation
--          enrollments and campaign recipients move to the survivor
--   3. Rewrites every remaining address to lower(btrim(email)).
--
-- Usage:  psql "$PG_URL" -v ON_ERROR_STOP=1 -f normalize-contact-emails.sql
-- Re-running it is a no-op. Review the NOTICE counts before relying on it.

BEGIN;

-- Serialize against concurrent writers while merging.
LOCK TABLE contact IN SHARE ROW EXCLUSIVE MODE;

CREATE TEMP TABLE contact_merge_group ON COMMIT DROP AS
SELECT
	c.organization_id,
	lower(btrim(c.email)) AS norm_email,
	(array_agg(c.id ORDER BY (c.deleted_at IS NULL) DESC, c.created_at, c.id))[1]
		AS survivor_id
FROM contact c
GROUP BY c.organization_id, lower(btrim(c.email))
HAVING count(*) > 1;

CREATE TEMP TABLE contact_merge ON COMMIT DROP AS
SELECT c.id AS loser_id, g.survivor_id
FROM contact c
JOIN contact_merge_group g
	ON g.organization_id = c.organization_id
	AND g.norm_email = lower(btrim(c.email))
WHERE c.id <> g.survivor_id;

CREATE INDEX ON contact_merge (loser_id);

DO $$
BEGIN
	RAISE NOTICE 'duplicate groups: %, rows merged away: %',
		(SELECT count(*) FROM contact_merge_group),
		(SELECT count(*) FROM contact_merge);
END $$;

-- 2a. Merge consent and suppression state into the survivor.
WITH grp AS (
	SELECT
		g.survivor_id,
		max(CASE c.status
			WHEN 'blocked' THEN 2 WHEN 'unsubscribed' THEN 1 ELSE 0 END) AS status_rank,
		max(CASE c.suppression_reason
			WHEN 'spam_complaint' THEN 3 WHEN 'hard_bounce' THEN 2
			WHEN 'mailbox_full' THEN 1 ELSE 0 END) AS reason_rank,
		max(c.suppressed_at) AS suppressed_at,
		string_agg(DISTINCT c.suppression_note, ' | ')
			FILTER (WHERE c.suppression_note IS NOT NULL) AS suppression_note,
		min(c.unsuppressed_at) AS unsuppressed_at,
		bool_or(c.deleted_at IS NULL) AS any_active,
		max(c.deleted_at) AS deleted_at
	FROM contact_merge_group g
	JOIN contact c
		ON c.organization_id = g.organization_id
		AND lower(btrim(c.email)) = g.norm_email
	GROUP BY g.survivor_id
)
UPDATE contact s
SET
	status = (CASE grp.status_rank
		WHEN 2 THEN 'blocked' WHEN 1 THEN 'unsubscribed' ELSE 'subscribed'
	END)::contact_status,
	suppression_reason = (CASE grp.reason_rank
		WHEN 3 THEN 'spam_complaint' WHEN 2 THEN 'hard_bounce'
		WHEN 1 THEN 'mailbox_full' ELSE NULL
	END)::suppression_reason,
	suppressed_at = grp.suppressed_at,
	suppression_note = grp.suppression_note,
	unsuppressed_at = grp.unsuppressed_at,
	deleted_at = CASE WHEN grp.any_active THEN NULL ELSE grp.deleted_at END,
	first_name = coalesce(s.first_name, (
		SELECT l.first_name FROM contact_merge m JOIN contact l ON l.id = m.loser_id
		WHERE m.survivor_id = s.id AND l.first_name IS NOT NULL LIMIT 1)),
	last_name = coalesce(s.last_name, (
		SELECT l.last_name FROM contact_merge m JOIN contact l ON l.id = m.loser_id
		WHERE m.survivor_id = s.id AND l.last_name IS NOT NULL LIMIT 1)),
	updated_at = now()
FROM grp
WHERE s.id = grp.survivor_id;

-- 2b. Channel subscriptions: an opt-out on any duplicate wins.
UPDATE channel_subscription s
SET status = 'unenrolled', updated_at = now()
FROM contact_merge m
JOIN channel_subscription l ON l.contact_id = m.loser_id
WHERE s.contact_id = m.survivor_id
	AND s.channel_id = l.channel_id
	AND l.status = 'unenrolled'
	AND s.status <> 'unenrolled';

-- Losers' rows that collide with the survivor are now redundant.
DELETE FROM channel_subscription l
USING contact_merge m, channel_subscription s
WHERE l.contact_id = m.loser_id
	AND s.contact_id = m.survivor_id
	AND s.channel_id = l.channel_id;

-- Two losers in the same group may still collide with each other: keep the
-- most restrictive (unenrolled first), then the oldest.
DELETE FROM channel_subscription l
USING (
	SELECT cs.id, row_number() OVER (
		PARTITION BY m.survivor_id, cs.channel_id
		ORDER BY (cs.status = 'unenrolled') DESC, cs.created_at, cs.id
	) AS rn
	FROM channel_subscription cs
	JOIN contact_merge m ON m.loser_id = cs.contact_id
) ranked
WHERE l.id = ranked.id AND ranked.rn > 1;

UPDATE channel_subscription l
SET contact_id = m.survivor_id
FROM contact_merge m
WHERE l.contact_id = m.loser_id;

-- 2c. Group memberships (unique per contact + group).
DELETE FROM contact_group l
USING contact_merge m, contact_group s
WHERE l.contact_id = m.loser_id
	AND s.contact_id = m.survivor_id
	AND s.group_id = l.group_id;

DELETE FROM contact_group l
USING (
	SELECT cg.id, row_number() OVER (
		PARTITION BY m.survivor_id, cg.group_id ORDER BY cg.created_at, cg.id
	) AS rn
	FROM contact_group cg
	JOIN contact_merge m ON m.loser_id = cg.contact_id
) ranked
WHERE l.id = ranked.id AND ranked.rn > 1;

UPDATE contact_group l
SET contact_id = m.survivor_id
FROM contact_merge m
WHERE l.contact_id = m.loser_id;

-- 2d. Property values (unique per contact + property); the survivor's wins.
DELETE FROM contact_property_value l
USING contact_merge m, contact_property_value s
WHERE l.contact_id = m.loser_id
	AND s.contact_id = m.survivor_id
	AND s.property_id = l.property_id;

DELETE FROM contact_property_value l
USING (
	SELECT v.id, row_number() OVER (
		PARTITION BY m.survivor_id, v.property_id ORDER BY v.updated_at DESC, v.id
	) AS rn
	FROM contact_property_value v
	JOIN contact_merge m ON m.loser_id = v.contact_id
) ranked
WHERE l.id = ranked.id AND ranked.rn > 1;

UPDATE contact_property_value l
SET contact_id = m.survivor_id
FROM contact_merge m
WHERE l.contact_id = m.loser_id;

-- 2e. History rows that would otherwise cascade-delete or lose their link.
UPDATE automation_enrollment l
SET contact_id = m.survivor_id
FROM contact_merge m
WHERE l.contact_id = m.loser_id;

UPDATE campaign_recipient l
SET contact_id = m.survivor_id
FROM contact_merge m
WHERE l.contact_id = m.loser_id;

DELETE FROM contact c
USING contact_merge m
WHERE c.id = m.loser_id;

-- 3. Every remaining address in canonical form (no duplicates are left).
UPDATE contact
SET email = lower(btrim(email)), updated_at = now()
WHERE email <> lower(btrim(email));

COMMIT;

-- Constraint that keeps it this way (schema change, owned by packages/db):
--   ALTER TABLE contact ADD CONSTRAINT contact_email_normalized
--     CHECK (email = lower(btrim(email))) NOT VALID;
--   ALTER TABLE contact VALIDATE CONSTRAINT contact_email_normalized;
-- With it, the existing unique (email, organization_id) is case-insensitive
-- in practice. Alternative: a unique index on (organization_id, lower(email)).
