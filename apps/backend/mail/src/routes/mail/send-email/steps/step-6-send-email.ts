import {
	isTransmissionOutcomeUnknown,
	MailErrors,
} from "@reloop/be-mail/lib/errors";
import { kumomtaClient } from "@reloop/be-mail/lib/kumomta-client";
import type { MailModel } from "@reloop/be-mail/model/mail.model";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import { emailLog } from "@reloop/db/schema";
import { eq } from "drizzle-orm";
import { log } from "evlog";

type FailureDeps = {
	updateLog: (
		emailLogId: string,
		set: Partial<typeof emailLog.$inferInsert>,
	) => Promise<unknown>;
	publishFailed: (event: {
		organizationId: string;
		emailLogId: string;
		errorMessage: string;
		timestamp: string;
	}) => Promise<unknown>;
};

const defaultFailureDeps: FailureDeps = {
	updateLog: (emailLogId, set) =>
		db.update(emailLog).set(set).where(eq(emailLog.id, emailLogId)),
	publishFailed: (event) => bus.publish(BusEvent.EMAIL_FAILED, event),
};

/**
 * Records a KumoMTA inject error on the log row and returns the error to
 * throw.
 *
 * Definite rejection (KumoMTA answered non-2xx, refused the connection, or
 * accepted no recipient): the row is marked `failed`, its idempotency key is
 * released so a retry with the same key sends fresh, and email.failed fires.
 *
 * Unknown outcome (timeout or dropped connection after the request went
 * out, unreadable 2xx body, or only some recipients accepted): the message
 * may already be queued, so the row stays `pending` with the idempotency
 * key kept (a retry with the key replays instead of sending twice), credits
 * are kept by the caller, nothing is retried automatically, and
 * error_message starts with "outcome_unknown:" so the row can be found and
 * reconciled. KumoMTA's delivery events (keyed by X-Email-Log-ID) move it to
 * delivered/bounced if it was in fact sent.
 */
export async function recordTransmissionFailure(
	error: unknown,
	{
		organizationId,
		emailLogId,
	}: { organizationId: string; emailLogId: string },
	deps: FailureDeps = defaultFailureDeps,
): Promise<unknown> {
	const errorMessage = error instanceof Error ? error.message : String(error);

	if (isTransmissionOutcomeUnknown(error)) {
		log.error({
			message:
				"KumoMTA inject outcome unknown; send kept pending for reconciliation",
			organizationId,
			emailLogId,
			error: errorMessage,
		});
		await deps
			.updateLog(emailLogId, {
				errorMessage: `outcome_unknown: ${errorMessage}`,
			})
			.catch(() => {});
		return MailErrors.transmissionOutcomeUnknown(emailLogId);
	}

	// Mark the log record as failed so it is never stuck permanently in
	// "pending" status. The idempotency key is released (set to NULL) so a
	// retry with the same key is treated as a fresh send instead of
	// replaying this transmission failure. Non-transmission failures never
	// reach this step (they throw before log creation).
	await deps
		.updateLog(emailLogId, {
			status: "failed",
			errorMessage,
			failedAt: new Date(),
			idempotencyKey: null,
		})
		// Swallow the DB error so the original send error always propagates.
		.catch(() => {});

	// Fire-and-forget webhook fan-out for permanent send failures.
	await deps
		.publishFailed({
			organizationId,
			emailLogId,
			errorMessage,
			timestamp: new Date().toISOString(),
		})
		.catch(() => {});

	return error;
}

export async function sendEmail_step6({
	body,
	finalSubject,
	finalHtml,
	finalText,
	sentCopy,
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
}: {
	body: MailModel.SendEmailBody;
	finalSubject: string;
	finalHtml?: string;
	finalText?: string;
	/**
	 * When set, a copy is filed in the sender mailbox's Sent folder (if the
	 * sender is a Reloop mailbox), using this untracked HTML.
	 */
	sentCopy?: { html?: string };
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
}) {
	try {
		return await kumomtaClient.sendEmail({
			from: body.from,
			to: body.to,
			subject: finalSubject,
			text: finalText,
			html: finalHtml,
			reply_to: body.reply_to,
			sentCopy: sentCopy ? { html: sentCopy.html, text: finalText } : undefined,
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
		throw await recordTransmissionFailure(error, {
			organizationId,
			emailLogId,
		});
	}
}
