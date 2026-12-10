-- Index for the mail service's case-insensitive suppression lookup
-- (lower(contact.email) IN (...), across all organizations).
-- Run once against production before deploying mail; CONCURRENTLY avoids
-- locking writes on the contact table. Must run outside a transaction:
--   psql "$DATABASE_URL" -f packages/db/scripts/create-contact-lower-email-index.sql
-- If it fails midway, drop the INVALID index and re-run:
--   DROP INDEX CONCURRENTLY IF EXISTS contact_idx_lower_email;
CREATE INDEX CONCURRENTLY IF NOT EXISTS contact_idx_lower_email
	ON contact (lower(email));
