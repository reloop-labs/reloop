import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { parseMessageId } from "@reloop/be-inbox/lib/mailstore/ids";
import {
	getMessageAttachmentContent,
	getMessageAttachmentInfo,
} from "@reloop/be-inbox/lib/mailstore/service";
import { db } from "@reloop/db/client";
import { emailLog } from "@reloop/db/schema";
import { and, eq } from "drizzle-orm";
import { createError } from "evlog";
import { attachmentResponse } from "../../../lib/inbound-attachment-content";
import { mapEmailLogAttachments } from "../../../lib/outbound-attachments";

export const attachmentDownloadUrl = (
	messageId: string,
	attachmentId: string,
) =>
	`/api/inbox/v1/messages/${encodeURIComponent(messageId)}/attachments/${encodeURIComponent(attachmentId)}/content`;

const attachmentNotFound = (messageId: string, attachmentId: string) =>
	createError({
		status: 404,
		message: "Attachment not found",
		why: `Attachment ${attachmentId} was not found on message ${messageId}`,
		fix: "Verify the attachment ID",
	});

export async function getMessageAttachmentController(
	messageId: string,
	attachmentId: string,
	organizationId: string,
) {
	// Mail in the Dovecot store.
	if (parseMessageId(messageId)) {
		const info = await getMessageAttachmentInfo(
			organizationId,
			UNRESTRICTED_MAILBOX_SCOPE,
			messageId,
			attachmentId,
		);
		if (!info) throw attachmentNotFound(messageId, attachmentId);
		return { ...info, downloadUrl: attachmentDownloadUrl(messageId, info.id) };
	}

	// Sent mail recorded in the email log (eml_ IDs).
	const outbound = await db.query.emailLog.findFirst({
		where: and(
			eq(emailLog.id, messageId),
			eq(emailLog.organizationId, organizationId),
		),
	});

	if (!outbound) {
		throw createError({
			status: 404,
			message: "Message not found",
			why: `Message ${messageId} was not found in your organization`,
			fix: "Verify the message ID and ensure it belongs to your organization",
		});
	}

	const attachment = mapEmailLogAttachments(outbound.attachments).find(
		(att) => att.id === attachmentId,
	);
	if (!attachment) {
		throw createError({
			status: 404,
			message: "Attachment not found",
			why: `Attachment ${attachmentId} was not found on message ${messageId}`,
			fix: "Verify the attachment ID",
		});
	}

	return {
		id: attachment.id,
		filename: attachment.filename,
		contentType: attachment.contentType,
		size: attachment.size,
		storagePath: attachment.storagePath,
		contentDisposition: attachment.contentDisposition,
		contentId: attachment.contentId,
		downloadUrl: attachmentDownloadUrl(messageId, attachment.id),
		createdAt: outbound.createdAt,
	};
}

/**
 * Stream an attachment's bytes. Mail in Dovecot is read from the message
 * source; email-log attachments redirect to where the upload lives.
 */
export async function getMessageAttachmentContentController(
	messageId: string,
	attachmentId: string,
	organizationId: string,
	inline: boolean,
): Promise<Response> {
	if (parseMessageId(messageId)) {
		const file = await getMessageAttachmentContent(
			organizationId,
			UNRESTRICTED_MAILBOX_SCOPE,
			messageId,
			attachmentId,
		);
		if (!file) throw attachmentNotFound(messageId, attachmentId);
		return attachmentResponse(file, inline);
	}

	const outbound = await db.query.emailLog.findFirst({
		where: and(
			eq(emailLog.id, messageId),
			eq(emailLog.organizationId, organizationId),
		),
		columns: { attachments: true },
	});
	if (!outbound) {
		throw createError({
			status: 404,
			message: "Message not found",
			why: `Message ${messageId} was not found in your organization`,
			fix: "Verify the message ID and ensure it belongs to your organization",
		});
	}
	const attachment = mapEmailLogAttachments(outbound.attachments).find(
		(att) => att.id === attachmentId,
	);
	const path = attachment?.storagePath.trim();
	if (!attachment || !path) throw attachmentNotFound(messageId, attachmentId);
	const location = /^https?:\/\//i.test(path)
		? path
		: `/api/upload/v1/files/content?path=${encodeURIComponent(path)}`;
	return new Response(null, { status: 302, headers: { location } });
}
