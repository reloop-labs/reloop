import { kumomtaClient } from "@reloop/be-mail/lib/kumomta-client";
import type { MailModel } from "@reloop/be-mail/model/mail.model";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import { emailLog } from "@reloop/db/schema";
import { eq } from "drizzle-orm";

export async function sendEmail_step6({
	body,
	finalSubject,
	finalHtml,
	finalText,
	organizationId,
	domainId,
	emailLogId,
	apiKey,
	tlsMode,
	cookie,
	requestApiKey,
	userId,
	useInternalInject = false,
	maxAttachmentBytes,
	planId,
	sentCopy,
}: {
	body: MailModel.SendEmailBody;
	finalSubject: string;
	finalHtml?: string;
	finalText?: string;
	organizationId: string;
	domainId: string;
	emailLogId: string;
	apiKey: string;
	tlsMode: "opportunistic" | "enforced";
	cookie?: string | null;
	requestApiKey?: string | null;
	userId?: string | null;
	useInternalInject?: boolean;
	maxAttachmentBytes?: number;
	planId?: string;
	/** Untracked HTML for the sender's Sent-folder copy. */
	sentCopy?: { html?: string };
}) {
	try {
		return await kumomtaClient.sendEmail({
			from: body.from,
			to: body.to,
			subject: finalSubject,
			text: finalText,
			html: finalHtml,
			reply_to: body.reply_to,
			cc: body.cc,
			bcc: body.bcc,
			scheduled_at: body.scheduled_at,
			channel_id: body.channel_id,
			tags: body.tags,
			template: body.template,
			attachments: body.attachments?.map((att) => ({
				filename: att.filename,
				content: typeof att.content === "string" ? att.content : undefined,
				path: att.path,
				content_type: att.content_type,
				content_id: att.content_id,
			})),
			apiKey,
			cookie,
			requestApiKey,
			userId,
			organizationId,
			maxAttachmentBytes,
			planId,
			sentCopy: sentCopy ? { html: sentCopy.html, text: finalText } : undefined,
			customHeaders: {
				"X-Org-ID": organizationId,
				"X-Domain-ID": domainId,
				"X-Email-Log-ID": emailLogId,
				// Never put the internal secret into outbound message headers.
				...(useInternalInject ? {} : { "X-Api-Key": apiKey }),
				...(body.headers || {}),
				"X-Reloop-TLS-Mode": tlsMode,
			},
		});
	} catch (error) {
		const errorMessage = error instanceof Error ? error.message : String(error);

		// Mark the log record as failed before re-throwing so it is never
		// stuck permanently in "pending" status. The idempotency key is
		// released (set to NULL) so a retry with the same key is treated as
		// a fresh send instead of replaying this transmission failure.
		// Non-transmission failures never reach this step (they throw before
		// log creation), so every row marked here is a transmission failure.
		await db
			.update(emailLog)
			.set({
				status: "failed",
				errorMessage,
				failedAt: new Date(),
				idempotencyKey: null,
			})
			.where(eq(emailLog.id, emailLogId))
			// Swallow the DB error so the original send error always propagates.
			.catch(() => {});

		// Fire-and-forget webhook fan-out for permanent send failures.
		await bus
			.publish(BusEvent.EMAIL_FAILED, {
				organizationId,
				emailLogId,
				errorMessage,
				timestamp: new Date().toISOString(),
			})
			.catch(() => {});

		throw error;
	}
}
