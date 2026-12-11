-- Mail lives in Dovecot: thread IDs (thr_...) no longer have an email_thread row.
ALTER TABLE "thread_note" DROP CONSTRAINT IF EXISTS "thread_note_thread_id_email_thread_id_fk";
--> statement-breakpoint
-- Unused (mail apps log in with API keys); dropped in 0054. The default lets
-- code that no longer writes it run before that migration.
ALTER TABLE "mailbox" ALTER COLUMN "password" SET DEFAULT '';
