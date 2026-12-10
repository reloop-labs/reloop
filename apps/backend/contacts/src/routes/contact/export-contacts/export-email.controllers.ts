import { contactsConfig } from "@be/contacts/contacts.config";
import {
	ContactErrors,
	isAppError,
} from "@be/contacts/error/contacts.error-response";
import {
	CsvExportUpload,
	exportFileKey,
} from "@be/contacts/lib/export-storage";
import { acquireExportLock } from "@be/contacts/routes/contact/export-contacts/export-lock";
import {
	buildExportConditions,
	countExportRows,
	EXPORT_BATCH_SIZE,
	EXPORT_CSV_HEADER,
	MAX_EXPORT_ROWS,
	toCsvLine,
} from "@be/contacts/routes/contact/export-contacts/export-query";
import {
	exportStatusPath,
	updateExportRecord,
	writeExportRecord,
} from "@be/contacts/routes/contact/export-contacts/export-record";
import { signExportDownloadToken } from "@be/contacts/routes/contact/export-contacts/export-token.utils";
import type { ContactTypes } from "@be/contacts/types/contact.type";
import { redis } from "@be/contacts/utils/loader";
import { createId } from "@paralleldrive/cuid2";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, asc, eq, gt } from "drizzle-orm";
import { createError, log } from "evlog";
import { useLogger } from "evlog/elysia";

/** How long an emailed-export generation may hold the per-org lock. */
const EMAIL_EXPORT_LOCK_TTL_SECONDS = 1800;
function emailLockKey(organizationId: string): string {
	return `export:email:${organizationId}`;
}

async function resolveRecipientEmail(userId: string): Promise<string> {
	const rows = await db
		.select({ email: schema.user.email })
		.from(schema.user)
		.where(eq(schema.user.id, userId))
		.limit(1);
	const email = rows[0]?.email;
	if (!email) {
		throw createError({
			status: 400,
			message: "Cannot determine recipient",
			why: "No email address is associated with the requesting user.",
			fix: "Ensure your account has a verified email, then retry.",
		});
	}
	return email;
}

async function processExportEmail(args: {
	exportId: string;
	organizationId: string;
	recipient: string;
	query: ContactTypes.ContactExportQuery;
	total: number;
}): Promise<void> {
	const { exportId, organizationId, recipient, query, total } = args;
	const lockKey = emailLockKey(organizationId);

	// Rows go to S3 in ~5 MB parts as they are read, so memory stays bounded
	// whatever the export size (the row count is capped at MAX_EXPORT_ROWS).
	const upload = new CsvExportUpload(exportFileKey(organizationId, exportId));
	try {
		await updateExportRecord(exportId, { status: "processing" });
		const baseConditions = buildExportConditions(organizationId, query);
		await upload.write(EXPORT_CSV_HEADER);

		let lastId: string | undefined;
		let exported = 0;

		while (exported < total) {
			const where = lastId
				? and(...baseConditions, gt(schema.contact.id, lastId))
				: and(...baseConditions);

			const batch = await db
				.select({
					id: schema.contact.id,
					email: schema.contact.email,
					firstName: schema.contact.firstName,
					lastName: schema.contact.lastName,
					status: schema.contact.status,
					createdAt: schema.contact.createdAt,
					updatedAt: schema.contact.updatedAt,
				})
				.from(schema.contact)
				.where(where)
				.orderBy(asc(schema.contact.id))
				// Never past the counted total, even if contacts were added
				// since: the cap was checked against that count.
				.limit(Math.min(EXPORT_BATCH_SIZE, total - exported));

			if (batch.length === 0) break;

			let chunk = "";
			for (const row of batch) {
				chunk += `${toCsvLine(row)}\n`;
			}
			await upload.write(chunk);
			exported += batch.length;
			lastId = batch[batch.length - 1]?.id;
			if (batch.length < EXPORT_BATCH_SIZE) break;
		}

		await upload.complete();

		const { token, expiresAt } = await signExportDownloadToken({
			exportId,
			organizationId,
		});
		const downloadUrl = `${contactsConfig.BASE_URL}/api/contacts/export/download?token=${token}`;
		const date = new Date().toISOString().split("T")[0];
		const fileName = `contacts_${date}.csv`;

		await bus.publish(BusEvent.CONTACT_EXPORT_READY, {
			organizationId,
			to: recipient,
			exportId,
			downloadUrl,
			totalRows: exported,
			fileName,
			expiresAt: new Date(expiresAt).toISOString(),
		});

		await updateExportRecord(exportId, {
			status: "ready",
			totalRows: exported,
			completedAt: new Date().toISOString(),
		});
		log.info({
			message: "Contact export emailed",
			exportId,
			organizationId,
			totalRows: exported,
		});
	} catch (error) {
		await upload.abort();
		log.error({
			message: "Contact export email job failed",
			error: error instanceof Error ? error.message : String(error),
			exportId,
			organizationId,
		});
		await updateExportRecord(exportId, {
			status: "failed",
			completedAt: new Date().toISOString(),
		});
	} finally {
		try {
			await redis.delete(lockKey);
		} catch {
			// TTL expires the lock anyway
		}
	}
}

export async function requestExportEmailController({
	organizationId,
	userId,
	query,
}: {
	organizationId: string;
	userId: string;
	query: ContactTypes.ContactExportQuery;
}): Promise<ContactTypes.ContactExportEmailResponse> {
	const requestLog = useLogger();
	requestLog.info("Export email requested", {
		...query,
		status: undefined,
		currentStatus: query.status,
	});

	try {
		const recipient = await resolveRecipientEmail(userId);
		const total = await countExportRows(organizationId, query);

		if (total === 0) {
			throw createError({
				status: 404,
				message: "No contacts to export",
				why: "No contacts match the current filters.",
				fix: "Adjust filters or add contacts before exporting.",
			});
		}

		if (total > MAX_EXPORT_ROWS) {
			throw createError({
				status: 413,
				message: "Export too large",
				why: `Matched ${total.toLocaleString()} contacts, limit is ${MAX_EXPORT_ROWS.toLocaleString()}.`,
				fix: "Narrow filters (status, channel, group, search) and export in smaller batches.",
			});
		}

		// Single-flight per org: one emailed export generating at a time.
		// SET NX EX is atomic, so two parallel requests cannot both pass a
		// separate read-then-write check.
		const acquired = await acquireExportLock(
			emailLockKey(organizationId),
			EMAIL_EXPORT_LOCK_TTL_SECONDS,
		);
		if (!acquired) {
			throw createError({
				status: 429,
				message: "Export email already in progress",
				why: "Another emailed export is being generated for this organization.",
				fix: "Wait for its email to arrive before requesting another.",
			});
		}

		const exportId = `exp_${createId()}`;
		await writeExportRecord(exportId, {
			organizationId,
			status: "queued",
			totalRows: total,
			recipient,
			createdAt: new Date().toISOString(),
		});

		// Fire-and-forget: the request returns 202 while CSV generation,
		// S3 upload, and the email send happen in the background.
		void processExportEmail({
			exportId,
			organizationId,
			recipient,
			query,
			total,
		}).catch((error) => {
			log.error({
				message: "Unhandled contact export email failure",
				error: error instanceof Error ? error.message : String(error),
				exportId,
			});
		});

		return {
			exportId,
			status: "queued",
			statusUrl: exportStatusPath(exportId),
			totalRows: total,
			recipient,
		};
	} catch (error) {
		if (isAppError(error)) {
			throw error;
		}
		requestLog.error("Error requesting export email", {
			error: error instanceof Error ? error.message : String(error),
		});
		throw ContactErrors.databaseError(
			error instanceof Error ? error.message : String(error),
		);
	}
}
