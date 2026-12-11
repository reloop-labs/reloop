import { db } from "@reloop/db/client";
import { emailLabel, emailLog } from "@reloop/db/schema";
import { and, eq, inArray } from "drizzle-orm";
import type { MailboxRow } from "./access";
import type { MessageContent } from "./content";
import { toAttachmentId, toMessageId } from "./ids";
import { FOLDER, type IndexedMessage } from "./message-index";
import type { ThreadSummary } from "./threads";

/** Maps Dovecot messages and conversations to the inbox API's response shapes. */

type LabelRef = { id: string; name: string; color: string };

export async function labelsFor(
	mailboxId: string,
): Promise<Map<string, LabelRef>> {
	const rows = await db
		.select({
			id: emailLabel.id,
			name: emailLabel.name,
			color: emailLabel.color,
		})
		.from(emailLabel)
		.where(eq(emailLabel.mailboxId, mailboxId));
	return new Map(rows.map((r) => [r.id, r]));
}

export function isOutbound(m: IndexedMessage, box: MailboxRow): boolean {
	return (
		m.folder === FOLDER.sent ||
		m.folder === FOLDER.drafts ||
		m.from?.address === box.email
	);
}

export function threadItem(
	thread: ThreadSummary,
	box: MailboxRow,
	labels: Map<string, LabelRef>,
) {
	return {
		id: thread.id,
		mailboxId: box.id,
		organizationId: box.organizationId,
		subject: thread.subject,
		lastMessagePreview: thread.lastMessagePreview,
		lastMessageAt: thread.lastMessageAt,
		status: thread.status,
		messageCount: thread.messageCount,
		participants: thread.participants,
		isRead: thread.isRead,
		isStarred: thread.isStarred,
		isImportant: thread.isImportant,
		isPinned: thread.isPinned,
		pinnedAt: null,
		labels: thread.labelIds.flatMap((id) => {
			const label = labels.get(id);
			return label ? [label] : [];
		}),
		deletedAt: thread.status === "trash" ? thread.lastMessageAt : null,
		createdAt: thread.createdAt,
		updatedAt: thread.lastMessageAt,
	};
}

function attachmentItems(
	messageId: string,
	guid: string,
	content: MessageContent | undefined,
) {
	return (content?.attachments ?? []).map((a) => ({
		id: toAttachmentId(guid, a.index),
		inboundEmailId: messageId,
		filename: a.filename,
		contentType: a.contentType,
		size: a.size,
		storagePath: "",
		contentDisposition: a.contentDisposition,
		contentId: a.contentId,
		createdAt: new Date(0),
	}));
}

export function messageItem(
	m: IndexedMessage,
	box: MailboxRow,
	content: MessageContent | undefined,
	threadId: string,
) {
	const id = toMessageId(box.id, m.guid);
	const isSpam = m.folder === FOLDER.spam;
	return {
		id,
		mailboxId: box.id,
		organizationId: box.organizationId,
		fromEmail: m.from?.address ?? "",
		fromName: m.from?.name ?? null,
		toEmails: m.to.map((a) => a.address),
		ccEmails: m.cc.map((a) => a.address),
		bccEmails: content?.bcc ?? [],
		replyTo: content?.replyTo ?? null,
		subject: m.subject,
		textBody: content?.text ?? null,
		htmlBody: content?.html ?? null,
		snippet: m.snippet || null,
		size: m.size,
		status: isSpam ? "spam" : "received",
		isRead: m.flags.includes("\\Seen"),
		isStarred: m.flags.includes("\\Flagged"),
		isSpam,
		spamScore: content?.spamScore ?? null,
		messageId: m.messageId,
		threadId,
		inReplyTo: m.inReplyTo,
		references: m.references,
		headers: content?.headers ?? null,
		date: m.date,
		createdAt: m.receivedAt,
		attachments: attachmentItems(id, m.guid, content).map((a) => ({
			...a,
			createdAt: m.receivedAt,
		})),
	};
}

/** Delivery status of messages this organization sent, by Message-ID. */
export async function sendStatuses(
	organizationId: string,
	messageIds: string[],
): Promise<
	Map<string, { id: string; status: string; errorMessage: string | null }>
> {
	const ids = messageIds.filter(Boolean);
	if (ids.length === 0) return new Map();
	const rows = await db
		.select({
			id: emailLog.id,
			messageId: emailLog.rfcMessageId,
			status: emailLog.status,
			errorMessage: emailLog.errorMessage,
		})
		.from(emailLog)
		.where(
			and(
				eq(emailLog.organizationId, organizationId),
				inArray(emailLog.rfcMessageId, ids),
			),
		);
	return new Map(
		rows
			.filter((r) => r.messageId)
			.map((r) => [
				r.messageId as string,
				{
					id: r.id,
					status: String(r.status),
					errorMessage: r.errorMessage ?? null,
				},
			]),
	);
}

export function threadMessageItem(
	m: IndexedMessage,
	box: MailboxRow,
	content: MessageContent | undefined,
	threadId: string,
	sent: { id: string; status: string; errorMessage: string | null } | undefined,
) {
	const id = toMessageId(box.id, m.guid);
	const outbound = isOutbound(m, box);
	const common = {
		id,
		fromEmail: m.from?.address ?? "",
		fromName: m.from?.name ?? null,
		toEmails: m.to.map((a) => a.address),
		ccEmails: m.cc.map((a) => a.address),
		subject: m.subject,
		textBody: content?.text ?? null,
		htmlBody: content?.html ?? null,
		createdAt: m.receivedAt,
	};
	const attachments = attachmentItems(id, m.guid, content);
	return {
		id,
		threadId,
		direction: outbound ? "outbound" : "inbound",
		inboundEmailId: outbound ? null : id,
		emailLogId: sent?.id ?? null,
		fromEmail: common.fromEmail,
		fromName: common.fromName,
		subject: m.subject,
		preview: m.snippet || null,
		messageAt: m.receivedAt,
		errorMessage: sent?.errorMessage ?? null,
		rfc822MessageId: m.messageId,
		inReplyTo: m.inReplyTo,
		createdAt: m.receivedAt,
		email: outbound
			? {
					...common,
					bccEmails: content?.bcc ?? [],
					status: sent?.status ?? "sent",
					errorMessage: sent?.errorMessage ?? null,
					sentAt: m.receivedAt,
					attachments: attachments.map(
						({ inboundEmailId: _, createdAt: __, ...a }) => a,
					),
				}
			: {
					...common,
					replyTo: content?.replyTo ?? null,
					isRead: m.flags.includes("\\Seen"),
					isStarred: m.flags.includes("\\Flagged"),
					attachments: attachments.map((a) => ({
						...a,
						createdAt: m.receivedAt,
					})),
				},
	};
}
