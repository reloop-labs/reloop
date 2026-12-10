import { deleteExpiredExports } from "@be/contacts/lib/export-storage";
import { acquireExportLock } from "@be/contacts/routes/contact/export-contacts/export-lock";
import { EXPORT_LINK_TTL_MS } from "@be/contacts/routes/contact/export-contacts/export-query";
import { cron, Patterns } from "@elysiajs/cron";
import { log } from "evlog";

/**
 * Emailed export files are kept one day past the 7-day link, then deleted.
 * Without this the CSV (the organization's audience) stayed in S3 forever.
 * Best effort: an S3 lifecycle rule on `exports/` (expire after 8 days,
 * abort incomplete multipart uploads after 1 day) is the recommended
 * backstop in production.
 */
export const EXPORT_RETENTION_MS = EXPORT_LINK_TTL_MS + 24 * 60 * 60 * 1000;

export async function runExportCleanup(): Promise<void> {
	// One replica per run; the lock outlives the run and expires before the next.
	const acquired = await acquireExportLock(
		"export:cleanup:lock",
		50 * 60,
	).catch(() => false);
	if (!acquired) return;
	try {
		const deleted = await deleteExpiredExports(EXPORT_RETENTION_MS);
		if (deleted > 0) {
			log.info({ message: "Deleted expired contact exports", deleted });
		}
	} catch (error) {
		log.error({
			message: "Contact export cleanup failed",
			error: error instanceof Error ? error.message : String(error),
		});
	}
}

export const exportCleanupCron = cron({
	name: "contacts-export-cleanup",
	pattern: Patterns.everyHours(1),
	run: runExportCleanup,
});
