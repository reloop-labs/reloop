-- Mail lives in Dovecot. Run `bun run import:dovecot -- --apply` (apps/backend/inbox)
-- before this migration: it reads email_thread and thread_message.
DROP TABLE IF EXISTS "thread_label";--> statement-breakpoint
DROP TABLE IF EXISTS "thread_message";--> statement-breakpoint
DROP TABLE IF EXISTS "email_thread";--> statement-breakpoint
DROP TABLE IF EXISTS "mail_message";--> statement-breakpoint
DROP TABLE IF EXISTS "mail_folder";--> statement-breakpoint
DROP TABLE IF EXISTS "mail_account";--> statement-breakpoint
DROP TYPE IF EXISTS "thread_status";--> statement-breakpoint
DROP TYPE IF EXISTS "message_direction";--> statement-breakpoint
DROP TYPE IF EXISTS "mail_account_status";--> statement-breakpoint
ALTER TABLE "mailbox" DROP COLUMN IF EXISTS "password";
