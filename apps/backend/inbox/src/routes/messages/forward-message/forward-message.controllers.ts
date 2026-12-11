import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { originalMessage } from "@reloop/be-inbox/lib/mailstore/service";
import { db } from "@reloop/db/client";
import { emailLog, inboundAttachment, inboundEmail } from "@reloop/db/schema";
import { and, eq, inArray } from "drizzle-orm";
import { createError } from "evlog";
import { useLogger } from "evlog/elysia";
import { forwardableInboundAttachments } from "../../../lib/inbound-attachment-content";
import { mapEmailLogAttachments } from "../../../lib/outbound-attachments";
import {
	forwardSubject,
	mailboxForSender,
	proxySendToMailService,
} from "../messages.helper";

export async function forwardMessageController(
	messageId: string,
	organizationId: string,
	body: {
		to: string | string[];
		text?: string;
		html?: string;
		cc?: string | string[];
		bcc?: string | string[];
		attachments?: Array<{
			content?: string;
			filename?: string;
			path?: string;
			content_type?: string;
			content_id?: string;
		}>;
		/** true (default) = all, false = none, IDs = only these. */
		include_attachments?: boolean | string[];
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
		const forwarded = forwardBodies({
			fromName: original.fromName,
			fromEmail: original.fromEmail,
			date: original.date,
			subject: original.subject || "(No Subject)",
			to: original.to.join(", "),
			cc: original.cc.length ? original.cc.join(", ") : null,
			text: original.text ?? "",
			html: original.html ?? undefined,
			body,
		});
		const attachments = await original.forwardAttachments(
			body.include_attachments ?? true,
		);
		log.info(
			`[INBOX] Forwarding message ${messageId} → ${JSON.stringify(body.to)}`,
		);
		return proxySendToMailService(
			{
				mailboxId: original.mailboxId,
				organizationId,
				to: body.to,
				subject: forwardSubject(original.subject || "(No Subject)"),
				text: forwarded.text,
				html: forwarded.html,
				cc: body.cc,
				bcc: body.bcc,
				attachments:
					attachments.length > 0 || body.attachments
						? [...attachments, ...(body.attachments ?? [])]
						: undefined,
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
	let fromName = originalInbound?.fromName;
	let fromEmail = originalInbound?.fromEmail;
	let originalDate = originalInbound?.date || originalInbound?.createdAt;
	let originalSubject = originalInbound?.subject || "(No Subject)";
	let toEmailsStr = originalInbound?.toEmails?.join(", ") || "";
	let ccEmailsStr = originalInbound?.ccEmails
		? (originalInbound.ccEmails as string[]).join(", ")
		: null;
	let textBody = originalInbound?.textBody || "";
	let htmlBody = originalInbound?.htmlBody || undefined;
	let originalAttachments: Array<{
		content?: string;
		filename?: string;
		path?: string;
		content_type?: string;
		content_id?: string;
	}> = [];
	const selection = body.include_attachments ?? true;
	const includeAttachments = selection !== false;
	const selectedIds = Array.isArray(selection) ? new Set(selection) : null;
	if (includeAttachments && originalInbound?.rawMessage) {
		const selectedRows = selectedIds
			? await db.query.inboundAttachment.findMany({
					where: and(
						eq(inboundAttachment.inboundEmailId, originalInbound.id),
						inArray(inboundAttachment.id, [...selectedIds]),
					),
				})
			: undefined;
		originalAttachments = await forwardableInboundAttachments(
			originalInbound.rawMessage,
			selectedRows,
		);
	}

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
		fromName = outboundLog.fromName;
		fromEmail = outboundLog.fromEmail;
		originalDate = outboundLog.sentAt || outboundLog.createdAt;
		originalSubject = outboundLog.subject || "(No Subject)";
		toEmailsStr = Array.isArray(outboundLog.toEmails)
			? (outboundLog.toEmails as string[]).join(", ")
			: "";
		ccEmailsStr = Array.isArray(outboundLog.ccEmails)
			? (outboundLog.ccEmails as string[]).join(", ")
			: null;
		textBody = outboundLog.textBody || "";
		htmlBody = outboundLog.htmlBody || undefined;
		if (includeAttachments) {
			originalAttachments = mapEmailLogAttachments(outboundLog.attachments)
				.filter(
					(att) =>
						att.storagePath &&
						(!selectedIds ||
							selectedIds.has(att.id) ||
							att.contentDisposition === "inline"),
				)
				.map((att) => ({
					filename: att.filename,
					path: att.storagePath,
					content_type: att.contentType,
					...(att.contentId ? { content_id: att.contentId } : {}),
				}));
		}
	}

	// Build forward
	const fwdSubject = forwardSubject(originalSubject);

	const { text: forwardedText, html: forwardedHtml } = forwardBodies({
		fromName: fromName ?? null,
		fromEmail: fromEmail ?? "",
		date: originalDate ?? null,
		subject: originalSubject,
		to: toEmailsStr,
		cc: ccEmailsStr,
		text: textBody,
		html: htmlBody,
		body,
	});

	log.info(
		`[INBOX] Forwarding message ${messageId} → ${JSON.stringify(body.to)}`,
	);

	return proxySendToMailService(
		{
			mailboxId: mailboxId ?? "",
			organizationId,
			to: body.to,
			subject: fwdSubject,
			text: forwardedText,
			html: forwardedHtml,
			cc: body.cc,
			bcc: body.bcc,
			attachments:
				originalAttachments.length > 0 || body.attachments
					? [...originalAttachments, ...(body.attachments ?? [])]
					: undefined,
		},
		apiKey,
		cookie,
	);
}

const escapeHtml = (value: string): string =>
	value
		.replace(/&/g, "&amp;")
		.replace(/</g, "&lt;")
		.replace(/>/g, "&gt;")
		.replace(/"/g, "&quot;");

/**
 * The forwarded text and HTML: the user's note, a "Forwarded message" block,
 * then the original. Header values come from the original sender, so they
 * are escaped before going into HTML.
 */
function forwardBodies(input: {
	fromName: string | null;
	fromEmail: string;
	date: Date | null;
	subject: string;
	to: string;
	cc: string | null;
	text: string;
	html: string | undefined;
	body: { text?: string; html?: string };
}): { text: string; html: string | undefined } {
	const from = input.fromName
		? `${input.fromName} <${input.fromEmail}>`
		: input.fromEmail;
	const date = input.date?.toISOString() || "Unknown";
	const header = [
		"---------- Forwarded message ----------",
		`From: ${from}`,
		`Date: ${date}`,
		`Subject: ${input.subject}`,
		`To: ${input.to}`,
		input.cc ? `Cc: ${input.cc}` : null,
		"",
	]
		.filter(Boolean)
		.join("\n");

	const headerHtml = `
<div style="font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif; font-size: 13px; color: #4b5563; line-height: 1.5; padding: 16px 0; border-bottom: 1px solid #e5e7eb; margin-bottom: 16px; background-color: transparent;">
	<div style="font-weight: 600; color: #111827; margin-bottom: 8px;">---------- Forwarded message ----------</div>
	<div><strong>From:</strong> ${escapeHtml(from)}</div>
	<div><strong>Date:</strong> ${escapeHtml(date)}</div>
	<div><strong>Subject:</strong> ${escapeHtml(input.subject)}</div>
	<div><strong>To:</strong> ${escapeHtml(input.to)}</div>
	${input.cc ? `<div><strong>Cc:</strong> ${escapeHtml(input.cc)}</div>` : ""}
</div>
`.trim();

	const text = input.body.text
		? `${input.body.text}\n\n${header}\n${input.text}`
		: `${header}\n${input.text}`;
	const original = input.html || escapeHtml(input.text).replace(/\n/g, "<br>");
	const html = input.body.html
		? `${input.body.html}<br><br>${headerHtml}<br>${original}`
		: input.html
			? `${headerHtml}<br>${input.html}`
			: undefined;
	return { text, html };
}
