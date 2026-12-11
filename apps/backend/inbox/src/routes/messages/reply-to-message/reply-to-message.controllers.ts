import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { originalMessage } from "@reloop/be-inbox/lib/mailstore/service";
import { db } from "@reloop/db/client";
import { emailLog, inboundEmail } from "@reloop/db/schema";
import { and, eq } from "drizzle-orm";
import { createError } from "evlog";
import { useLogger } from "evlog/elysia";
import {
	mailboxForSender,
	proxySendToMailService,
	replySubject,
	replyThreadingHeaders,
} from "../messages.helper";

export async function replyToMessageController(
	messageId: string,
	organizationId: string,
	body: {
		text?: string;
		html?: string;
		to?: string | string[];
		cc?: string | string[];
		bcc?: string | string[];
		threadId?: string;
		attachments?: Array<{
			content?: string;
			filename?: string;
			path?: string;
			content_type?: string;
			content_id?: string;
		}>;
	},
	apiKey: string,
	cookie?: string,
) {
	const log = useLogger();

	// Mail in Dovecot (the route already checked the API key scope).
	const original = await originalMessage(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		messageId,
	);
	if (original) {
		const replyTo =
			body.to ??
			(original.outbound
				? (original.to[0] ?? original.fromEmail)
				: (original.replyTo ?? original.fromEmail));
		log.info(
			`[INBOX] Replying to message ${messageId} (thread: ${original.threadId})`,
		);
		return proxySendToMailService(
			{
				mailboxId: original.mailboxId,
				organizationId,
				to: replyTo,
				subject: replySubject(original.subject ?? ""),
				text: body.text,
				html: body.html,
				cc: body.cc,
				bcc: body.bcc,
				attachments: body.attachments,
				threadId: body.threadId || original.threadId,
				headers: replyThreadingHeaders(original.messageId, original.references),
			},
			apiKey,
			cookie,
		);
	}

	// Fetch original message (inbound or outbound log)
	const originalInbound = await db.query.inboundEmail.findFirst({
		where: and(
			eq(inboundEmail.id, messageId),
			eq(inboundEmail.organizationId, organizationId),
		),
	});

	let mailboxId = originalInbound?.mailboxId;
	let defaultReplyTo: string | string[] =
		originalInbound?.replyTo ?? originalInbound?.fromEmail ?? "";
	let originalSubject = originalInbound?.subject ?? "";
	let headerMsgId = originalInbound?.messageId ?? null;
	const headerRefs: unknown = originalInbound?.references;

	if (!originalInbound) {
		const outboundLog = await db.query.emailLog.findFirst({
			where: and(
				eq(emailLog.id, messageId),
				eq(emailLog.organizationId, organizationId),
			),
		});

		if (!outboundLog) {
			throw createError({
				status: 404,
				message: "Message not found",
				why: `Message ${messageId} was not found in your organization`,
				fix: "Verify the message ID",
			});
		}
		mailboxId = await mailboxForSender(organizationId, outboundLog.fromEmail);
		const toArray = Array.isArray(outboundLog.toEmails)
			? (outboundLog.toEmails as string[])
			: [];
		defaultReplyTo = toArray[0] || outboundLog.replyTo || outboundLog.fromEmail;
		originalSubject = outboundLog.subject || "";
		headerMsgId = outboundLog.messageId || null;
	}

	const resolvedThreadId = body.threadId;

	// Build reply
	const replyTo = body.to ?? defaultReplyTo;
	const subject = replySubject(originalSubject);

	log.info(
		`[INBOX] Replying to message ${messageId} → ${Array.isArray(replyTo) ? replyTo.join(", ") : replyTo} (thread: ${resolvedThreadId})`,
	);

	return proxySendToMailService(
		{
			mailboxId: mailboxId ?? "",
			organizationId,
			to: replyTo,
			subject,
			text: body.text,
			html: body.html,
			cc: body.cc,
			bcc: body.bcc,
			attachments: body.attachments,
			threadId: resolvedThreadId,
			headers: replyThreadingHeaders(headerMsgId, headerRefs),
		},
		apiKey,
		cookie,
	);
}
